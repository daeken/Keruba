//! Host tests for the M2b frame lifecycle core.
//!
//! Every test is a plain value sequence. `the_ab_discriminator_produces_b_and
//! _refuses_a` walks the whole `docs/m2b-platform.md` section 4 sequence and is
//! the witness `check.sh` requires by name; the rest pin the individual refusals
//! so a regression cannot silently widen the model.

use crate::*;

const A_MARKER: u64 = 0x4141_4141_4141_4141;
const B_MARKER: u64 = 0x4242_4242_4242_4242;

fn pool() -> Pool {
    Pool::new(Space(7), Pe(0))
}

/// Initialize one never-scrubbed frame through the scrub path.
fn initialize(pool: &mut Pool, frame: Frame) -> Grant {
    let pass = pool.initialize_open(frame).expect("the extent is fresh");
    assert!(pass.initial);
    let completion = pool.scrub_close(pass).expect("the window is held");
    pool.allocate(completion).expect("the only eligible page")
}

fn map(pool: &mut Pool, grant: Grant, perms: Perms) -> Mapping {
    let request = pool.reserve(grant, perms).expect("the grant is live");
    pool.publish(request).expect("the effect is reserved")
}

fn withdraw_ack(pool: &mut Pool) -> (Receipt, Ack) {
    let receipt = pool.withdraw().expect("a mapping is published");
    let ack = pool
        .acknowledge(receipt)
        .expect("exactly one acknowledgement");
    (receipt, ack)
}

fn scrub_and_allocate(pool: &mut Pool, frame: Frame, ack: Ack) -> (Scrub, Grant) {
    let pass = pool
        .scrub_open(ack, frame)
        .expect("retired and acknowledged");
    let completion = pool.scrub_close(pass).expect("the window is held");
    let grant = pool.allocate(completion).expect("the only eligible page");
    (completion, grant)
}

fn forged_ack(receipt: Receipt) -> Ack {
    Ack { receipt }
}

#[test]
fn adjacent_frames_have_distinct_page_aligned_pas_inside_the_bank() {
    assert_eq!(Frame::A.pa(), POOL_LO);
    assert_eq!(Frame::B.pa(), POOL_LO + PAGE_BYTES as u64);
    assert_eq!(Frame::B.pa(), POOL_HI - PAGE_BYTES as u64);
    assert_ne!(Frame::A.pa(), Frame::B.pa());
    for frame in Frame::all() {
        assert_eq!(frame.pa() & 0xfff, 0);
        assert!(frame.pa() >= POOL_LO && frame.pa() + PAGE_BYTES as u64 <= POOL_HI);
    }
}

#[test]
fn a_new_pool_has_no_lease_and_no_window_use() {
    let pool = pool();
    assert_eq!(pool.space(), Space(7));
    assert_eq!(pool.pe(), Pe(0));
    for frame in Frame::all() {
        assert_eq!(pool.grant(frame), None);
        assert!(pool.page(frame).iter().all(|byte| *byte == 0));
    }
    let forged = Grant {
        frame: Frame::A,
        incarnation: Incarnation(1),
        lease: Lease(1),
    };
    let mut pool = pool;
    assert_eq!(
        pool.reserve(forged, Perms::ReadWrite),
        Err(Refusal::StaleGrant)
    );
    assert_eq!(pool.withdraw(), Err(Refusal::NotMapped));
    assert_eq!(
        pool.scrub_open(forged_ack(forged_receipt()), Frame::A),
        Err(Refusal::NotWithdrawn)
    );
    let forged_completion = Scrub {
        frame: Frame::A,
        incarnation: Incarnation(1),
        effect: Effect(1),
    };
    assert_eq!(pool.allocate(forged_completion), Err(Refusal::NotScrubbed));
}

fn forged_receipt() -> Receipt {
    Receipt {
        effect: Effect(1),
        grant: Grant {
            frame: Frame::A,
            incarnation: Incarnation(1),
            lease: Lease(1),
        },
        revision: Revision(1),
        va: WINDOW_VA,
        perms: Perms::ReadWrite,
        space: Space(7),
        pe: Pe(0),
        op: Op::Clear,
    }
}

