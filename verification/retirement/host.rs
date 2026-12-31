//! Host tests of the production retirement transitions.
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[path = "../../kernel/linux/src/user_leaf.rs"]
mod user_leaf;

use retirement::*;

fn effect() -> Effect {
    Effect {
        frame: 3,
        lease: 4,
        space: SpaceKey {
            slot: 5,
            generation: 6,
        },
        va: 0x1000,
        revision: 7,
        perm: Perm::Write,
        text: false,
    }
}

fn active(e: Effect) -> Record {
    let record = reserve(Record::EMPTY, e).unwrap();
    publish(record, e).unwrap()
}

fn variants(e: Effect) -> [Effect; 8] {
    [
        Effect { frame: 10, ..e },
        Effect { lease: 11, ..e },
        Effect {
            space: SpaceKey {
                slot: 12,
                ..e.space
            },
            ..e
        },
        Effect {
            space: SpaceKey {
                generation: 13,
                ..e.space
            },
            ..e
        },
        Effect { va: 0x2000, ..e },
        Effect { text: !e.text, ..e },
        Effect { revision: 14, ..e },
        Effect {
            perm: Perm::Read,
            ..e
        },
    ]
}

#[test]
fn every_changed_effect_field_denies_publication_cut_receipt_and_scrub() {
    let e = effect();
    let reserved = reserve(Record::EMPTY, e).unwrap();
    let active = publish(reserved, e).unwrap();
    let cut_record = cut(active, e).unwrap();
    let withdrawn = withdraw(cut_record, e).unwrap();
    for changed in variants(e) {
        assert_eq!(publish(reserved, changed), None);
        assert_eq!(cut(active, changed), None);
        assert_eq!(withdraw(cut_record, changed), None);
        assert_eq!(scrub(withdrawn, changed), None);
        assert!(!allowed(active, e.space, changed, false));
    }
    assert_eq!(current(reserved), None);
    assert_eq!(current(active), Some(e));
    assert_eq!(current(cut_record), None);
    assert_eq!(current(withdrawn), None);
    assert_eq!(withdraw(cut_record, e), Some(withdrawn));
    assert!(free(scrub(withdrawn, e).unwrap()));
}

#[test]
fn only_an_active_effect_in_the_exact_space_allows_use() {
    let wrong_space = SpaceKey {
        generation: 20,
        ..effect().space
    };
    for perm in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
        let e = Effect {
            perm,
            text: perm == Perm::Execute,
            ..effect()
        };
        let active = active(e);
        let cut_record = cut(active, e).unwrap();
        assert_eq!(allowed(active, e.space, e, false), perm != Perm::None);
        assert_eq!(allowed(active, e.space, e, true), perm == Perm::Write);
        assert!(!allowed(active, wrong_space, e, false));
        assert!(!allowed(cut_record, e.space, e, false));
        assert!(!allowed(cut_record, e.space, e, true));
        assert!(
            reserve(
                cut_record,
                Effect {
                    lease: 41,
                    revision: 46,
                    ..e
                }
            )
            .is_none()
        );
        assert_eq!(scrub(cut_record, e), None);
    }
}

#[test]
fn reprotect_keeps_the_lease_and_does_not_change_execute_authority() {
    for text in [false, true] {
        for before in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
            for after in [Perm::None, Perm::Read, Perm::Write, Perm::Execute] {
                let old = Effect {
                    perm: before,
                    text,
                    ..effect()
                };
                let new = Effect {
                    perm: after,
                    revision: old.revision + 1,
                    ..old
                };
                if (text && before == Perm::Write) || (!text && before == Perm::Execute) {
                    assert_eq!(reserve(Record::EMPTY, old), None);
                    continue;
                }
                let live = active(old);
                let cut_record = cut(live, old).unwrap();
                let withdrawn = withdraw(cut_record, old).unwrap();
                assert_eq!(reprotect(live, new), None);
                assert_eq!(reprotect(cut_record, new), None);
                assert_eq!(reprotect(withdrawn, old), None);
                let reserved = reprotect(withdrawn, new);
                assert_eq!(reprotect(withdrawn, Effect { text: !text, ..new }), None);
                if if text {
                    after != Perm::Write
                } else {
                    after != Perm::Execute
                } {
                    let reserved = reserved.unwrap();
                    assert_eq!(publish(reserved, old), None);
                    let live = publish(reserved, new).unwrap();
                    assert_eq!(current(live), Some(new));
                    let cut_record = cut(live, new).unwrap();
                    assert_eq!(withdraw(cut_record, old), None);
                    let withdrawn = withdraw(cut_record, new).unwrap();
                    assert_eq!(scrub(withdrawn, old), None);
                } else {
                    assert_eq!(reserved, None);
                }
            }
        }
    }
    let e = effect();
    let withdrawn = withdraw(cut(active(e), e).unwrap(), e).unwrap();
    for changed in variants(e).into_iter().take(6) {
        assert_eq!(
            reprotect(
                withdrawn,
                Effect {
                    revision: e.revision + 1,
                    ..changed
                }
            ),
            None
        );
    }
}

#[test]
fn free_retains_the_frame_and_both_high_water_values() {
    let first = Effect {
        lease: u64::MAX - 1,
        revision: u64::MAX - 2,
        ..effect()
    };
    let revised = Effect {
        revision: u64::MAX - 1,
        ..first
    };
    let withdrawn = withdraw(cut(active(first), first).unwrap(), first).unwrap();
    let active_revised = publish(reprotect(withdrawn, revised).unwrap(), revised).unwrap();
    let withdrawn = withdraw(cut(active_revised, revised).unwrap(), revised).unwrap();
    let free_record = scrub(withdrawn, revised).unwrap();

    assert!(free(free_record));
    assert_eq!(reserve(free_record, first), None);
    assert_eq!(
        reserve(
            free_record,
            Effect {
                lease: u64::MAX,
                ..revised
            }
        ),
        None
    );
    assert_eq!(
        reserve(
            free_record,
            Effect {
                revision: u64::MAX,
                ..revised
            }
        ),
        None
    );
    let last = Effect {
        lease: u64::MAX,
        revision: u64::MAX,
        ..revised
    };
    assert_eq!(
        reserve(
            free_record,
            Effect {
                frame: last.frame + 1,
                ..last
            }
        ),
        None
    );
    assert_eq!(
        reserve(
            free_record,
            Effect {
                space: SpaceKey {
                    generation: 0,
                    ..last.space
                },
                ..last
            }
        ),
        None
    );
    let new = publish(reserve(free_record, last).unwrap(), last).unwrap();
    let withdrawn = withdraw(cut(new, last).unwrap(), last).unwrap();
    let free_record = scrub(withdrawn, last).unwrap();
    assert_eq!(reserve(free_record, last), None);
    assert_eq!(
        reserve(
            free_record,
            Effect {
                lease: 0,
                revision: 0,
                ..last
            }
        ),
        None
    );
    assert_eq!(reserve(Record::EMPTY, Effect { lease: 0, ..first }), None);
    assert_eq!(
        reserve(
            Record::EMPTY,
            Effect {
                revision: 0,
                ..first
            }
        ),
        None
    );
}
