//! The same proposal, credit transfer and debit run in the dispatcher
//! and in the two task-table profiles of the linked proof.

macro_rules! weight_schema {
    ($data:ident) => {
        $data! {
            #[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
            pub(crate) struct Priority {
                nice: i8,
                // Raw I/O class and level are independent of CPU weight.
                io: u16,
                credit: i32,
            }

            // A declined second turn must not change even a saturated
            // balance. Keep the new credits private until admission.
            pub(crate) struct WeightedTurn {
                pub(crate) blocked: [bool; TASKS],
                credit: [i32; TASKS],
                cost: i32,
            }
        }
    };
}

macro_rules! weight_source {
    ($step:ident, $scan:ident, $facts:ident) => {
        // Widen both inputs before adding or subtracting, then clip once.
        $step! {
            fn saturate(value: i64) -> (out: i32)
            [
                ensures out == clipped(value as int),
            ]
            {
                if value < i32::MIN as i64 {
                    i32::MIN
                } else if value > i32::MAX as i64 {
                    i32::MAX
                } else {
                    value as i32
                }
            }
        }

        $step! {
            fn weight(priority: Priority) -> (value: i32)
            [
                ensures value == share(priority),
            ]
            {
                20 - priority.nice as i32
            }
        }

        $step! {
            pub(crate) fn weighted_turn(
                tasks: &[Task; TASKS], blocked: &[bool; TASKS], free: usize,
            ) -> (turn: WeightedTurn)
            [
                ensures proposed(tasks@, eligible(tasks@, blocked@, free), turn),
            ]
            {
                let mut ready = [false; TASKS];
                let mut i = 0usize;
                $scan! {
                    while (i < TASKS)
                    [
                        invariant
                            i <= TASKS,
                            forall |k: int| 0 <= k < i ==> (#[trigger] ready@[k])
                                == runnable(tasks@[k], blocked@[k], free),
                        decreases TASKS - i,
                    ]
                    {
                        let t = &tasks[i];
                        ready[i] = matches!(t.state, State::Live) && t.context.is_some()
                            && !blocked[i] && (t.pending.is_some() || t.affinity & free != 0);
                        i += 1;
                    }
                }
                $facts! { assert(ready@ =~= eligible(tasks@, blocked@, free)); }
                credits(tasks, &ready)
            }
        }

        $step! {
            fn credits(tasks: &[Task; TASKS], ready: &[bool; TASKS]) -> (turn: WeightedTurn)
            [
                ensures proposed(tasks@, ready@, turn),
            ]
            {
                let mut credit = [0i32; TASKS];
                let mut cost = 0i32;
                let mut high = i32::MIN;
                let mut i = 0usize;
                $scan! {
                    while (i < TASKS)
                    [
                        invariant
                            i <= TASKS,
                            -107 * i <= cost <= 148 * i,
                            cost == sum_weights(tasks@, ready@, i as int),
                            forall |k: int| 0 <= k < i ==> (#[trigger] credit@[k])
                                == earned(tasks@[k].priority, ready@[k]),
                            maximum(credit@, ready@, i as int, high),
                        decreases TASKS - i,
                    ]
                    {
                        let p = tasks[i].priority;
                        let next = if ready[i] {
                            let w = weight(p);
                            cost += w;
                            saturate(p.credit as i64 + w as i64)
                        } else {
                            p.credit
                        };
                        credit[i] = next;
                        if ready[i] && next > high {
                            high = next;
                        }
                        $facts! {
                            assert(credit@[i as int] == earned(p, ready@[i as int]));
                            assert(maximum(credit@, ready@, i + 1, high));
                        }
                        i += 1;
                    }
                }
                let mut blocked = [false; TASKS];
                let mut j = 0usize;
                $scan! {
                    while (j < TASKS)
                    [
                        invariant
                            j <= TASKS,
                            forall |k: int| 0 <= k < j ==> (#[trigger] blocked@[k])
                                == (!ready@[k] || credit@[k] != high),
                        decreases TASKS - j,
                    ]
                    {
                        blocked[j] = !ready[j] || credit[j] != high;
                        j += 1;
                    }
                }
                $facts! { classify(credit@, ready@, blocked@, high); }
                WeightedTurn { blocked, credit, cost }
            }
        }

        $step! {
            fn apply(turn: WeightedTurn, tasks: &mut [Task; TASKS]) -> (out: ([bool; TASKS], i32))
            [
                ensures
                    out.0 == turn.blocked, out.1 == turn.cost,
                    installed(old(tasks)@, final(tasks)@, turn.credit@, TASKS as int),
            ]
            {
                let mut i = 0usize;
                $scan! {
                    while (i < TASKS)
                    [
                        invariant
                            i <= TASKS,
                            installed(old(tasks)@, tasks@, turn.credit@, i as int),
                        decreases TASKS - i,
                    ]
                    {
                        tasks[i].priority.credit = turn.credit[i];
                        i += 1;
                    }
                }
                (turn.blocked, turn.cost)
            }
        }

        $step! {
            pub(crate) fn charge(task: &mut Task, cost: i32) -> (out: ())
            [
                ensures *final(task) == balance(*old(task),
                    clipped(old(task).priority.credit as int - cost as int)),
            ]
            {
                task.priority.credit = saturate(task.priority.credit as i64 - cost as i64);
            }
        }
    };
}

// The dispatcher owns this proposal and supplies the slot returned by
// the peer scan. A masked or out-of-range slot cannot consume the turn.
#[allow(unused_macros)]
macro_rules! peer_debit_source {
    ($step:ident) => {
        $step! {
            pub(crate) fn commit_winner(
                turn: WeightedTurn, tasks: &mut [Task; TASKS], winner: usize,
            ) -> (ok: bool)
            [
                ensures
                    ok == (winner < TASKS && !turn.blocked@[winner as int]),
                    !ok ==> *final(tasks) == *old(tasks),
                    ok ==> settled(old(tasks)@, final(tasks)@, turn.credit@, turn.cost, winner),
            ]
            {
                if winner >= TASKS || turn.blocked[winner] {
                    return false;
                }
                let (_, cost) = apply(turn, tasks);
                charge(&mut tasks[winner], cost);
                true
            }
        }
    };
}