#[test]
fn the_initial_scrub_publishes_a_fresh_incarnation_and_lease() {
    let mut pool = pool();
    let grant = initialize(&mut pool, Frame::A);
    assert_eq!(grant.frame, Frame::A);
    assert_eq!(grant.incarnation, Incarnation(2));
    assert_eq!(grant.lease, Lease(1));
    assert_eq!(pool.grant(Frame::A), Some(grant));
    assert!(pool.page(Frame::A).iter().all(|byte| *byte == 0));
    assert_eq!(pool.grant(Frame::B), None);
    assert_eq!(
        pool.initialize_open(Frame::A),
        Err(Refusal::AlreadyInitialized)
    );
    let second = initialize(&mut pool, Frame::B);
    assert_eq!(second.incarnation, Incarnation(2));
    assert_eq!(second.lease, Lease(2));
}

#[test]
fn the_initial_scrub_needs_the_window() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let mapping = map(&mut pool, a, Perms::ReadWrite);
    assert_eq!(pool.initialize_open(Frame::B), Err(Refusal::LeafValid));
    assert_eq!(
        pool.scrub_open(forged_ack(forged_receipt()), Frame::B),
        Err(Refusal::NotWithdrawn)
    );
    assert_eq!(
        pool.initialize_open(Frame::A),
        Err(Refusal::AlreadyInitialized)
    );
    assert_eq!(pool.window_translates(), Some(mapping));
}

#[test]
fn a_scrub_pass_is_single_use_and_belongs_to_one_frame() {
    let mut pool = pool();
    let pass = pool.initialize_open(Frame::A).expect("fresh");
    let wrong = ScrubPass {
        frame: Frame::B,
        ..pass
    };
    assert_eq!(pool.scrub_close(wrong), Err(Refusal::StalePass));
    pool.scrub_close(pass).expect("the open pass");
    assert_eq!(pool.scrub_close(pass), Err(Refusal::StalePass));
    let forged = ScrubPass {
        frame: Frame::A,
        incarnation: Incarnation(2),
        effect: Effect(99),
        initial: true,
    };
    assert_eq!(pool.scrub_close(forged), Err(Refusal::StalePass));
}

#[test]
fn the_scrub_completion_must_be_the_latest_one() {
    let mut pool = pool();
    let pass = pool.initialize_open(Frame::A).expect("fresh");
    let completion = pool.scrub_close(pass).expect("open");
    let wrong_effect = Scrub {
        effect: Effect(completion.effect.0 + 1),
        ..completion
    };
    assert_eq!(pool.allocate(wrong_effect), Err(Refusal::WrongEffect));
    let wrong_incarnation = Scrub {
        incarnation: Incarnation(9),
        ..completion
    };
    assert_eq!(pool.allocate(wrong_incarnation), Err(Refusal::WrongEffect));
    let grant = pool.allocate(completion).expect("the latest completion");
    assert_eq!(pool.allocate(completion), Err(Refusal::AlreadyLeased));
    assert_eq!(pool.grant(Frame::A), Some(grant));
}

#[test]
fn the_allocation_refuses_a_second_eligible_frame() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let b = initialize(&mut pool, Frame::B);
    pool.revoke(b).expect("b is leased");
    let mapping = map(&mut pool, a, Perms::ReadWrite);
    pool.fill_page(mapping, 0x41).expect("read-write");
    let (_receipt, ack) = withdraw_ack(&mut pool);
    pool.revoke(a).expect("a is leased");
    let pass = pool
        .scrub_open(ack, Frame::A)
        .expect("retired and acknowledged");
    let completion = pool.scrub_close(pass).expect("open");
    assert_eq!(pool.allocate(completion), Err(Refusal::NotOnlyEligible));
}

