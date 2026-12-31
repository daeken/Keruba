//! Wake a prefix of one queue, then append the next waiters to another.
//! CPU 0 owns both the enrollment counter and the entire table throughout.
//! The executable steps are shared with the futex proof.

macro_rules! transfer_source {
    ($step:ident, $scan:ident, $facts:ident) => {
        $scan! {
            fn count_waiters(tasks: &[Task; TASKS], source: Identity) -> (out: usize)
            [
                ensures out == candidates(tasks@, source, u32::MAX).len(), out <= TASKS,
            ]
            {
                let mut slot = 0usize;
                let mut count = 0usize;
                $facts! { empty_prefix(tasks@, source); }
            }
            while [slot < TASKS]
            [
                invariant slot <= TASKS, count <= slot,
                    count == prefix(tasks@, source, slot as int).len(),
                decreases TASKS - slot,
            ] {
                let found = candidate(&tasks[slot].pending.futex, source, u32::MAX).is_some();
                $facts! { count_next(tasks@, source, slot, found); }
                if found {
                    count += 1;
                }
                slot += 1;
            }
            { count }
        }

        $scan! {
            fn append_waiters(tasks: &mut [Task; TASKS], last: &mut u64, source: Identity,
                              destination: Identity, end: u64) -> (out: ())
            [
                requires
                    *old(last) <= end,
                    end > *old(last) ==> source != destination,
                    end as int - *old(last) as int <= candidates(old(tasks)@, source, u32::MAX).len(),
                ensures
                    *final(last) == end,
                    relocated(old(tasks)@, final(tasks)@, source, destination, *old(last), end),
            ]
            {
                $facts! { empty_moves(tasks@, source, destination, *last); }
            }
            while [*last < end]
            [
                invariant
                    *old(last) <= *last <= end,
                    end > *old(last) ==> source != destination,
                    end as int - *last as int <= candidates(tasks@, source, u32::MAX).len(),
                    relocated(old(tasks)@, tasks@, source, destination, *old(last), *last),
                decreases end - *last,
            ] {
                $facts!(snapshot before, tasks);
                let selected = select(tasks, source, u32::MAX);
                $facts! { has_winner(tasks@, source, selected); }
                let (index, _) = selected.unwrap();
                let mut wait = tasks[index].pending.futex.unwrap();
                *last += 1;
                wait.identity = destination;
                wait.sequence = *last;
                tasks[index].pending.futex = Some(wait);
                $facts! {
                    extend_moves(old(tasks)@, before@, tasks@, source, destination,
                                 *old(last), *last, index, selected);
                }
            }
            {}
        }

        $step! {
            pub(super) fn transfer(tasks: &mut [Task; TASKS], last: &mut u64, source: Identity,
                                    destination: Identity, wake: usize, move_limit: usize, now: Clock)
                -> (out: Result<usize, i32>)
            [
                ensures
                    transferred(sampled(old(tasks)@, now), final(tasks)@, source, destination,
                                *old(last), *final(last), wake, move_limit, out),
            ]
            {
                expire_all(tasks, now);
                $facts!(snapshot fresh, tasks);
                let waiting = count_waiters(tasks, source);
                let remaining = if wake < waiting { waiting - wake } else { 0 };
                let moved = if remaining < move_limit { remaining } else { move_limit };
                // A same-key move counts each waiter once without reordering
                // the queue. Reserve the entire sequence range before waking.
                let append = if source == destination { 0 } else { moved };
                let Some(end) = last.checked_add(append as u64) else {
                    return Err(AGAIN);
                };
                let woken = wake_many(tasks, source, u32::MAX, wake);
                $facts! {
                    batch_count(fresh@, tasks@, source, u32::MAX, wake, woken);
                    after_wake(fresh@, tasks@, source, woken);
                }
                $facts!(snapshot intermediate, tasks);
                append_waiters(tasks, last, source, destination, end);
                $facts! {
                    finish_transfer(fresh@, intermediate@, tasks@, source, destination,
                                    *old(last), *last, wake, move_limit, woken, moved);
                }
                Ok(woken + moved)
            }
        }
    };
}
