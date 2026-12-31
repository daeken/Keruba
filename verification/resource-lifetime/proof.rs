//! Check the production transitions for one slot of a resource pool.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/resources/lifetime.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($item:item) => {
            verus! { $item }
        };
    }

    macro_rules! checked_step {
        ([$($qual:tt)*] $vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! {
                impl<T, const LIMIT: usize> Entry<T, LIMIT> {
                    fn $name($($args)*) -> ($out: $ret) $($contract)* $body
                }
            }
        };
    }

    resource_entry_source!(checked_data, checked_step);

    verus! {

    impl<T, const LIMIT: usize> Entry<T, LIMIT> {
        spec fn valid(&self) -> bool {
            &&& self.refs <= LIMIT
            &&& self.value.is_some() == (self.refs > 0)
            &&& self.refs > 0 ==> self.generation > 0
        }

        spec fn contains_key(&self, generation: u64) -> bool {
            self.refs > 0 && self.generation == generation
        }
    }

    // Retiring and reclaiming the same slot preserves the exact old payload
    // for the final releaser and leaves its generation unable to see the new one.
    fn recycle<T, const LIMIT: usize>(slot: &mut Entry<T, LIMIT>, value: T) -> (out: Option<T>)
        requires
            old(slot).valid(),
            old(slot).refs == 1,
            old(slot).generation < u64::MAX,
        ensures
            out == old(slot).value,
            final(slot).valid(),
            final(slot).contains_key(final(slot).generation),
            final(slot).value == Some(value),
            final(slot).generation > old(slot).generation,
            forall |generation: u64| generation <= old(slot).generation
                ==> !#[trigger] final(slot).contains_key(generation),
    {
        let generation = slot.generation;
        let retired = slot.release(generation);
        let missing = slot.get(generation);
        assert(missing.is_none());
        let next = slot.next_generation().unwrap();
        slot.put(next, value);
        let stale = slot.get(generation);
        assert(stale.is_none());
        retired
    }

    }
}
