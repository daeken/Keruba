//! Publish the new image of a process that still shares its old VM after
//! sibling retirement. CPU 0 owns the pools and the task array throughout.
//! Refusal leaves the caller in possession of the prepared image.

macro_rules! shared_exec_source {
    ($commit:ident, $facts:ident) => {
        $commit! {
            pub(crate) fn commit_shared_exec(
                spaces: &mut Pool<Vm>, tasks: &mut [Task; TASKS], i: usize,
                fresh: Key<Vm>, image: &mut Option<(Vm, ThreadContext)>,
            ) -> (ok: bool)
            [
                requires old(spaces).valid(),
                ensures
                    ok == (old(image).is_some() && old(spaces).may_split(old(tasks)@, i, fresh)),
                    ok ==> {
                        &&& final(image).is_none()
                        &&& old(spaces).split_into(old(tasks)@, i, fresh, old(image).unwrap(),
                            *final(spaces), final(tasks)@)
                        &&& old(spaces).owners_after_exec(old(tasks)@, i, fresh,
                            *final(spaces), final(tasks)@)
                    },
                    !ok ==> {
                        &&& *final(spaces) == *old(spaces)
                        &&& *final(tasks) == *old(tasks)
                        &&& *final(image) == *old(image)
                    },
            ]
            {
                if i >= TASKS || fresh.slot >= TASKS || tasks[i].context.is_none() || image.is_none() {
                    return false;
                }
                let refs = match checked_refs(spaces, tasks, i) {
                    Some(n) => n,
                    None => return false,
                };
                let target = &spaces.entries[fresh.slot];
                // A vacant count alone is insufficient. No task can still
                // hold a key for this slot, even from a prior generation.
                if refs <= 1 || target.next_generation() != Some(fresh.generation)
                    || !target.accounts_for(fresh.slot, tasks)
                {
                    return false;
                }
                let slot = tasks[i].mm.slot;
                let generation = tasks[i].mm.generation;
                let (vm, context) = image.take().unwrap();
                spaces.entries[fresh.slot].put(fresh.generation, vm);
                let task = &mut tasks[i];
                task.mm = fresh;
                task.context = Some(context);
                let released = spaces.entries[slot].release(generation);
                assert!(released.is_none());
                $facts! {
                    old(spaces).show_exec_owners(old(tasks)@, i, fresh, old(image).unwrap(),
                        *spaces, tasks@);
                }
                true
            }
        }
    };
}