#[test]
fn the_ab_discriminator_produces_b_and_refuses_a() {
    let mut pool = pool();
    let a_initial = initialize(&mut pool, Frame::A);
    let b_initial = initialize(&mut pool, Frame::B);
    assert_eq!(a_initial.lease, Lease(1));
    assert_eq!(b_initial.lease, Lease(2));

    // Step 1: seed B, read it back, retire that mapping and keep B leased.
    let b_write = map(&mut pool, b_initial, Perms::ReadWrite);
    pool.write_word(b_write, 0, B_MARKER).expect("read-write");
    assert_eq!(pool.read_word(b_write, 0), Ok(B_MARKER));
    let (b_seed_receipt, _b_seed_ack) = withdraw_ack(&mut pool);
    assert_eq!(b_seed_receipt.effect, b_write.effect);
    assert_eq!(pool.read_word(b_write, 0), Err(Refusal::NotMapped));

    // Step 1: A is filled with 0x41 and read through the live mapping.
    let a_write = map(&mut pool, a_initial, Perms::ReadWrite);
    pool.fill_page(a_write, 0x41).expect("read-write");
    assert!(pool.page(Frame::A).iter().all(|byte| *byte == 0x41));
    assert_eq!(pool.read_word(a_write, 0), Ok(A_MARKER));

    // Step 2: revoke A's grant, refuse its stale authority, withdraw A with the
    // caller's cut already made, and only then install a read-only B mapping.
    pool.revoke(a_initial).expect("a is leased");
    assert_eq!(
        pool.reserve(a_initial, Perms::ReadOnly),
        Err(Refusal::StaleGrant)
    );
    assert_eq!(pool.read_word(a_write, 0), Err(Refusal::StaleGrant));
    assert_eq!(pool.fill_page(a_write, 0x42), Err(Refusal::StaleGrant));
    let (a_receipt, a_ack) = withdraw_ack(&mut pool);
    assert_eq!(a_receipt.effect, a_write.effect);
    assert_eq!(a_receipt.grant, a_initial);
    assert_eq!(a_receipt.op, Op::Clear);
    let b_read = map(&mut pool, b_initial, Perms::ReadOnly);
    assert_eq!(b_read.revision.0, a_write.revision.0 + 1);
    assert_eq!(pool.read_word(b_read, 0), Ok(B_MARKER));
    assert_ne!(pool.read_word(b_read, 0), Ok(A_MARKER));
    assert_eq!(
        pool.write_word(b_read, 0, A_MARKER),
        Err(Refusal::WrongPerms)
    );
    assert_eq!(pool.fill_page(b_read, 0x42), Err(Refusal::WrongPerms));
    // No initialization of B through the window happened before the read: the
    // modelled page still holds exactly the seeded word and zeroes.
    assert_eq!(pool.page(Frame::B)[..8], B_MARKER.to_le_bytes());
    assert!(pool.page(Frame::B)[8..].iter().all(|byte| *byte == 0));

    // Step 3: unmap B and keep its lease live; close A and scrub it fully.
    let (b_unmap_receipt, _b_unmap_ack) = withdraw_ack(&mut pool);
    assert_eq!(b_unmap_receipt.effect, b_read.effect);
    assert_eq!(pool.grant(Frame::B), Some(b_initial));
    assert_eq!(pool.read_word(b_read, 0), Err(Refusal::NotMapped));
    let pass = pool
        .scrub_open(a_ack, Frame::A)
        .expect("retired and acknowledged");
    let completion = pool.scrub_close(pass).expect("open");
    assert_eq!(completion.incarnation, a_initial.incarnation);
    assert!(pool.page(Frame::A).iter().all(|byte| *byte == 0));

    // Step 3: reallocate the only eligible page with a fresh identity, and
    // refuse every old handle.
    let a_new = pool.allocate(completion).expect("the only eligible page");
    assert_eq!(a_new.frame, Frame::A);
    assert_ne!(a_new.incarnation, a_initial.incarnation);
    assert_ne!(a_new.lease, a_initial.lease);
    assert_ne!(a_new.lease, b_initial.lease);
    assert_eq!(pool.allocate(completion), Err(Refusal::AlreadyLeased));
    assert_eq!(pool.revoke(a_initial), Err(Refusal::StaleGrant));
    assert_eq!(pool.acknowledge(a_receipt), Err(Refusal::UnknownReceipt));
    assert_eq!(pool.read_word(a_write, 0), Err(Refusal::NotMapped));

    // Step 3: a full-page zero read through the fresh checked mapping.
    let a_zero = map(&mut pool, a_new, Perms::ReadOnly);
    assert_eq!(a_zero.grant, a_new);
    let mut offset = 0;
    while offset < PAGE_BYTES {
        assert_eq!(pool.read_word(a_zero, offset), Ok(0));
        offset += 8;
    }
    assert_eq!(
        pool.page(Frame::A)
            .iter()
            .filter(|byte| **byte != 0)
            .count(),
        0
    );
}

#[test]
fn the_window_admits_one_effect_at_a_time() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let request = pool.reserve(a, Perms::ReadWrite).expect("a is live");
    assert_eq!(pool.reserve(a, Perms::ReadOnly), Err(Refusal::Busy));
    assert_eq!(pool.withdraw(), Err(Refusal::NoReservation));
    let mapping = pool.publish(request).expect("the reservation");
    assert_eq!(pool.reserve(a, Perms::ReadOnly), Err(Refusal::LeafValid));
    assert_eq!(pool.initialize_open(Frame::B), Err(Refusal::LeafValid));
    assert_eq!(pool.publish(request), Err(Refusal::NoReservation));
    let _ = mapping;
}

