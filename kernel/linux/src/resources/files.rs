//! Detach one local caller from a shared descriptor table. CPU 0 has
//! already prepared the copy and acquired its open-file references.
//! On refusal the caller retains the entire unpublished copy.

macro_rules! private_files_source {
    ($commit:ident, $facts:ident) => {
        $commit! {
            pub(crate) fn commit_private_files(
                tables: &mut Pool<Fds>, tasks: &mut [Task; TASKS], i: usize,
                fresh: Key<Fds>, copy: &mut Option<Fds>,
            ) -> (ok: bool)
            [
                requires old(tables).valid(),
                ensures
                    ok == (old(copy).is_some() && old(copy).unwrap().record_owner.is_none()
                        && old(tables).may_split(old(tasks)@, i, fresh)),
                    ok ==> {
                        &&& final(copy).is_none()
                        &&& old(tables).files_split_into(old(tasks)@, i, fresh, old(copy).unwrap(),
                            *final(tables), final(tasks)@)
                        &&& old(tables).owners_after_split(old(tasks)@, i, fresh,
                            *final(tables), final(tasks)@)
                    },
                    !ok ==> {
                        &&& *final(tables) == *old(tables)
                        &&& *final(tasks) == *old(tasks)
                        &&& *final(copy) == *old(copy)
                    },
            ]
            {
                if i >= TASKS || tasks[i].context.is_none() || copy.is_none() {
                    return false;
                }
                if !can_split(tables, tasks, i, &fresh) {
                    return false;
                }
                if !copy.as_mut().unwrap().try_bind_record_owner((fresh.slot, fresh.generation)) {
                    return false;
                }
                let slot = tasks[i].fd_table.slot;
                let generation = tasks[i].fd_table.generation;
                let fds = copy.take().unwrap();
                tables.entries[fresh.slot].put(fresh.generation, fds);
                tasks[i].fd_table = fresh;
                let released = tables.entries[slot].release(generation);
                assert!(released.is_none());
                $facts! {
                    old(tables).show_split_owners(old(tasks)@, i, fresh, *tables, tasks@);
                }
                true
            }
        }
    };
}
