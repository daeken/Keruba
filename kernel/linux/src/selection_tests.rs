//! Exercise the policy on the kernel's actual Task, Context and Call.
use super::*;
use crate::{Call, Registers, memory};

fn with_tasks(test: impl FnOnce(&mut [Task; TASKS])) {
    let mut m = memory::test_bank();
    // Keep the full signal queues and saved contexts out of the small
    // default host test-thread stack, including during teardown.
    let mut tasks: Vec<Task> = (0..TASKS).map(|_| Task::empty()).collect();
    // All contexts can belong to one threaded process. Give each its own
    // principal without requiring a page table per task.
    let space = m.space().unwrap();
    for t in &mut tasks {
        t.state = State::Live;
        t.context = Some(m.thread(&space, Registers::default()).unwrap());
        t.affinity = 1;
    }
    test(tasks.as_mut_slice().try_into().unwrap());
    m.destroy(space);
    m.assert_drained();
}

const RETRY: Call = Call {
    num: 63,
    args: [0; 6],
};

#[test]
fn readiness_masks_and_every_cursor_select_the_first_in_rotation() {
    with_tasks(|tasks| {
        // Repeat each shorter pattern across the oracle word so rotation
        // wraps at the end of the actual task table.
        let check = |pattern: u64| {
            let ready = match TASKS {
                16 => pattern * 0x0001_0001_0001_0001,
                32 => pattern | pattern << 32,
                64 => pattern,
                _ => unreachable!(),
            };
            let blocked = core::array::from_fn(|i| ready & (1 << i) == 0);
            for start in 0..TASKS {
                let expected = if ready == 0 {
                    (start, None)
                } else {
                    let distance = ready.rotate_right(start as u32).trailing_zeros() as usize;
                    let i = (start + distance) % TASKS;
                    ((i + 1) % TASKS, Some(i))
                };
                assert_eq!(select(tasks, &blocked, start, 1), expected);
            }
        };
        for bits in 0..=u64::from(u16::MAX) {
            for base in (0..TASKS).step_by(16) {
                check(bits << base);
            }
            if TASKS >= 32 {
                check(bits | bits << 16);
                check(bits | (bits.reverse_bits() >> (64 - TASKS)));
            }
        }
    });
}

#[test]
fn one_continuously_eligible_slot_can_win_on_the_last_decision() {
    with_tasks(|tasks| {
        for target in 0..TASKS {
            let mut cursor = (target + 1) % TASKS;
            for turn in 1..=TASKS {
                // All other slots can change. Keep exactly one competitor
                // ahead of the target until the cursor reaches the target.
                let competitor = (target + turn) % TASKS;
                let mut blocked = [true; TASKS];
                blocked[competitor] = false;
                blocked[target] = false;
                let free = 1 | (1 << (turn % MAX_CPUS));
                tasks[target].affinity = 1 << (turn % MAX_CPUS);
                let (next, winner) = select(tasks, &blocked, cursor, free);
                assert_eq!(winner, Some(competitor));
                assert_eq!(winner == Some(target), turn == TASKS);
                cursor = next;
            }
            assert_eq!(cursor, (target + 1) % TASKS);
            tasks[target].affinity = 1;
        }
    });
}

#[test]
fn a_retry_may_use_the_dispatcher_but_user_entry_must_respect_affinity() {
    with_tasks(|tasks| {
        let mut blocked = [false; TASKS];
        tasks[0].state = State::Free;
        tasks[1].state = State::Stopped;
        tasks[2].state = State::Zombie(2);
        tasks[3].state = State::Vfork;
        let elsewhere = tasks[4].context.take();
        blocked[5] = true;
        tasks[6].affinity = 8;
        tasks[7].affinity = 8;
        tasks[7].pending.park(RETRY);
        assert_eq!(select(tasks, &blocked, 0, 1), (8, Some(7)));
        assert_eq!(choose_cpu(tasks, 7, 1), None);
        blocked[7] = true;
        assert_eq!(select(tasks, &blocked, 0, 1), (9, Some(8)));
        assert_eq!(select(tasks, &blocked, 0, 9), (7, Some(6)));
        tasks[4].context = elsewhere;
    });
}