#[test]
fn a_forged_request_cannot_publish() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let request = pool.reserve(a, Perms::ReadWrite).expect("a is live");
    let forged = Request {
        effect: Effect(request.effect.0 + 1),
        ..request
    };
    assert_eq!(pool.publish(forged), Err(Refusal::WrongReservation));
    let other_frame = Request {
        grant: Grant {
            frame: Frame::B,
            ..a
        },
        ..request
    };
    assert_eq!(pool.publish(other_frame), Err(Refusal::WrongReservation));
    pool.publish(request).expect("the real reservation");
}

#[test]
fn a_read_only_mapping_refuses_writes() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let ro = map(&mut pool, a, Perms::ReadOnly);
    assert_eq!(pool.fill_page(ro, 0x41), Err(Refusal::WrongPerms));
    assert_eq!(pool.write_word(ro, 0, A_MARKER), Err(Refusal::WrongPerms));
    assert_eq!(pool.read_word(ro, 0), Ok(0));
    assert!(pool.page(Frame::A).iter().all(|byte| *byte == 0));
}

#[test]
fn access_is_bounded_to_aligned_words_inside_the_page() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let mapping = map(&mut pool, a, Perms::ReadWrite);
    assert_eq!(pool.read_word(mapping, 1), Err(Refusal::WrongOffset));
    assert_eq!(
        pool.write_word(mapping, 7, A_MARKER),
        Err(Refusal::WrongOffset)
    );
    assert_eq!(
        pool.read_word(mapping, PAGE_BYTES),
        Err(Refusal::WrongOffset)
    );
    assert_eq!(
        pool.read_word(mapping, PAGE_BYTES - 4),
        Err(Refusal::WrongOffset)
    );
    assert_eq!(
        pool.write_word(mapping, PAGE_BYTES, 0),
        Err(Refusal::WrongOffset)
    );
    assert_eq!(pool.read_word(mapping, PAGE_BYTES - 8), Ok(0));
    pool.write_word(mapping, PAGE_BYTES - 8, A_MARKER)
        .expect("the last aligned word");
    assert_eq!(pool.read_word(mapping, PAGE_BYTES - 8), Ok(A_MARKER));
}

#[test]
fn a_revoked_grant_is_denied_everywhere() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let mapping = map(&mut pool, a, Perms::ReadWrite);
    pool.revoke(a).expect("a is leased");
    assert_eq!(pool.grant(Frame::A), None);
    assert_eq!(pool.read_word(mapping, 0), Err(Refusal::StaleGrant));
    assert_eq!(pool.fill_page(mapping, 0x41), Err(Refusal::StaleGrant));
    assert_eq!(pool.reserve(a, Perms::ReadOnly), Err(Refusal::StaleGrant));
    assert_eq!(pool.revoke(a), Err(Refusal::StaleGrant));
    // The mapping is still the published one; only the grant is cut.
    assert_eq!(pool.window_translates(), Some(mapping));
}

#[test]
fn a_mapping_cannot_be_used_after_withdrawal() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let mapping = map(&mut pool, a, Perms::ReadWrite);
    let receipt = pool.withdraw().expect("a mapping is published");
    assert_eq!(receipt.op, Op::Clear);
    assert_eq!(pool.read_word(mapping, 0), Err(Refusal::NotMapped));
    assert_eq!(pool.withdraw(), Err(Refusal::NotMapped));
    assert_eq!(pool.window_translates(), None);
}

#[test]
fn a_receipt_is_acknowledged_exactly_once() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    map(&mut pool, a, Perms::ReadWrite);
    let receipt = pool.withdraw().expect("a mapping is published");
    let ack = pool
        .acknowledge(receipt)
        .expect("the first acknowledgement");
    assert_eq!(ack.receipt, receipt);
    assert_eq!(pool.acknowledge(receipt), Err(Refusal::DuplicateReceipt));
}

