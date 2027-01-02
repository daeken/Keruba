//! Check the production transitions for one slot of a resource pool.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/resources/lifetime.rs"]
mod production;

#[macro_use]
#[path = "../../kernel/linux/src/process/members.rs"]
mod membership;

#[macro_use]
#[path = "../../kernel/linux/src/resources/detach.rs"]
mod retirement;

#[macro_use]
#[path = "../../kernel/linux/src/resources/owners.rs"]
mod owners;

#[macro_use]
#[path = "../../kernel/linux/src/resources/exec.rs"]
mod execution;

#[macro_use]
#[path = "../../kernel/linux/src/resources/files.rs"]
mod files;

#[macro_use]
#[path = "../../kernel/linux/src/fd/record_owner.rs"]
mod binding;

mod checked {
    use vstd::prelude::*;
    use core::marker::PhantomData;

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
        ($vis:vis fn $name:ident <$o:ident : $bound:ident<T>> ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] { $($init:tt)* }
            while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($finish:tt)* }) => {
            verus! {
                impl<T, const LIMIT: usize> Entry<T, LIMIT> {
                    fn $name<$o: $bound<T>>($($args)*) -> ($out: $ret) $($contract)* {
                        $($init)*
                        while $($condition)* $($invariants)* $body
                        $($finish)*
                    }
                }
            }
        };
    }

    macro_rules! facts {
        ($($body:tt)*) => { ::vstd::prelude::verus_exec_expr! { proof { $($body)* } } };
    }

    resource_entry_source!(checked_data, checked_step, checked_scan, facts);

    // Expand the same membership primitives used by exit. The other
    // operations and the full table scan are checked in thread-members.
    macro_rules! member_step {
        ([] $vis:vis fn retire ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { impl Members {
                fn retire($($args)*) -> ($out: $ret) $($contract)* $body
            } }
        };
        ([] $vis:vis fn is_empty ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { impl Members {
                fn is_empty($($args)*) -> ($out: $ret) $($contract)* $body
            } }
        };
        ($($other:tt)*) => {};
    }

    macro_rules! items {
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_detach {
        ($vis:vis fn $name:ident<$($ty:ident),+> ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name<$($ty),+>($($args)*) -> ($out: $ret) $($contract)* $body }
        };
    }

    macro_rules! project {
        (Vm, $this:ident, $body:expr) => {
            project!(Vm, mm, $this, $body);
        };
        (Fds, $this:ident, $body:expr) => {
            project!(Fds, fd_table, $this, $body);
        };
        ($kind:ident, $field:ident, $this:ident, $body:expr) => {
            verus! {
                impl Owner<$kind> for Task {
                    closed spec fn key(&self) -> (usize, u64) { (self.$field.slot, self.$field.generation) }
                    fn owner_key(&$this) -> (usize, u64) { $body }
                }
            }
        };
    }
    macro_rules! query {
        (fn $name:ident<T, O: Owner<T>>($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name<T, O: Owner<T>>($($args)*) -> ($out: $ret) $($contract)* $body }
        };
    }

    macro_rules! commit {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
        };
    }

    macro_rules! bind_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { impl Fds {
                fn $name($($args)*) -> ($out: $ret) $($contract)* $body
            } }
        };
    }

    record_owner_source!(bind_step);
    private_files_source!(commit, facts);
    shared_exec_source!(commit, facts);
    owners_source!(project, query, facts);
    members_source!(items, member_step, member_step, member_step);
    detach_source!(items, checked_detach, []);

    verus! {

    #[cfg(not(any(server_root, xavier_root)))]
    const TASKS: usize = 16;
    #[cfg(all(server_root, not(xavier_root)))]
    const TASKS: usize = 32;
    #[cfg(xavier_root)]
    const TASKS: usize = 64;

    // The runtime marker is fn() -> T, which has no value in the key.
    // Only PhantomData<T> is needed to separate payload types here.
    type Marker<T> = T;

    // Keep the two typed keys and the optional local context. Opaque
    // labels distinguish old and new payloads without modeling the MMU.
    struct Vm { label: u64 }
    struct Fds { label: u64, record_owner: Option<(usize, u64)> }

    impl Fds {
        spec fn bound(&self, key: (usize, u64)) -> Self {
            Fds { label: self.label, record_owner: Some(key) }
        }
    }

    struct ThreadContext { label: u64 }
    pub(crate) struct Task {
        mm: Key<Vm>,
        fd_table: Key<Fds>,
        context: Option<ThreadContext>,
    }

    pub(crate) trait Owner<T> {
        spec fn key(&self) -> (usize, u64);
        fn owner_key(&self) -> (id: (usize, u64))
            ensures id == self.key();
    }

    spec fn owner_keys<T, O: Owner<T>>(tasks: Seq<O>) -> Seq<(usize, u64)> {
        Seq::new(tasks.len(), |j: int| tasks[j].key())
    }

    impl Members {
        spec fn owns(self, slot: usize) -> bool {
            self.bits & (1u64 << slot) != 0
        }
    }

    impl<T> Key<T> {
        spec fn vacant(self) -> bool {
            self.slot == TASKS && self.generation == 0
        }
    }

    impl<T> Pool<T> {
        spec fn valid(&self) -> bool {
            forall |i: int| 0 <= i < TASKS ==> #[trigger] self.entries@[i].valid()
        }

        spec fn consistent(&self, keys: Seq<(usize, u64)>, i: int) -> bool {
            &&& 0 <= i < keys.len()
            &&& keys[i].0 < TASKS
            &&& self.entries@[keys[i].0 as int].contains_key(keys[i].1)
            &&& self.entries@[keys[i].0 as int].accounts(keys[i].0, keys)
        }

        spec fn holds(&self, key: Key<T>) -> bool {
            key.slot < TASKS && self.entries@[key.slot as int].contains_key(key.generation)
        }

        spec fn withdrew(&self, key: Key<T>, after: Pool<T>, released: Option<T>) -> bool {
            let i = key.slot as int;
            let before = self.entries@[i];
            let next = after.entries@[i];
            &&& self.holds(key)
            &&& after.valid()
            &&& after.entries@ == self.entries@.update(i, next)
            &&& next.generation == before.generation
            &&& next.refs as int == before.refs as int - 1
            &&& released.is_some() == (before.refs == 1)
            &&& if before.refs == 1 {
                released == before.value && next.value.is_none()
            } else {
                next.value == before.value
            }
        }
    }

    impl<T> Pool<T> {
        spec fn can_move(&self, keys: Seq<(usize, u64)>, i: usize, fresh: Key<T>) -> bool {
            let src = keys[i as int].0 as int;
            let dst = self.entries@[fresh.slot as int];
            &&& i < TASKS && fresh.slot < TASKS
            &&& self.consistent(keys, i as int)
            &&& self.entries@[src].refs > 1
            &&& dst.refs == 0
            &&& dst.generation as int + 1 == fresh.generation
            &&& dst.accounts(fresh.slot, keys)
        }
    }

    impl Pool<Vm> {
        spec fn split_into(
            &self, tasks: Seq<Task>, i: usize, fresh: Key<Vm>, image: (Vm, ThreadContext),
            after: Pool<Vm>, next: Seq<Task>,
        ) -> bool {
            let j = i as int;
            &&& self.moved(tasks, i, fresh, after, next)
            &&& next[j].fd_table == tasks[j].fd_table
            &&& next[j].mm == fresh
            &&& next[j].context == Some(image.1)
            &&& after.entries@[fresh.slot as int].value == Some(image.0)
        }
    }

    impl Pool<Fds> {
        spec fn files_split_into(
            &self, tasks: Seq<Task>, i: usize, fresh: Key<Fds>, copy: Fds,
            after: Pool<Fds>, next: Seq<Task>,
        ) -> bool {
            let j = i as int;
            &&& self.moved(tasks, i, fresh, after, next)
            &&& next[j].fd_table == fresh
            &&& next[j].mm == tasks[j].mm
            &&& next[j].context == tasks[j].context
            &&& after.entries@[fresh.slot as int].value
                == Some(copy.bound((fresh.slot, fresh.generation)))
        }
    }

    // Same accounting argument for either typed key. The concrete calls
    // also specify which Task fields and which payload may change.
    impl<T> Pool<T> where Task: Owner<T> {
        spec fn may_split(&self, tasks: Seq<Task>, i: usize, fresh: Key<T>) -> bool {
            &&& self.can_move(owner_keys::<T, Task>(tasks), i, fresh)
            &&& tasks[i as int].context.is_some()
        }

        spec fn moved(
            &self, tasks: Seq<Task>, i: usize, fresh: Key<T>, after: Pool<T>, next: Seq<Task>,
        ) -> bool {
            let j = i as int;
            let src = owner_keys::<T, Task>(tasks)[j].0 as int;
            let dst = fresh.slot as int;
            let prior = self.entries@[src];
            let left = after.entries@[src];
            let installed = after.entries@[dst];
            &&& src != dst
            &&& next == tasks.update(j, next[j])
            &&& owner_keys::<T, Task>(next)[j] == (fresh.slot, fresh.generation)
            &&& after.valid()
            &&& after.entries@ == self.entries@.update(dst, installed).update(src, left)
            &&& left.generation == prior.generation && left.value == prior.value
            &&& left.refs as int == prior.refs as int - 1 && left.refs > 0
            &&& installed.generation == fresh.generation && installed.refs == 1
        }

        spec fn owners_after_split(
            &self, tasks: Seq<Task>, i: usize, fresh: Key<T>, after: Pool<T>, next: Seq<Task>,
        ) -> bool {
            let before = owner_keys::<T, Task>(tasks);
            let keys = owner_keys::<T, Task>(next);
            let selected = i as int;
            let src = before[selected].0;
            &&& keys == before.update(selected, (fresh.slot, fresh.generation))
            &&& after.consistent(keys, selected)
            &&& after.entries@[src as int].accounts(src, keys)
            &&& after.entries@[fresh.slot as int].accounts(fresh.slot, keys)
            &&& exists |j: int| 0 <= j < TASKS && j != selected && keys[j] == before[selected]
            &&& forall |j: int| 0 <= j < TASKS ==> (keys[j].0 == fresh.slot) == (j == selected)
            &&& forall |j: int| 0 <= j < TASKS && self.consistent(before, j)
                ==> after.consistent(keys, j)
        }

        proof fn show_split_owners(
            &self, tasks: Seq<Task>, i: usize, fresh: Key<T>, after: Pool<T>, next: Seq<Task>,
        )
            requires
                tasks.len() == TASKS,
                self.may_split(tasks, i, fresh),
                self.moved(tasks, i, fresh, after, next),
            ensures self.owners_after_split(tasks, i, fresh, after, next),
        {
            let before = owner_keys::<T, Task>(tasks);
            let keys = owner_keys::<T, Task>(next);
            let selected = i as int;
            let src = before[selected].0;
            let dst = fresh.slot;
            let new = (dst, fresh.generation);
            assert(keys =~= before.update(selected, new));
            self.entries@[src as int].shared_iff_another(before, src, selected);
            count_zero(before, dst, TASKS as int);
            count_change(before, src, TASKS as int, selected, new);
            count_change(before, dst, TASKS as int, selected, new);
            assert(after.entries@[src as int].accounts(src, keys));
            assert(after.entries@[dst as int].accounts(dst, keys));
            assert(after.consistent(keys, selected));
            let peer = choose |j: int| 0 <= j < TASKS && j != selected && before[j] == before[selected];
            assert(keys[peer] == before[selected]);
            assert forall |j: int| 0 <= j < TASKS implies (keys[j].0 == dst) == (j == selected) by {
                if j != selected {
                    assert(before[j].0 != dst);
                }
            }
            assert forall |j: int| 0 <= j < TASKS && self.consistent(before, j)
                implies after.consistent(keys, j) by {
                let slot = before[j].0;
                if slot != src && slot != dst {
                    count_change(before, slot, TASKS as int, selected, new);
                    assert(after.entries@[slot as int] == self.entries@[slot as int]);
                    assert(after.entries@[slot as int].accounts(slot, keys));
                }
            }
        }
    }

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
        // Remove the selected key in the specification only. The remaining
        // count is nonzero exactly when another position holds this pair.
        proof fn shared_iff_another(&self, keys: Seq<(usize, u64)>, slot: usize, i: int)
            requires
                self.accounts(slot, keys), slot < TASKS,
                0 <= i < keys.len(), keys[i].0 == slot,
            ensures
                (self.refs > 1) == (exists |j: int| 0 <= j < keys.len()
                    && j != i && keys[j] == keys[i]),
        {
            let left = keys.update(i, (TASKS, 0u64));
            count_change(keys, slot, keys.len() as int, i, (TASKS, 0u64));
            count_zero(left, slot, keys.len() as int);
            assert forall |j: int| 0 <= j < keys.len() implies
                (left[j].0 == slot) == (j != i && keys[j] == keys[i]) by {
                if j != i && keys[j].0 == slot {
                    assert(keys[j].1 == self.generation);
                    assert(keys[i].1 == self.generation);
                }
            }
        }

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
