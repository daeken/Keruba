//! Check the selected key against the whole task table before using a
//! reference count. A worker keeps its keys while its context is away.
//! A retired leader can still have a process slot after giving up both keys.

macro_rules! owners_source {
    ($project:ident, $query:ident, $facts:ident) => {
        $project!(Vm, self, (self.mm.slot, self.mm.generation));
        $project!(Fds, self, (self.fd_table.slot, self.fd_table.generation));

        $query! {
            fn checked_refs<T, O: Owner<T>>(
                pool: &Pool<T>, tasks: &[O; TASKS], i: usize,
            ) -> (out: Option<usize>)
            [
                ensures
                    out.is_some() == pool.consistent(owner_keys::<T, O>(tasks@), i as int),
                    out.is_some() ==> {
                        let keys = owner_keys::<T, O>(tasks@);
                        let slot = keys[i as int].0;
                        &&& 0 < out.unwrap() <= TASKS
                        &&& out.unwrap() == owner_count(keys, slot, TASKS as int)
                        &&& out.unwrap() == pool.entries@[slot as int].refs
                        &&& (out.unwrap() > 1) == (exists |j: int| 0 <= j < TASKS
                            && j != i && keys[j] == keys[i as int])
                    },
            ]
            {
                if i >= TASKS {
                    return None;
                }
                let (slot, generation) = tasks[i].owner_key();
                if slot >= TASKS {
                    return None;
                }
                let entry = &pool.entries[slot];
                if !entry.live_key(generation) || !entry.accounts_for(slot, tasks) {
                    return None;
                }
                $facts! {
                    entry.shared_iff_another(owner_keys::<T, O>(tasks@), slot, i as int);
                }
                Some(entry.refs)
            }
        }

        // A vacant count alone is insufficient. No task can still hold
        // a key for this slot, even from a prior generation.
        $query! {
            fn can_split<T, O: Owner<T>>(
                pool: &Pool<T>, tasks: &[O; TASKS], i: usize, fresh: &Key<T>,
            ) -> (ok: bool)
            [
                ensures ok == pool.can_move(owner_keys::<T, O>(tasks@), i, *fresh),
            ]
            {
                if fresh.slot >= TASKS {
                    return false;
                }
                let refs = match checked_refs(pool, tasks, i) {
                    Some(n) => n,
                    None => return false,
                };
                let target = &pool.entries[fresh.slot];
                refs > 1 && target.next_generation() == Some(fresh.generation)
                    && target.accounts_for(fresh.slot, tasks)
            }
        }
    };
}