#[test]
fn every_mask_pair_selects_an_allowed_cpu_with_and_without_a_local_peer() {
    with_tasks(|tasks| {
        for t in tasks.iter_mut() {
            t.state = State::Stopped;
        }
        tasks[7].state = State::Live;
        tasks[TASKS - 1].state = State::Live;
        for peer in [false, true] {
            tasks[TASKS - 1].pending.take();
            if !peer {
                tasks[TASKS - 1].pending.park(RETRY);
            }
            for mask in 0..1 << MAX_CPUS {
                tasks[7].affinity = mask;
                for free in 0..1 << MAX_CPUS {
                    let first = usize::from(peer);
                    let expected = (first..MAX_CPUS)
                        .chain(0..first)
                        .find(|&cpu| free & mask & (1 << cpu) != 0);
                    assert_eq!(choose_cpu(tasks, 7, free), expected);
                }
            }
        }
    });
}

#[test]
fn a_changed_winner_never_inherits_an_earlier_placement() {
    with_tasks(|tasks| {
        let mut blocked = [false; TASKS];
        let i = TASKS - 1;
        tasks[i].affinity = 4;
        tasks[i].last_cpu = 1;
        let (next, picked) = pick(tasks, &blocked, i, 5);
        assert_eq!(next, 0);
        let saved = picked.unwrap();
        assert_eq!(saved.owner.task, i);
        assert_eq!(saved.owner.cpu, 1);
        assert_eq!(place(tasks, saved, 1), None);
        assert_eq!(place(tasks, saved, 5), saved.admit(Some(saved), 2));
        tasks[i].affinity = 8;
        assert_eq!(place(tasks, saved, 5), None);
        assert_eq!(place(tasks, saved, 13), saved.admit(Some(saved), 3));
        tasks[i].pending.park(RETRY);
        assert_eq!(pick(tasks, &blocked, i, 1).1, picked);
        assert_eq!(place(tasks, saved, 13), None);
        tasks[i].pending.take();
        tasks[i].state = State::Stopped;
        assert_eq!(place(tasks, saved, 13), None);
        tasks[i].state = State::Live;
        tasks[i].tid += 1;
        assert_eq!(place(tasks, saved, 13), None);
        tasks[i].tid -= 1;
        blocked[i] = true;
        assert_ne!(pick(tasks, &blocked, i, 13).1, picked);
        tasks.swap(i, 0);
        assert_eq!(place(tasks, saved, 13), None);
        tasks.swap(i, 0);
        assert_eq!(place(tasks, saved, 13), saved.admit(Some(saved), 3));
    });
}

// Supply two live siblings on one root, with independent saved registers.
fn with_siblings(test: impl FnOnce(&mut [Task; TASKS])) {
    use crate::{GroupId, resources::Pool, vm::Vm};
    let mut bank = memory::test_bank();
    let mut spaces = Pool::new();
    let mut tasks: Vec<_> = (0..TASKS).map(|_| Task::empty()).collect();
    let space = bank.space().unwrap();
    let peer = bank.thread(&space, Registers::default()).unwrap();
    let (lead, root) = bank.bind(space, Registers::default()).split();
    let mm = spaces.put(spaces.vacant().unwrap(), Vm::new(root, 0));
    spaces.share(mm);
    for (i, ctx) in [(0, lead), (TASKS - 1, peer)] {
        tasks[i].state = State::Live;
        tasks[i].tid = i as i32 + 1;
        tasks[i].group = GroupId { slot: 0, pid: 1 };
        tasks[i].context = Some(ctx);
        tasks[i].mm = mm;
        tasks[i].affinity = 15;
    }
    test(tasks.as_mut_slice().try_into().unwrap());
    assert!(spaces.release(mm).is_none());
    bank.destroy(spaces.release(mm).unwrap().space.unwrap());
    bank.assert_drained();
}