#[test]
fn forged_receipts_are_refused() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    map(&mut pool, a, Perms::ReadWrite);
    let receipt = pool.withdraw().expect("a mapping is published");

    let cases: [(Receipt, Refusal); 8] = [
        (
            Receipt {
                effect: Effect(99),
                ..receipt
            },
            Refusal::WrongEffect,
        ),
        (
            Receipt {
                grant: Grant {
                    incarnation: Incarnation(9),
                    ..a
                },
                ..receipt
            },
            Refusal::WrongIncarnation,
        ),
        (
            Receipt {
                grant: Grant {
                    lease: Lease(9),
                    ..a
                },
                ..receipt
            },
            Refusal::StaleGrant,
        ),
        (
            Receipt {
                revision: Revision(99),
                ..receipt
            },
            Refusal::WrongRevision,
        ),
        (
            Receipt {
                va: WINDOW_VA + 0x1000,
                ..receipt
            },
            Refusal::WrongVa,
        ),
        (
            Receipt {
                perms: Perms::ReadOnly,
                ..receipt
            },
            Refusal::WrongPerms,
        ),
        (
            Receipt {
                space: Space(8),
                ..receipt
            },
            Refusal::WrongSpace,
        ),
        (
            Receipt {
                pe: Pe(1),
                ..receipt
            },
            Refusal::WrongPe,
        ),
    ];
    for (forged, expected) in cases {
        assert_eq!(pool.acknowledge(forged), Err(expected));
    }
    let wrong_op = Receipt {
        op: Op::ClearAfterUnknown,
        ..receipt
    };
    assert_eq!(pool.acknowledge(wrong_op), Err(Refusal::WrongMapping));
    let other_frame = Receipt {
        grant: Grant {
            frame: Frame::B,
            ..a
        },
        ..receipt
    };
    assert_eq!(pool.acknowledge(other_frame), Err(Refusal::UnknownReceipt));
    pool.acknowledge(receipt)
        .expect("the real receipt still works");
}

#[test]
fn a_replacement_mapping_needs_the_acknowledged_withdrawal() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    map(&mut pool, a, Perms::ReadWrite);
    let receipt = pool.withdraw().expect("a mapping is published");
    assert_eq!(
        pool.reserve(a, Perms::ReadOnly),
        Err(Refusal::NotAcknowledged)
    );
    assert_eq!(
        pool.initialize_open(Frame::A),
        Err(Refusal::AlreadyInitialized)
    );
    pool.acknowledge(receipt).expect("the real receipt");
    let remap = map(&mut pool, a, Perms::ReadOnly);
    assert_eq!(remap.grant, a);
    assert_eq!(pool.read_word(remap, 0), Ok(0));
}

#[test]
fn a_scrub_needs_the_matching_acknowledged_withdrawal() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    map(&mut pool, a, Perms::ReadWrite);
    assert_eq!(
        pool.scrub_open(forged_ack(forged_receipt()), Frame::A),
        Err(Refusal::NotWithdrawn)
    );
    let receipt = pool.withdraw().expect("a mapping is published");
    assert_eq!(
        pool.scrub_open(forged_ack(receipt), Frame::A),
        Err(Refusal::NotAcknowledged)
    );
    let ack = pool.acknowledge(receipt).expect("the real receipt");
    let other = Receipt {
        effect: Effect(98),
        ..receipt
    };
    assert_eq!(
        pool.scrub_open(forged_ack(other), Frame::A),
        Err(Refusal::WrongEffect)
    );
    // The cut has not happened yet: the provider refuses to scrub a leased frame.
    assert_eq!(pool.scrub_open(ack, Frame::A), Err(Refusal::StillLeased));
    pool.revoke(a).expect("a is leased");
    let pass = pool
        .scrub_open(ack, Frame::A)
        .expect("retired and acknowledged");
    assert!(!pass.initial);
    assert_eq!(pass.effect, receipt.effect);
}

#[test]
fn an_allocation_before_the_scrub_is_refused() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    map(&mut pool, a, Perms::ReadWrite);
    let (receipt, _ack) = withdraw_ack(&mut pool);
    pool.revoke(a).expect("a is leased");
    let forged = Scrub {
        frame: Frame::A,
        incarnation: a.incarnation,
        effect: receipt.effect,
    };
    assert_eq!(pool.allocate(forged), Err(Refusal::NotScrubbed));
    assert_eq!(pool.grant(Frame::A), None);
}

#[test]
fn an_uncertain_install_must_be_withdrawn_and_scrubbed_before_reuse() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let request = pool.reserve(a, Perms::ReadOnly).expect("a is live");
    pool.publish_uncertain(request).expect("the reservation");
    assert_eq!(pool.reserve(a, Perms::ReadWrite), Err(Refusal::FrameBusy));
    assert_eq!(
        pool.initialize_open(Frame::A),
        Err(Refusal::AlreadyInitialized)
    );
    let receipt = pool.withdraw().expect("the uncertain effect is retained");
    assert_eq!(receipt.op, Op::ClearAfterUnknown);
    assert_eq!(receipt.effect, request.effect);
    let ack = pool.acknowledge(receipt).expect("the real receipt");
    pool.revoke(a).expect("a is leased");
    let (_, fresh) = scrub_and_allocate(&mut pool, Frame::A, ack);
    assert_ne!(fresh.incarnation, a.incarnation);
    assert_ne!(fresh.lease, a.lease);
    assert_eq!(pool.grant(Frame::A), Some(fresh));
}

