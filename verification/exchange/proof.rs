//! The atomic invariant moves the unique cell permission out of shared
//! storage on claim and restores it, in the right state, at publication.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/exchange.rs"]
mod production;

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

    exchange_source!(checked_data, checked_methods);

    verus! {

    struct Inv;
    impl<T> AtomicInvariantPredicate<CellId, usize, Option<PointsTo<T>>> for Inv {
        closed spec fn atomic_inv(id: CellId, state: usize, perm: Option<PointsTo<T>>) -> bool {
            match perm {
                None => state == HELD,
                Some(p) => p.id() == id && (
                    (state == EMPTY && p.is_uninit()) ||
                    ((state == REQUEST || state == RESPONSE) && p.is_init())
                ),
            }
        }
    }

    struct Exchange<T> {
        state: AtomicUsize<CellId, Option<PointsTo<T>>, Inv>,
        cell: PCell<T>,
    }

    struct Permit<'a, T> {
        slot: &'a Exchange<T>,
        perm: Tracked<PointsTo<T>>,
        origin: Ghost<usize>,
    }

    impl<T> Exchange<T> {
        spec fn wf(&self) -> bool {
            self.state.well_formed() && self.state.constant() == self.cell.id()
        }

        const fn new() -> (s: Self)
            ensures s.wf(),
        {
            let (cell, Tracked(p)) = PCell::empty();
            let state = AtomicUsize::new(Ghost(cell.id()), EMPTY, Tracked(Some(p)));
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
                    &&& if expected == EMPTY { permit.perm@.is_uninit() } else { permit.perm@.is_init() }
                },
                None => true,
            },
        {
            assert!(matches!(expected, EMPTY | REQUEST | RESPONSE));
            let tracked permission: Option<PointsTo<T>>;
            let result = atomic_with_ghost!(&self.state => compare_exchange(expected, HELD);
                returning ret;
                ghost g => {
                    if ret.is_ok() {
                        permission = g;
                        g = None;
                    } else {
                        permission = None;
                    }
                }
            );
            if result.is_ok() {
                let tracked p = permission.tracked_unwrap();
                Some(Permit { slot: self, perm: Tracked(p), origin: Ghost(expected) })
            } else {
                None
            }
        }
    }

    impl<'a, T> Permit<'a, T> {
        spec fn wf(&self) -> bool {
            self.slot.wf() && self.perm@.id() == self.slot.cell.id()
        }

        fn put(&mut self, value: T)
            requires old(self).wf(), old(self).perm@.is_uninit(),
            ensures
                final(self).wf(),
                final(self).slot == old(self).slot,
                final(self).origin == old(self).origin,
                final(self).perm@.is_init(),
                final(self).perm@.value() == value,
        {
            self.slot.cell.put(Tracked(self.perm.borrow_mut()), value)
        }

        fn take(&mut self) -> (value: T)
            requires old(self).wf(), old(self).perm@.is_init(),
            ensures
                final(self).wf(),
                final(self).slot == old(self).slot,
                final(self).origin == old(self).origin,
                final(self).perm@.is_uninit(),
                value == old(self).perm@.value(),
        {
            self.slot.cell.take(Tracked(self.perm.borrow_mut()))
        }

        fn publish(self, next: usize)
            requires
                self.wf(),
                (self.origin@ == EMPTY && next == REQUEST
                    || self.origin@ == REQUEST && next == RESPONSE
                    || self.origin@ == RESPONSE && next == EMPTY),
                if next == EMPTY { self.perm@.is_uninit() } else { self.perm@.is_init() },
        {
            let tracked mut p = self.perm.get();
            atomic_with_ghost!(&self.slot.state => store(next);
                update prev -> after;
                ghost g => {
                    if let Some(ref other) = g {
                        p.is_exclusive(other);
                        assert(false);
                    }
                    assert(prev == HELD);
                    g = Some(p);
                }
            );
        }
    }

    impl<'a, T> Work<'a, T> {
        spec fn ready(&self) -> bool {
            self.permit.wf() && self.permit.origin@ == REQUEST && self.permit.perm@.is_uninit()
        }
    }

    }
}
