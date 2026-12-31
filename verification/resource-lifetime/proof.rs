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

    macro_rules! checked_scan {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] { $($init:tt)* }
            while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($finish:tt)* }) => {
            verus! {
                impl<T, const LIMIT: usize> Entry<T, LIMIT> {
                    fn $name($($args)*) -> ($out: $ret) $($contract)* {
                        $($init)*
                        while $($condition)* $($invariants)* $body
                        $($finish)*
                    }
                }
            }
        };
    }

    resource_entry_source!(checked_data, checked_step, checked_scan);

    verus! {

    spec fn owner_count(owners: Seq<(usize, u64)>, slot: usize, end: int) -> nat
        decreases end,
    {
        if end <= 0 {
            0
        } else {
            owner_count(owners, slot, end - 1)
                + if owners[end - 1].0 == slot { 1nat } else { 0nat }
        }
    }

    impl<T, const LIMIT: usize> Entry<T, LIMIT> {
        spec fn accounts(&self, slot: usize, owners: Seq<(usize, u64)>) -> bool {
            &&& self.valid()
            &&& self.refs == owner_count(owners, slot, owners.len() as int)
            &&& forall |i: int| 0 <= i < owners.len() && owners[i].0 == slot
                ==> owners[i].1 == self.generation
        }

        spec fn valid(&self) -> bool {
            &&& self.refs <= LIMIT
            &&& self.value.is_some() == (self.refs > 0)
            &&& self.refs > 0 ==> self.generation > 0
        }

        spec fn contains_key(&self, generation: u64) -> bool {
            self.refs > 0 && self.generation == generation
        }
    }

    // An owner can retire from any position. Enumerating the prefix makes
    // the argument independent of the order of the remaining task slots.
    proof fn count_change(s: Seq<(usize, u64)>, slot: usize, n: int, i: int, new: (usize, u64))
        requires 0 <= i < s.len(), 0 <= n <= s.len(),
        ensures
            owner_count(s.update(i, new), slot, n)
                + (if i < n && s[i].0 == slot { 1nat } else { 0nat })
            == owner_count(s, slot, n)
                + (if i < n && new.0 == slot { 1nat } else { 0nat }),
        decreases n,
    {
        if n > 0 {
            count_change(s, slot, n - 1, i, new);
        }
    }

    proof fn count_zero(s: Seq<(usize, u64)>, slot: usize, n: int)
        requires 0 <= n <= s.len(),
        ensures
            (owner_count(s, slot, n) == 0)
                == (forall |j: int| 0 <= j < n ==> s[j].0 != slot),
        decreases n,
    {
        if n > 0 {
            count_zero(s, slot, n - 1);
        }
    }

    // Compose the checked entry operation with one change to the list
    // observed at a stable point. The kernel constructs this list from
    // tasks. No claim here that it has identified all live tasks.
    fn withdraw_owner<T, const LIMIT: usize>(
        entry: &mut Entry<T, LIMIT>, slot: usize, owners: &[(usize, u64)], i: usize,
    ) -> (out: Option<T>)
        requires
            old(entry).accounts(slot, owners@),
            slot < LIMIT,
            i < owners.len(),
            owners@[i as int].0 == slot,
        ensures
            final(entry).accounts(slot, owners@.update(i as int, (LIMIT, 0u64))),
            out.is_some() == (forall |j: int| 0 <= j < owners.len() && j != i
                ==> owners@[j].0 != slot),
            out.is_some() ==> out == old(entry).value,
            out.is_none() ==> final(entry).value == old(entry).value,
    {
        proof {
            count_change(owners@, slot, owners@.len() as int, i as int, (LIMIT, 0u64));
            let left = owners@.update(i as int, (LIMIT, 0u64));
            count_zero(left, slot, owners@.len() as int);
            assert((forall |j: int| 0 <= j < left.len() ==> left[j].0 != slot)
                == (forall |j: int| 0 <= j < owners.len() && j != i ==> owners@[j].0 != slot)) by {
                if forall |j: int| 0 <= j < owners.len() && j != i ==> owners@[j].0 != slot {
                    assert forall |j: int| 0 <= j < left.len() implies left[j].0 != slot by {
                        if j != i {
                            assert(owners@[j].0 != slot);
                        }
                    }
                } else {
                    let j = choose |j: int| 0 <= j < owners.len() && j != i && owners@[j].0 == slot;
                    assert(left[j].0 == slot);
                }
            }
        }
        entry.release(owners[i].1)
    }

    fn share_owner<T, const LIMIT: usize>(
        entry: &mut Entry<T, LIMIT>, slot: usize, owners: &[(usize, u64)], parent: usize, child: usize,
    )
        requires
            old(entry).accounts(slot, owners@),
            old(entry).refs < LIMIT,
            slot < LIMIT,
            parent < owners.len(), child < owners.len(),
            owners@[parent as int].0 == slot,
            owners@[child as int] == (LIMIT, 0u64),
        ensures
            final(entry).accounts(slot, owners@.update(child as int, owners@[parent as int])),
            final(entry).value == old(entry).value,
    {
        proof {
            count_zero(owners@, slot, owners@.len() as int);
            count_change(owners@, slot, owners@.len() as int, child as int, owners@[parent as int]);
        }
        entry.share(owners[parent].1);
    }

    fn first_owner<T, const LIMIT: usize>(
        entry: &mut Entry<T, LIMIT>, slot: usize, owners: &[(usize, u64)], i: usize, value: T,
    )
        requires
            old(entry).accounts(slot, owners@),
            old(entry).refs == 0,
            old(entry).generation < u64::MAX,
            slot < LIMIT, i < owners.len(),
            owners@[i as int] == (LIMIT, 0u64),
        ensures
            final(entry).accounts(slot, owners@.update(i as int, (slot, final(entry).generation))),
            final(entry).generation > old(entry).generation,
            final(entry).value == Some(value),
    {
        let generation = entry.next_generation().unwrap();
        proof {
            count_zero(owners@, slot, owners@.len() as int);
            count_change(owners@, slot, owners@.len() as int, i as int, (slot, generation));
        }
        entry.put(generation, value);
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