#[test]
fn a_quarantined_frame_never_comes_back() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    pool.quarantine(Frame::A).expect("not yet quarantined");
    assert_eq!(pool.quarantine(Frame::A), Err(Refusal::Quarantined));
    assert_eq!(pool.grant(Frame::A), None);
    assert_eq!(pool.initialize_open(Frame::A), Err(Refusal::Quarantined));
    assert_eq!(pool.reserve(a, Perms::ReadWrite), Err(Refusal::StaleGrant));
    let forged = Scrub {
        frame: Frame::A,
        incarnation: a.incarnation,
        effect: Effect(1),
    };
    assert_eq!(pool.allocate(forged), Err(Refusal::Quarantined));
}

#[test]
fn a_quarantined_frame_acknowledges_nothing() {
    // A quarantine can land on a frame whose withdrawal receipt is still
    // outstanding. The receipt is retained, but the frame is terminal: the
    // acknowledgement must refuse as `Quarantined` instead of recording it, so
    // no evidence is accepted out of `Quarantined` and the retained receipt
    // cannot be consumed to open a scrub.
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let mapping = map(&mut pool, a, Perms::ReadWrite);
    let receipt = pool.withdraw().expect("a mapping is published");
    pool.quarantine(Frame::A).expect("not yet quarantined");
    assert_eq!(pool.acknowledge(receipt), Err(Refusal::Quarantined));
    assert_eq!(pool.acknowledge(receipt), Err(Refusal::Quarantined));
    // The retained receipt cannot open a scrub either. `scrub_open` reaches
    // the unacknowledged receipt before the phase, so this refusal is
    // `NotAcknowledged`; a quarantine after an acknowledgement is
    // `Quarantined`. Either way nothing opens.
    assert_eq!(
        pool.scrub_open(forged_ack(receipt), Frame::A),
        Err(Refusal::NotAcknowledged)
    );
    assert_eq!(pool.read_word(mapping, 0), Err(Refusal::NotMapped));
    let forged = Scrub {
        frame: Frame::A,
        incarnation: a.incarnation,
        effect: receipt.effect,
    };
    assert_eq!(pool.allocate(forged), Err(Refusal::Quarantined));
}

#[test]
fn the_pool_quarantines_an_uncertain_frame_that_cannot_be_resolved() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let request = pool.reserve(a, Perms::ReadWrite).expect("a is live");
    pool.publish_uncertain(request).expect("the reservation");
    pool.quarantine(Frame::A).expect("not yet quarantined");
    assert_eq!(pool.withdraw(), Err(Refusal::NotMapped));
    assert_eq!(pool.grant(Frame::A), None);
    assert_eq!(pool.initialize_open(Frame::B), Err(Refusal::Busy));
}

#[test]
fn the_full_page_scrub_zeroes_every_byte() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let mapping = map(&mut pool, a, Perms::ReadWrite);
    pool.fill_page(mapping, 0x41).expect("read-write");
    let tail = PAGE_BYTES - 8;
    let tail_word = 0xdead_beef_cafe_f00d;
    pool.write_word(mapping, tail, tail_word)
        .expect("read-write");
    assert!(pool.page(Frame::A)[..tail].iter().all(|byte| *byte == 0x41));
    assert_eq!(pool.page(Frame::A)[tail..], tail_word.to_le_bytes());
    let (_receipt, ack) = withdraw_ack(&mut pool);
    pool.revoke(a).expect("a is leased");
    let pass = pool
        .scrub_open(ack, Frame::A)
        .expect("retired and acknowledged");
    let completion = pool.scrub_close(pass).expect("open");
    assert!(pool.page(Frame::A).iter().all(|byte| *byte == 0));
    let fresh = pool.allocate(completion).expect("the only eligible page");
    let zero = map(&mut pool, fresh, Perms::ReadOnly);
    assert_eq!(pool.read_word(zero, 0), Ok(0));
    assert_eq!(pool.read_word(zero, PAGE_BYTES - 8), Ok(0));
}

