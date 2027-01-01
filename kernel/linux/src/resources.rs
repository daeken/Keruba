//! Bounded, generation-checked resources owned by CPU 0. Keys are indices,
//! not owning references. Each live task that holds a key accounts for one
//! reference, independently of where it is scheduled.
use core::{
    marker::PhantomData,
    ops::{Index, IndexMut},
};

use crate::{TASKS, Task, ThreadContext, process::Members, vm::Vm};
use keruba_linux::fd::{Fds, Files};

#[macro_use]
mod detach;
#[macro_use]
mod exec;
#[macro_use]
mod files;
#[macro_use]
mod owners;

mod lifetime;
use lifetime::{Entry, Owner};

// A key identifies the payload type without owning a T.
type Marker<T> = fn() -> T;

macro_rules! data {
    ($($item:item)*) => { $($item)* };
}
macro_rules! step {
    ($vis:vis fn $name:ident<$($type:ident),+> ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name<$($type),+>($($args)*) -> $ret $body
    };
}

detach_source!(data, step, [pub(crate)]);

macro_rules! project {
    ($kind:ident, $this:ident, $body:expr) => {
        impl Owner<$kind> for Task {
            fn owner_key(&$this) -> (usize, u64) {
                $body
            }
        }
    };
}
macro_rules! query {
    (fn $name:ident<T, O: Owner<T>>($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        fn $name<T, O: Owner<T>>($($args)*) -> $ret $body
    };
}
macro_rules! runtime_facts {
    ($($body:tt)*) => {};
}
owners_source!(project, query, runtime_facts);

macro_rules! commit {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}
shared_exec_source!(commit, runtime_facts);
private_files_source!(commit, runtime_facts);

impl<T> Key<T> {
    /// The scheduler records this pair across selection and worker handoff.
    /// There is no conversion from a recorded identity back into a key.
    pub fn identity(self) -> (usize, u64) {
        (self.slot, self.generation)
    }
}
impl<T> Clone for Key<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Key<T> {}
impl<T> PartialEq for Key<T> {
    fn eq(&self, rhs: &Self) -> bool {
        self.slot == rhs.slot && self.generation == rhs.generation
    }
}
impl<T> Eq for Key<T> {}

impl<T> Pool<T> {
    pub const fn new() -> Self {
        Self {
            entries: [const { Entry::empty() }; TASKS],
        }
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn occupied(&self) -> usize {
        self.entries.iter().filter(|item| item.refs > 0).count()
    }

    /// CPU 0 must finish publishing or withdrawing keys before this check.
    pub fn users(&self, tasks: &[Task; TASKS], i: usize) -> usize
    where
        Task: Owner<T>,
    {
        checked_refs(self, tasks, i).expect("resource owner mismatch")
    }

    /// At quiescence, check unoccupied slots and task state as well.
    pub fn assert_owners(&self, tasks: &[Task; TASKS])
    where
        Task: Owner<T>,
    {
        for task in tasks {
            let (slot, generation) = <Task as Owner<T>>::owner_key(task);
            if task.active() {
                assert!(slot < TASKS);
            } else {
                assert_eq!((slot, generation), (TASKS, 0));
            }
        }
        for (slot, entry) in self.entries.iter().enumerate() {
            assert!(entry.accounts_for(slot, tasks), "resource owner mismatch");
        }
    }

    /// Every live task has surrendered its key. A zero refcount on its own
    /// is insufficient if the last release left a value behind.
    pub fn assert_drained(&self) {
        assert!(
            self.entries
                .iter()
                .all(|e| e.refs == 0 && e.value.is_none()),
            "live resource after task drain"
        );
    }

    /// Preflight before a fork or other operation with external side effects.
    /// No intervening allocation from the same pool is permitted before put.
    pub fn vacant(&self) -> Result<Key<T>, i32> {
        self.entries
            .iter()
            .enumerate()
            .find_map(|(slot, item)| {
                Some(Key {
                    slot,
                    generation: item.next_generation()?,
                    kind: PhantomData,
                })
            })
            .ok_or(11)
    }

    pub fn put(&mut self, key: Key<T>, value: T) -> Key<T> {
        self.entries[key.slot].put(key.generation, value);
        key
    }

    pub fn get(&self, key: Key<T>) -> Option<&T> {
        self.entries.get(key.slot)?.get(key.generation)
    }

    fn entry_mut(&mut self, key: Key<T>) -> &mut Entry<T, TASKS> {
        let item = &mut self.entries[key.slot];
        assert!(item.live_key(key.generation));
        item
    }

    pub fn refs(&self, key: Key<T>) -> usize {
        let item = &self.entries[key.slot];
        assert!(item.live_key(key.generation));
        item.refs
    }

    pub fn share(&mut self, key: Key<T>) -> Key<T> {
        self.entries[key.slot].share(key.generation);
        key
    }

    #[cfg(test)]
    pub fn release(&mut self, key: Key<T>) -> Option<T> {
        self.entries[key.slot].release(key.generation)
    }
}

impl Pool<Fds> {
    /// Publish a fully prepared table under a fresh generation. Classic
    /// record locks are owned by this key, independently of process identity.
    pub(crate) fn put_files(&mut self, key: Key<Fds>, mut fds: Fds) -> Key<Fds> {
        fds.bind_record_owner(key.identity());
        self.put(key, fds)
    }

    /// Reserve a slot before taking open-file references. The copy has
    /// private descriptor flags and shares open file descriptions only.
    pub(crate) fn copy_files(
        &mut self,
        files: &mut Files,
        source: Key<Fds>,
    ) -> Result<Key<Fds>, i32> {
        let key = self.vacant()?;
        let copy = files.fork(&self[source])?;
        Ok(self.put_files(key, copy))
    }
}

impl<T> Index<Key<T>> for Pool<T> {
    type Output = T;
    fn index(&self, key: Key<T>) -> &T {
        self.get(key).expect("stale resource key")
    }
}
impl<T> IndexMut<Key<T>> for Pool<T> {
    fn index_mut(&mut self, key: Key<T>) -> &mut T {
        self.entry_mut(key).value.as_mut().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_files_can_bind_their_lock_owner_only_once() {
        let mut fds = Fds::new();
        assert!(!fds.try_bind_record_owner((1, 0)));
        assert!(fds.try_bind_record_owner((1, 7)));
        assert!(!fds.try_bind_record_owner((1, 7)));
        assert!(!fds.try_bind_record_owner((2, 8)));
        assert!(fds.record_owner_is((1, 7)));
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn private_files_preserve_the_copy_on_refusal_and_move_just_one_task() {
        use crate::test_support::{USER, kernel};
        use keruba_linux::fd::{FD_CLOEXEC, FileLimit};

        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let old = k.task().fd_table;
        let (read, _) = k
            .files
            .pipe2(&mut k.tables[old], FileLimit::INITIAL, 0)
            .unwrap();
        let stale = k.tables.put_files(k.tables.vacant().unwrap(), Fds::new());
        k.tables.release(stale).unwrap();
        let fresh = k.tables.vacant().unwrap();
        assert_eq!(fresh.identity(), (stale.slot, stale.generation + 1));
        let mut copy = Some(k.files.fork(&k.tables[old]).unwrap());
        k.files
            .setfd(copy.as_mut().unwrap(), read, FD_CLOEXEC)
            .unwrap();
        let mut refuse = |k: &mut crate::Kernel<'_>, i, key| {
            let before = k.tables.refs(old);
            assert!(!commit_private_files(
                &mut k.tables,
                &mut k.tasks,
                i,
                key,
                &mut copy
            ));
            assert_eq!(k.tables.refs(old), before);
            assert!(k.tables.vacant().unwrap() == fresh);
            assert_eq!(k.files.getfd(copy.as_ref().unwrap(), read), Ok(FD_CLOEXEC));
            assert!(k.tables[old].record_owner_is(old.identity()));
        };
        // A sole user has no reason to split.
        refuse(&mut k, 0, fresh);
        for pid in [2, 3] {
            assert_eq!(
                k.process_call(220, [0x100 | 0x400 | 17, USER + 4096, 0, 0, 0, 0]),
                Ok(pid)
            );
        }
        let parent = k.tasks[0].choice(0).unwrap();
        let child = k.tasks[1].choice(1).unwrap();
        let peer = k.tasks[2].choice(2).unwrap();
        let mm = k.tasks[1].mm;
        for (i, key) in [
            (TASKS, fresh),
            (1, Key::NONE),
            (1, stale),
            (1, old),
            (3, fresh),
        ] {
            refuse(&mut k, i, key);
        }
        let away = k.tasks[1].context.take();
        refuse(&mut k, 1, fresh);
        k.tasks[1].context = away;
        let extra = k.tables.share(old);
        refuse(&mut k, 1, fresh);
        assert!(k.tables.release(extra).is_none());
        k.tasks[3].fd_table = stale;
        refuse(&mut k, 1, fresh);
        k.tasks[3].fd_table = Key::NONE;
        let mut attached = Fds::new();
        attached.bind_record_owner(old.identity());
        let mut invalid = Some(attached);
        assert!(!commit_private_files(
            &mut k.tables,
            &mut k.tasks,
            1,
            fresh,
            &mut invalid
        ));
        assert!(invalid.unwrap().record_owner_is(old.identity()));
        assert!(!commit_private_files(
            &mut k.tables,
            &mut k.tasks,
            1,
            fresh,
            &mut None
        ));
        assert_eq!(k.tasks[1].choice(1), Some(child));
        assert_eq!(k.tables.users(&k.tasks, 1), 3);
        k.assert_task_ownership();

        assert!(commit_private_files(
            &mut k.tables,
            &mut k.tasks,
            1,
            fresh,
            &mut copy
        ));
        assert!(copy.is_none());
        assert_eq!(k.tasks[0].choice(0), Some(parent));
        assert_eq!(k.tasks[2].choice(2), Some(peer));
        assert!(k.tasks[1].mm == mm && k.tasks[1].fd_table == fresh);
        assert_eq!(k.tables.users(&k.tasks, 0), 2);
        assert_eq!(k.tables.users(&k.tasks, 1), 1);
        assert!(k.tables[old].record_owner_is(old.identity()));
        assert!(k.tables[fresh].record_owner_is(fresh.identity()));
        assert_eq!(k.files.getfd(&k.tables[old], read), Ok(0));
        assert_eq!(k.files.getfd(&k.tables[fresh], read), Ok(FD_CLOEXEC));
        k.assert_task_ownership();
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }

    #[cfg(not(any(feature = "disk", keruba_network)))]
    #[test]
    fn shared_exec_refuses_an_incomplete_transfer_before_consuming_the_image() {
        use crate::test_support::{USER, kernel};
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let current = k.task().mm;
        let stale = k.spaces.put(
            k.spaces.vacant().unwrap(),
            Vm::new(k.memory.space().unwrap(), 0),
        );
        let old = k.spaces.release(stale).unwrap();
        k.memory.destroy(old.space.unwrap());
        let fresh = k.spaces.vacant().unwrap();
        assert_eq!(fresh.slot, stale.slot);
        assert_eq!(fresh.generation, stale.generation + 1);

        let space = k.memory.space().unwrap();
        let (mut context, space) = k.memory.bind(space, crate::Registers::default()).split();
        context.regs.tls = 731;
        let mut image = Some((Vm::new(space, 0), context));
        let mut reject = |k: &mut crate::Kernel<'_>, i, key| {
            let before = k.spaces.refs(current);
            assert!(!commit_shared_exec(
                &mut k.spaces,
                &mut k.tasks,
                i,
                key,
                &mut image
            ));
            assert_eq!(k.spaces.refs(current), before);
            assert!(k.spaces.vacant().unwrap() == fresh);
            assert_eq!(image.as_ref().unwrap().1.regs.tls, 731);
        };
        let parent = k.tasks[0].choice(0).unwrap();
        // A sole owner should retain its VM key and replace its root in place.
        reject(&mut k, 0, fresh);
        for pid in [2, 3] {
            assert_eq!(
                k.process_call(220, [0x100 | 17, USER + 4096, 0, 0, 0, 0]),
                Ok(pid)
            );
        }
        let child = k.tasks[1].choice(1).unwrap();
        let sibling = k.tasks[2].choice(2).unwrap();
        let files = k.tasks[1].fd_table;
        for (i, key) in [
            (TASKS, fresh),
            (1, Key::NONE),
            (1, stale),
            (1, current),
            (3, fresh),
        ] {
            reject(&mut k, i, key);
        }
        let away = k.tasks[1].context.take();
        reject(&mut k, 1, fresh);
        k.tasks[1].context = away;
        let extra = k.spaces.share(current);
        reject(&mut k, 1, fresh);
        assert!(k.spaces.release(extra).is_none());
        // A stray key can point at a vacant slot without changing its entry.
        k.tasks[3].mm = stale;
        reject(&mut k, 1, fresh);
        k.tasks[3].mm = Key::NONE;
        assert!(!commit_shared_exec(
            &mut k.spaces,
            &mut k.tasks,
            1,
            fresh,
            &mut None
        ));
        assert_eq!(k.tasks[1].choice(1), Some(child));
        assert_eq!(k.spaces.users(&k.tasks, 1), 3);
        assert!(k.spaces.vacant().unwrap() == fresh);
        assert_eq!(image.as_ref().unwrap().1.regs.tls, 731);
        k.assert_task_ownership();

        assert!(commit_shared_exec(
            &mut k.spaces,
            &mut k.tasks,
            1,
            fresh,
            &mut image
        ));
        assert!(image.is_none());
        assert_eq!(k.tasks[0].choice(0), Some(parent));
        assert_eq!(k.tasks[2].choice(2), Some(sibling));
        assert!(k.tasks[1].mm == fresh && k.tasks[1].fd_table == files);
        assert_eq!(k.tasks[1].ctx().regs.tls, 731);
        assert_eq!(k.spaces.users(&k.tasks, 0), 2);
        assert_eq!(k.spaces.users(&k.tasks, 1), 1);
        k.assert_task_ownership();
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }

    #[test]
    fn retirement_keeps_the_three_last_owner_decisions_independent() {
        let slot = TASKS - 1;
        for (keep_vm, keep_files, keep_group) in
            (0..8).map(|i| (i & 1 != 0, i & 2 != 0, i & 4 != 0))
        {
            let mut spaces = Pool::new();
            let mut tables = Pool::new();
            let other = tables.put(tables.vacant().unwrap(), String::from("unrelated"));
            let vm = spaces.put(spaces.vacant().unwrap(), String::from("root"));
            let table = tables.put(tables.vacant().unwrap(), String::from("files"));
            assert_ne!(vm.slot, table.slot);
            let mut members = Members::vacant().join(slot).unwrap();
            if keep_group {
                members = members.join(0).unwrap();
            }
            if keep_vm {
                spaces.share(vm);
            }
            if keep_files {
                tables.share(table);
            }
            let mut ctx = Some(String::from("registers"));
            let (mut mm, mut files) = (vm, table);
            let released = detach(
                slot,
                &mut members,
                &mut ctx,
                &mut mm,
                &mut files,
                &mut spaces,
                &mut tables,
            )
            .unwrap();
            assert!(ctx.is_none() && mm == Key::NONE && files == Key::NONE);
            assert_eq!(released.last_thread, !keep_group);
            assert_eq!(members.count(), usize::from(keep_group));
            assert_eq!(members.sole(0), keep_group);
            assert_eq!(released.vm.as_deref(), (!keep_vm).then_some("root"));
            assert_eq!(released.files.as_deref(), (!keep_files).then_some("files"));
            assert_eq!(
                spaces.get(vm).map(String::as_str),
                keep_vm.then_some("root")
            );
            assert_eq!(
                tables.get(table).map(String::as_str),
                keep_files.then_some("files")
            );
            if keep_vm {
                assert_eq!(spaces.release(vm).as_deref(), Some("root"));
            }
            if keep_files {
                assert_eq!(tables.release(table).as_deref(), Some("files"));
            }
            assert_eq!(tables.release(other).as_deref(), Some("unrelated"));
            spaces.assert_drained();
            tables.assert_drained();
        }
    }

    #[test]
    fn invalid_retirement_cannot_release_either_half() {
        let mut spaces = Pool::new();
        let mut tables = Pool::new();
        let first_vm = spaces.put(spaces.vacant().unwrap(), 7u64);
        let first_file = tables.put(tables.vacant().unwrap(), 19u32);
        assert_eq!(spaces.release(first_vm), Some(7));
        assert_eq!(tables.release(first_file), Some(19));
        let vm = spaces.put(spaces.vacant().unwrap(), 17u64);
        let table = tables.put(tables.vacant().unwrap(), 29u32);
        let active = Members::vacant().join(2).unwrap();
        for (slot, selected, present, mm, files) in [
            (2, active, true, first_vm, table),
            (2, active, true, vm, first_file),
            (2, active, true, Key::NONE, table),
            (2, active, true, vm, Key::NONE),
            (2, active, false, vm, table),
            (1, active, true, vm, table),
            (2, Members::vacant(), true, vm, table),
            (TASKS, active, true, vm, table),
            (usize::MAX, active, true, vm, table),
        ] {
            let mut group = selected;
            let mut ctx = present.then_some(23);
            let (mut m, mut f) = (mm, files);
            assert!(
                detach(
                    slot,
                    &mut group,
                    &mut ctx,
                    &mut m,
                    &mut f,
                    &mut spaces,
                    &mut tables
                )
                .is_none()
            );
            assert_eq!(ctx, present.then_some(23));
            assert!(m == mm && f == files);
            assert_eq!(group, selected);
            assert_eq!((spaces.refs(vm), tables.refs(table)), (1, 1));
            assert_eq!((spaces[vm], tables[table]), (17, 29));
        }
        assert_eq!(spaces.release(vm), Some(17));
        assert_eq!(tables.release(table), Some(29));
        spaces.assert_drained();
        tables.assert_drained();
    }

    #[test]
    fn selected_count_requires_a_live_key_and_unanimous_generations_for_only_its_slot() {
        let mut pool = Pool::<u32>::new();
        let mut owners = [(TASKS, 0); TASKS];
        let retired = pool.put(pool.vacant().unwrap(), 17);
        assert_eq!(pool.release(retired), Some(17));
        let key = pool.put(pool.vacant().unwrap(), 18);
        let other = pool.put(pool.vacant().unwrap(), 19);
        let last = TASKS - 1;
        owners[0] = other.identity();
        owners[last] = key.identity();
        assert_eq!(checked_refs(&pool, &owners, TASKS), None);
        assert_eq!(checked_refs(&pool, &owners, 1), None);
        assert_eq!(checked_refs(&pool, &owners, last), Some(1));
        let second = pool.share(key);
        assert_eq!(checked_refs(&pool, &owners, last), None);
        owners[1] = retired.identity();
        assert_eq!(checked_refs(&pool, &owners, last), None);
        assert_eq!(checked_refs(&pool, &owners, 1), None);
        assert_eq!(checked_refs(&pool, &owners, 0), Some(1));
        owners[1] = second.identity();
        assert_eq!(checked_refs(&pool, &owners, last), Some(2));
        assert_eq!(checked_refs(&pool, &owners, 1), Some(2));
        pool.release(key);
        assert_eq!(checked_refs(&pool, &owners, last), None);
        assert_eq!(pool.release(second), Some(18));
        assert_eq!(checked_refs(&pool, &owners, 1), None);
        assert_eq!(pool.release(other), Some(19));
        pool.assert_drained();
    }

    #[test]
    fn owner_scan_rejects_stale_extra_missing_and_retired_keys() {
        let mut entry = Entry::<u8, 3>::empty();
        let other = (3, 7);
        let none = (4, 0);
        assert!(entry.accounts_for(2, &[other, none]));
        assert!(!entry.accounts_for(2, &[(2, 0)]));
        entry.put(1, 77);
        entry.share(1);
        let first = (2, 1);
        assert!(entry.accounts_for(2, &[other, first, none, first]));
        assert!(!entry.accounts_for(2, &[first]));
        assert!(!entry.accounts_for(2, &[first, first, first]));
        assert!(!entry.accounts_for(2, &[(2, 0), first]));
        assert_eq!(entry.release(1), None);
        assert!(entry.accounts_for(2, &[first, none, other]));
        assert_eq!(entry.release(1), Some(77));
        assert!(entry.accounts_for(2, &[other, none]));
        assert!(!entry.accounts_for(2, &[first]));
        entry.put(2, 88);
        assert!(entry.accounts_for(2, &[other, (2, 2)]));
        assert!(!entry.accounts_for(2, &[other, first]));
    }

    #[test]
    fn owner_scan_checks_the_payload_and_reference_limit() {
        let mut entry = Entry::<u8, 1>::empty();
        entry.value = Some(8);
        assert!(!entry.accounts_for(0, &[] as &[(usize, u64)]));
        entry.refs = 1;
        assert!(!entry.accounts_for(0, &[(0, 0)]));
        entry.generation = 3;
        assert!(entry.accounts_for(0, &[(0, 3)]));
        entry.refs = 2;
        assert!(!entry.accounts_for(0, &[(0, 3), (0, 3)]));
        entry.value = None;
        entry.refs = 1;
        assert!(!entry.accounts_for(0, &[(0, 3)]));
    }

    #[test]
    fn last_reference_returns_the_value_and_reuse_rejects_the_old_key() {
        let mut pool = Pool::new();
        let first = pool.put(pool.vacant().unwrap(), 1);
        let sibling = pool.share(first);
        assert_eq!(pool.refs(first), 2);
        pool[first] = 2;
        assert_eq!(pool[sibling], 2);
        assert_eq!(pool.release(first), None);
        assert_eq!(pool.release(sibling), Some(2));
        assert_eq!(pool.get(first), None);
        let next = pool.put(pool.vacant().unwrap(), 3);
        assert_eq!(next.slot, first.slot);
        assert!(first != next);
        assert_eq!(pool.get(first), None);
        assert_eq!(pool.release(next), Some(3));
    }

    #[test]
    fn exhausted_generations_never_wrap() {
        let mut pool = Pool::<u8>::new();
        pool.entries[0].generation = u64::MAX - 1;
        let last = pool.vacant().unwrap();
        assert_eq!((last.slot, last.generation), (0, u64::MAX));
        let last = pool.put(last, 7);
        assert_eq!(pool.release(last), Some(7));
        assert_eq!(pool.vacant().unwrap().slot, 1);
        for item in &mut pool.entries[1..] {
            item.generation = u64::MAX;
        }
        assert_eq!(pool.vacant().err(), Some(11));
    }

    #[test]
    fn every_reference_up_to_the_limit_keeps_the_slot_live() {
        let mut pool = Pool::new();
        let key = pool.put(pool.vacant().unwrap(), 5);
        for refs in 2..=TASKS {
            assert!(pool.share(key) == key);
            assert_eq!(pool.refs(key), refs);
        }
        for refs in (1..TASKS).rev() {
            assert_eq!(pool.release(key), None);
            assert_eq!(pool.refs(key), refs);
            assert_eq!(pool.get(key), Some(&5));
        }
        assert_eq!(pool.release(key), Some(5));
        assert_eq!(pool.get(key), None);
        assert_eq!(pool.get(Key::NONE), None);
    }

    #[test]
    #[should_panic(expected = "self.refs < LIMIT")]
    fn sharing_at_the_limit_is_rejected() {
        let mut pool = Pool::new();
        let key = pool.put(pool.vacant().unwrap(), 5);
        for _ in 1..TASKS {
            pool.share(key);
        }
        pool.share(key);
    }

    #[test]
    #[should_panic(expected = "self.live_key(generation)")]
    fn stale_release_cannot_take_the_replacement() {
        let mut pool = Pool::new();
        let first = pool.put(pool.vacant().unwrap(), 10);
        assert_eq!(pool.release(first), Some(10));
        let second = pool.put(pool.vacant().unwrap(), 11);
        assert_eq!(first.slot, second.slot);
        pool.release(first);
    }
}