#[test]
fn pair_selection_tries_both_cpu_assignments_for_exactly_the_two_winners() {
    with_siblings(|tasks| {
        let blocked = [false; TASKS];
        let j = TASKS - 1;
        // Saved CPUs can be outside the new masks after a change of affinity.
        for cpu in 0..4 {
            tasks[0].last_cpu = cpu;
            let lead = tasks[0].choice(0).unwrap();
            for free in 0..16 {
                for a in 0..16 {
                    tasks[0].affinity = a;
                    for b in 0..16 {
                        tasks[j].affinity = b;
                        let (next, choice) = pick_peer(tasks, &blocked, 1, free, lead, 0);
                        // Check all six legal placements in preference order,
                        // independently of the production mask partition.
                        let expected = [(1, 0), (2, 0), (3, 0), (0, 1), (0, 2), (0, 3)]
                            .into_iter()
                            .find(|&(i, k)| a & free & (1 << i) != 0 && b & free & (1 << k) != 0);
                        assert_eq!(next, usize::from(expected.is_none()));
                        assert_eq!(
                            choice.map(|(first, peer)| {
                                assert_eq!((first.owner.task, peer.owner.task), (0, j));
                                (first.owner.cpu, peer.owner.cpu)
                            }),
                            expected
                        );
                    }
                }
            }
        }
    });
}

#[test]
fn sibling_pair_can_run_on_every_worker_in_either_order() {
    with_siblings(|tasks| {
        let blocked = [false; TASKS];
        let j = TASKS - 1;
        for worker in 1..MAX_CPUS {
            let free = 1 | (1 << worker);
            for (a, b) in [(worker, 0), (0, worker)] {
                tasks[0].affinity = 1 << a;
                tasks[j].affinity = 1 << b;
                tasks[0].last_cpu = MAX_CPUS - 1;
                let lead = tasks[0].choice(0).unwrap();
                let (_, pair) = pick_peer(tasks, &blocked, 1, free, lead, 0);
                let (first, second) = pair.unwrap();
                assert_eq!((first.owner.cpu, second.owner.cpu), (a, b));
                for busy in [a, b] {
                    let remaining = free & !(1 << busy);
                    assert!(
                        pick_peer(tasks, &blocked, 1, remaining, lead, 0)
                            .1
                            .is_none()
                    );
                }
            }
        }
    });
}

#[test]
fn an_urgent_service_turn_or_changed_identity_prevents_paired_entry() {
    use keruba_linux::signal::{Dispositions, SIG_BLOCK, SIG_UNBLOCK, SignalInfo};
    with_siblings(|tasks| {
        let j = TASKS - 1;
        let mut blocked = [false; TASKS];
        let lead = tasks[0].choice(0).unwrap();
        let signal = 1u64 << 9;
        let none = (1, None);
        assert_eq!(pick_peer(tasks, &blocked, 1, 15, lead, signal), none);
        tasks[j].signals.set_mask(SIG_BLOCK, signal).unwrap();
        tasks[j]
            .signals
            .queue(&Dispositions::new(), SignalInfo::new(10, 0))
            .unwrap();
        assert!(pick_peer(tasks, &blocked, 1, 15, lead, signal).1.is_some());
        tasks[j].signals.set_mask(SIG_UNBLOCK, signal).unwrap();
        assert_eq!(pick_peer(tasks, &blocked, 1, 15, lead, 0), none);
        tasks[j]
            .signals
            .take_matching(&mut Dispositions::new().shared, signal)
            .unwrap();

        let old = tasks[j].choice(j).unwrap();
        assert!(pending_return(tasks, old));
        tasks[j].tid += 1;
        assert!(!pending_return(tasks, old));
        tasks[j].tid -= 1;
        tasks[j].group.pid += 1;
        assert_eq!(pick_peer(tasks, &blocked, 1, 15, lead, 0), none);
        tasks[j].group.pid -= 1;
        tasks[j].pending.park(RETRY);
        assert_eq!(pick_peer(tasks, &blocked, 1, 15, lead, 0), none);
        tasks[j].pending.take();
        blocked[j] = true;
        assert_eq!(pick_peer(tasks, &blocked, 1, 15, lead, 0), none);
        blocked[j] = false;
        tasks[0].last_cpu = 3;
        assert_eq!(pick_peer(tasks, &blocked, 1, 15, lead, 0), none);
        let relocated = tasks[0].choice(0).unwrap();
        tasks[0].affinity = 7;
        assert!(pick_peer(tasks, &blocked, 1, 15, relocated, 0).1.is_some());
        tasks[0].affinity = 0;
        assert_eq!(pick_peer(tasks, &blocked, 1, 15, relocated, 0), none);
    });
}