#[test]
fn the_pages_are_independent() {
    let mut pool = pool();
    let a = initialize(&mut pool, Frame::A);
    let b = initialize(&mut pool, Frame::B);
    let a_map = map(&mut pool, a, Perms::ReadWrite);
    pool.fill_page(a_map, 0x41).expect("read-write");
    let (_receipt, _ack) = withdraw_ack(&mut pool);
    let b_map = map(&mut pool, b, Perms::ReadWrite);
    pool.write_word(b_map, 0, B_MARKER).expect("read-write");
    assert_eq!(pool.read_word(b_map, 0), Ok(B_MARKER));
    assert!(pool.page(Frame::A).iter().all(|byte| *byte == 0x41));
    assert_eq!(pool.page(Frame::B)[..8], B_MARKER.to_le_bytes());
    assert!(pool.page(Frame::B)[8..].iter().all(|byte| *byte == 0));
}

// Each case constructs an independently eligible target before occupying the
// shared window with the other frame. Separate tests expose every matrix cell
// even when the baseline admits the first forbidden operation.
#[derive(Clone, Copy)]
enum WindowConsumer {
    Reserve,
    Initialize,
    Scrub,
}

fn shared_window_retains_unresolved_effect(
    source: Frame,
    target: Frame,
    uncertain: bool,
    consumer: WindowConsumer,
) {
    let mut pool = pool();
    let (target_grant, target_ack) = match consumer {
        WindowConsumer::Initialize => (None, None),
        WindowConsumer::Reserve => (Some(initialize(&mut pool, target)), None),
        WindowConsumer::Scrub => {
            let grant = initialize(&mut pool, target);
            map(&mut pool, grant, Perms::ReadWrite);
            let (_, ack) = withdraw_ack(&mut pool);
            pool.revoke(grant).unwrap();
            (None, Some(ack))
        }
    };
    let grant = initialize(&mut pool, source);
    let request = pool.reserve(grant, Perms::ReadWrite).unwrap();
    let receipt = if uncertain {
        pool.publish_uncertain(request).unwrap();
        None
    } else {
        pool.publish(request).unwrap();
        Some(pool.withdraw().unwrap())
    };
    let attempt = |pool: &mut Pool| match consumer {
        WindowConsumer::Reserve => pool
            .reserve(target_grant.unwrap(), Perms::ReadOnly)
            .map(|_| ()),
        WindowConsumer::Initialize => pool.initialize_open(target).map(|_| ()),
        WindowConsumer::Scrub => pool.scrub_open(target_ack.unwrap(), target).map(|_| ()),
    };
    assert!(
        attempt(&mut pool).is_err(),
        "unresolved effect must retain the shared window"
    );
    let receipt = receipt.unwrap_or_else(|| pool.withdraw().unwrap());
    assert_eq!(receipt.effect, request.effect);
    assert_eq!(receipt.grant, request.grant);
    assert_eq!(receipt.revision, request.revision);
    assert_eq!(receipt.va, request.va);
    assert_eq!(receipt.perms, request.perms);
    assert_eq!(
        receipt.op,
        if uncertain {
            Op::ClearAfterUnknown
        } else {
            Op::Clear
        }
    );
    // Withdrawal itself is insufficient; the exact receipt must be acknowledged.
    assert!(attempt(&mut pool).is_err());
    let wrong = Receipt {
        effect: Effect(receipt.effect.0 + 1),
        ..receipt
    };
    assert_eq!(pool.acknowledge(wrong), Err(Refusal::WrongEffect));
    assert!(attempt(&mut pool).is_err());
    let ack = pool.acknowledge(receipt).unwrap();
    assert_eq!(ack.receipt, receipt);
    assert_eq!(pool.acknowledge(receipt), Err(Refusal::DuplicateReceipt));
    assert!(
        attempt(&mut pool).is_ok(),
        "exact acknowledgement must restore progress"
    );
}

macro_rules! shared_window_case {
    ($name:ident, $source:ident, $target:ident, $uncertain:expr, $consumer:ident) => {
        #[test]
        fn $name() {
            shared_window_retains_unresolved_effect(
                Frame::$source,
                Frame::$target,
                $uncertain,
                WindowConsumer::$consumer,
            );
        }
    };
}

