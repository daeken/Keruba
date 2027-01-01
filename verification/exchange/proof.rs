//! The atomic invariant moves the unique cell permission out of shared
//! storage on claim and restores it, in the right state, at publication.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/exchange.rs"]
mod production;

#[macro_use]
#[allow(unused_macros)]
#[path = "../../kernel/linux/src/worker_cycle.rs"]
mod production_cycle;

mod checked {
    use vstd::prelude::*;
    use vstd::atomic_ghost::{AtomicInvariantPredicate, AtomicUsize};
    use vstd::atomic_with_ghost;
    use vstd::cell::{CellId, pcell_maybe_uninit::{PCell, PointsTo}};

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! checked_methods {
        (impl [$($params:tt)*] $ty:ty {
            $($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block)*
        }) => {
            verus! {
                impl<$($params)*> $ty {
                    $(fn $name($($args)*) -> ($result : $ret)
                        $($contracts)*
                        $body)*
                }
            }
        };
    }

    macro_rules! snapshot {
        ($($value:tt)*) => { ::vstd::prelude::verus_exec_expr! { Ghost($($value)*) } };
    }

    exchange_source!(checked_data, checked_methods, snapshot);
    include!("cycle.rs");

    verus! {

    struct Delivery<T> {
        cell: CellId,
        phase: usize,
        value: Option<T>,
    }
    type Release<T> = Ghost<Delivery<T>>;

    tracked struct Published<T> {
        tracked permission: Option<PointsTo<T>>,
        ghost value: Option<T>,
    }

    struct Inv;
    impl<T> AtomicInvariantPredicate<CellId, usize, Published<T>> for Inv {
        closed spec fn atomic_inv(id: CellId, state: usize, published: Published<T>) -> bool {
            match published.permission {
                None => state == HELD && published.value.is_none(),
                Some(p) => p.id() == id && match published.value {
                    None => state == EMPTY && p.is_uninit(),
                    Some(value) => (state == REQUEST || state == RESPONSE)
                        && p.is_init() && p.value() == value,
                },
            }
        }
    }

    struct Exchange<T> {
        state: AtomicUsize<CellId, Published<T>, Inv>,
        cell: PCell<T>,
    }

    struct Permit<'a, T> {
        slot: &'a Exchange<T>,
        perm: Tracked<PointsTo<T>>,
        origin: Ghost<usize>,
        claimed: Ghost<Option<T>>,
    }

    impl<T> Exchange<T> {
        spec fn wf(&self) -> bool {
            self.state.well_formed() && self.state.constant() == self.cell.id()
        }

        const fn new() -> (s: Self)
            ensures s.wf(),
        {
            let (cell, Tracked(p)) = PCell::empty();
            let state = AtomicUsize::new(
                Ghost(cell.id()), EMPTY,
                Tracked(Published { permission: Some(p), value: None }),
            );
            Self { state, cell }
        }

        fn phase(&self) -> usize
            requires self.wf(),
        {
            self.state.load()
        }

        fn acquire_if(&self, expected: usize) -> (out: Option<Permit<'_, T>>)
            requires self.wf(), expected == EMPTY || expected == REQUEST || expected == RESPONSE,
            ensures match out {
                Some(permit) => {
                    &&& permit.slot == self
                    &&& permit.wf()
                    &&& permit.origin@ == expected
                    &&& permit.matches_claim()
                },
                None => true,
            },
        {
            assert!(matches!(expected, EMPTY | REQUEST | RESPONSE));
            let tracked permission: Option<PointsTo<T>>;
            let ghost claimed: Option<T>;
            let result = atomic_with_ghost!(&self.state => compare_exchange(expected, HELD);
                returning ret;
                ghost g => {
                    if ret.is_ok() {
                        claimed = g.value;
                        permission = g.permission;
                        g = Published { permission: None, value: None };
                    } else {
                        claimed = None;
                        permission = None;
                    }
                }
            );
            if result.is_ok() {
                let tracked p = permission.tracked_unwrap();
                Some(Permit { slot: self, perm: Tracked(p), origin: Ghost(expected), claimed: Ghost(claimed) })
            } else {
                None
            }
        }
    }

    impl<'a, T> Permit<'a, T> {
        spec fn wf(&self) -> bool {
            self.slot.wf() && self.perm@.id() == self.slot.cell.id()
        }

        spec fn matches_claim(&self) -> bool {
            if self.origin@ == EMPTY {
                self.perm@.is_uninit() && self.claimed@.is_none()
            } else {
                self.perm@.is_init() && self.claimed@ == Some(self.perm@.value())
            }
        }

        fn put(&mut self, value: T)
            requires old(self).wf(), old(self).perm@.is_uninit(),
            ensures
                final(self).wf(),
                final(self).slot == old(self).slot,
                final(self).origin == old(self).origin,
                final(self).claimed == old(self).claimed,
                final(self).perm@.is_init(),
                final(self).perm@.value() == value,
        {
            self.slot.cell.put(Tracked(self.perm.borrow_mut()), value)
        }

        fn take(&mut self) -> (value: T)
            requires old(self).wf(), old(self).origin@ != EMPTY, old(self).matches_claim(),
            ensures
                final(self).wf(),
                final(self).slot == old(self).slot,
                final(self).origin == old(self).origin,
                final(self).claimed == old(self).claimed,
                final(self).perm@.is_uninit(),
                Some(value) == old(self).claimed@,
        {
            self.slot.cell.take(Tracked(self.perm.borrow_mut()))
        }

        fn publish(self, next: usize, evidence: Ghost<Option<T>>) -> (sent: Release<T>)
            requires
                self.wf(),
                (self.origin@ == EMPTY && next == REQUEST
                    || self.origin@ == REQUEST && next == RESPONSE
                    || self.origin@ == RESPONSE && next == EMPTY),
                if next == EMPTY {
                    self.perm@.is_uninit() && evidence@ == self.claimed@
                } else {
                    self.perm@.is_init() && evidence@ == Some(self.perm@.value())
                },
            ensures
                sent@.cell == self.slot.cell.id(),
                sent@.phase == next,
                sent@.value == if next == EMPTY { None } else { evidence@ },
        {
            let tracked mut p = self.perm.get();
            atomic_with_ghost!(&self.slot.state => store(next);
                update prev -> after;
                ghost g => {
                    if let Some(ref other) = g.permission {
                        p.is_exclusive(other);
                        assert(false);
                    }
                    assert(prev == HELD);
                    g = Published {
                        permission: Some(p),
                        value: if next == EMPTY { None } else { evidence@ },
                    };
                }
            );
            Ghost(Delivery {
                cell: self.slot.cell.id(), phase: next,
                value: if next == EMPTY { None } else { evidence@ },
            })
        }
    }

    impl<'a, T> Work<'a, T> {
        spec fn ready(&self) -> bool {
            self.permit.wf() && self.permit.origin@ == REQUEST && self.permit.perm@.is_uninit()
        }
    }

    }
}