shared_window_case!(window_a_uncertain_b_reserve, A, B, true, Reserve);
shared_window_case!(window_a_uncertain_b_initialize, A, B, true, Initialize);
shared_window_case!(window_a_uncertain_b_scrub, A, B, true, Scrub);
shared_window_case!(window_a_withdrawn_b_reserve, A, B, false, Reserve);
shared_window_case!(window_a_withdrawn_b_initialize, A, B, false, Initialize);
shared_window_case!(window_a_withdrawn_b_scrub, A, B, false, Scrub);
shared_window_case!(window_b_uncertain_a_reserve, B, A, true, Reserve);
shared_window_case!(window_b_uncertain_a_initialize, B, A, true, Initialize);
shared_window_case!(window_b_uncertain_a_scrub, B, A, true, Scrub);
shared_window_case!(window_b_withdrawn_a_reserve, B, A, false, Reserve);
shared_window_case!(window_b_withdrawn_a_initialize, B, A, false, Initialize);
shared_window_case!(window_b_withdrawn_a_scrub, B, A, false, Scrub);

#[test]
fn old_acknowledgement_cannot_release_a_newer_window_effect() {
    for source in Frame::all() {
        for uncertain in [false, true] {
            let target = if source == Frame::A {
                Frame::B
            } else {
                Frame::A
            };
            let mut pool = pool();
            let other = initialize(&mut pool, target);
            let grant = initialize(&mut pool, source);
            map(&mut pool, grant, Perms::ReadWrite);
            let (old_receipt, _) = withdraw_ack(&mut pool);
            let request = pool.reserve(grant, Perms::ReadOnly).unwrap();
            if uncertain {
                pool.publish_uncertain(request).unwrap();
                assert_eq!(
                    pool.acknowledge(old_receipt),
                    Err(Refusal::DuplicateReceipt)
                );
            } else {
                pool.publish(request).unwrap();
                let new_receipt = pool.withdraw().unwrap();
                assert_eq!(pool.acknowledge(old_receipt), Err(Refusal::WrongEffect));
                assert!(pool.reserve(other, Perms::ReadOnly).is_err());
                pool.acknowledge(new_receipt).unwrap();
                assert!(pool.reserve(other, Perms::ReadOnly).is_ok());
                continue;
            }
            assert!(pool.reserve(other, Perms::ReadOnly).is_err());
            let new_receipt = pool.withdraw().unwrap();
            assert_eq!(new_receipt.op, Op::ClearAfterUnknown);
            assert_eq!(pool.acknowledge(old_receipt), Err(Refusal::WrongEffect));
            assert!(pool.reserve(other, Perms::ReadOnly).is_err());
            pool.acknowledge(new_receipt).unwrap();
            assert!(pool.reserve(other, Perms::ReadOnly).is_ok());
        }
    }
}

#[test]
fn quarantine_keeps_an_unresolved_window_unavailable() {
    for source in Frame::all() {
        for uncertain in [false, true] {
            let target = if source == Frame::A {
                Frame::B
            } else {
                Frame::A
            };
            let mut pool = pool();
            let other = initialize(&mut pool, target);
            let grant = initialize(&mut pool, source);
            let request = pool.reserve(grant, Perms::ReadWrite).unwrap();
            let receipt = if uncertain {
                pool.publish_uncertain(request).unwrap();
                None
            } else {
                pool.publish(request).unwrap();
                Some(pool.withdraw().unwrap())
            };
            pool.quarantine(source).unwrap();
            if let Some(receipt) = receipt {
                assert_eq!(pool.acknowledge(receipt), Err(Refusal::Quarantined));
            }
            assert!(pool.reserve(other, Perms::ReadOnly).is_err());
        }
    }
}

#[test]
fn duplicate_other_frame_receipt_does_not_release_the_window() {
    for source in Frame::all() {
        for uncertain in [false, true] {
            let target = if source == Frame::A {
                Frame::B
            } else {
                Frame::A
            };
            let mut pool = pool();
            let other = initialize(&mut pool, target);
            map(&mut pool, other, Perms::ReadWrite);
            let (old_receipt, _) = withdraw_ack(&mut pool);
            let grant = initialize(&mut pool, source);
            let request = pool.reserve(grant, Perms::ReadWrite).unwrap();
            let receipt = if uncertain {
                pool.publish_uncertain(request).unwrap();
                assert_eq!(
                    pool.acknowledge(old_receipt),
                    Err(Refusal::DuplicateReceipt)
                );
                assert!(pool.reserve(other, Perms::ReadOnly).is_err());
                pool.withdraw().unwrap()
            } else {
                pool.publish(request).unwrap();
                pool.withdraw().unwrap()
            };
            assert_eq!(
                pool.acknowledge(old_receipt),
                Err(Refusal::DuplicateReceipt)
            );
            assert!(pool.reserve(other, Perms::ReadOnly).is_err());
            pool.acknowledge(receipt).unwrap();
            assert!(pool.reserve(other, Perms::ReadOnly).is_ok());
        }
    }
}
