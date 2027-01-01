//! Drive the scheduler with the in-memory syscall test kernel.
use super::*;

fn send(k: &mut Kernel<'_>, slot: usize, cpu: usize) -> bool {
    let mask = k.tasks[slot].affinity;
    assert_ne!(mask & (1 << cpu), 0);
    k.tasks[slot].affinity = 1 << cpu;
    let mut blocked = [false; TASKS];
    let (_, winner) = selection::pick(&k.tasks, &blocked, slot, k.memory.free_cpus());
    let placed = k
        .prepare_turn(winner.unwrap(), 0, memory::nanos(), &mut blocked)
        .unwrap();
    assert_eq!((placed.owner.task, placed.owner.cpu), (slot, cpu));
    let stops = k.tick.stops;
    let serial = k.dispatch_worker(placed);
    k.tasks[slot].affinity = mask;
    assert_eq!(
        k.tick.stops - stops,
        usize::from(cfg!(keruba_x86) && serial)
    );
    serial
}

#[test]
fn worker_checks_every_vm_key_before_taking_the_context_or_root() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let mut arena = [0; 4096];
    let mut k = crate::test_support::kernel(&mut arena);
    k.cpus = 2;
    k.memory.start_workers(2);
    k.tasks[0].affinity = 2;
    let mm = k.task().mm;
    let mut blocked = [false; TASKS];
    let (_, winner) = selection::pick(&k.tasks, &blocked, 0, k.memory.free_cpus());
    let placed = k
        .prepare_turn(winner.unwrap(), 0, memory::nanos(), &mut blocked)
        .unwrap();
    assert_eq!(placed.owner.cpu, 1);

    // Model a publication that missed its increment after selection.
    k.tasks[TASKS - 1].mm = mm;
    assert!(catch_unwind(AssertUnwindSafe(|| k.dispatch_worker(placed))).is_err());
    assert_eq!(k.tasks[0].choice(0), winner);
    assert!(!k.tasks[0].has_run);
    assert_eq!(k.stats.migrations, 0);
    assert!(k.tasks[0].context.is_some() && k.spaces[mm].space.is_some());
    assert_eq!(k.memory.free_cpus(), 3);
    assert!(k.stats.cores[1].dispatched.is_none());

    k.tasks[TASKS - 1].mm = crate::resources::Key::NONE;
    assert!(!k.dispatch_worker(placed));
    assert_eq!(k.spaces.users(&k.tasks, 0), 1);
    assert_eq!(k.collect(1).unwrap().0, 0);
    k.drain_workers();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn siblings_borrow_one_root_and_return_to_their_own_tls() {
    use crate::test_support::{USER, kernel};
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.cpus = 4;
    k.memory.start_workers(4);
    k.tasks[0].affinity = 0b1111;
    k.task_mut().ctx_mut().regs.tls = 37;
    let mm = k.task().mm;
    assert_eq!(
        k.process_call(220, [0x9_0f00, USER + 4096, 0, USER + 128, 0, 0]),
        Ok(2)
    );
    assert_eq!(k.spaces.refs(mm), 2);
    for (slot, cpu) in [(1, 1), (0, 3), (1, 2), (0, 1)] {
        assert!(send(&mut k, slot, cpu));
        assert!(k.tasks[slot].context.is_none());
        assert!(k.spaces[mm].space.is_none());
        let sibling = 1 - slot;
        let before = k.tasks[sibling].choice(sibling).unwrap();
        let migrations = k.stats.migrations;
        let current = k.current;
        let free = k.memory.free_cpus();
        let mut blocked = [false; TASKS];
        let (_, selected) = selection::pick(&k.tasks, &blocked, sibling, free);
        assert_eq!(selected, Some(before));
        assert!(
            k.prepare_turn(before, 0, memory::nanos(), &mut blocked)
                .is_none()
        );
        assert_eq!(k.memory.free_cpus(), free);
        assert_eq!(k.tasks[sibling].choice(sibling), Some(before));
        assert_eq!(k.current, current);
        assert_eq!(k.stats.migrations, migrations);
        assert!(k.spaces[mm].space.is_none());
        assert_eq!(k.spaces.refs(mm), 2);
        k.assert_task_ownership();
        assert_eq!(k.collect(cpu).unwrap().0, slot);
        assert!(k.collect(cpu).is_none());
        assert_eq!(k.tasks[0].ctx().regs.tls, 37);
        assert_eq!(k.tasks[1].ctx().regs.tls, USER + 128);
        k.memory.activate(k.spaces[mm].space());
    }
    k.drain_workers();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn distinct_processes_serialize_until_only_one_owns_the_root() {
    use crate::test_support::{USER, kernel};
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.cpus = 4;
    k.memory.start_workers(4);
    k.tasks[0].affinity = 0b1111;
    assert_eq!(
        k.process_call(220, [0x100 | 17, USER + 4096, 0, 0, 0, 0]),
        Ok(2)
    );
    assert_ne!(k.tasks[0].group.pid, k.tasks[1].group.pid);
    assert!(k.tasks[0].mm == k.tasks[1].mm);
    for slot in 0..2 {
        let cpu = 1 + slot;
        assert!(send(&mut k, slot, cpu));
        assert_eq!(k.spaces.users(&k.tasks, 1 - slot), 2);
        assert_eq!(k.collect(cpu).unwrap().0, slot);
        k.memory.activate(k.spaces[k.tasks[slot].mm].space());
    }
    k.current = 1;
    k.exit_current(0);
    k.current = 0;
    assert!(!send(&mut k, 0, 3));
    k.drain_workers();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn shared_exec_rejects_only_the_replaced_choice_and_allows_both_workers() {
    use crate::test_support::{USER, install_next_image, kernel, syscall};

    for execer in 0..2 {
        let peer = 1 - execer;
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        k.cpus = 4;
        k.memory.start_workers(4);
        k.tasks[0].affinity = 0b1111;
        install_next_image(&mut k);
        k.copyout(USER, b"/next\0").unwrap();
        assert_eq!(
            k.process_call(220, [0x100 | 17, USER + 4096, 0, 0, 0, 0]),
            Ok(2)
        );
        let shared = k.tasks[peer].mm;
        k.tasks[peer].ctx_mut().regs.tls = 47;
        assert!(send(&mut k, execer, 1));
        assert_eq!(k.collect(1).unwrap().0, execer);
        k.memory.activate(k.spaces[shared].space());
        let stale = k.tasks[execer].choice(execer).unwrap();
        let preserved = k.tasks[peer].choice(peer).unwrap();
        assert_eq!(stale.root, preserved.root);
        assert_eq!(k.current, execer);
        assert_eq!(
            syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
            Err(RESUME)
        );

        let fresh = k.tasks[execer].choice(execer).unwrap();
        assert_ne!(fresh.root, stale.root);
        assert_ne!(fresh.owner.vm, stale.owner.vm);
        assert_eq!(fresh.owner.tid, stale.owner.tid);
        assert_eq!(k.tasks[peer].choice(peer), Some(preserved));
        assert!(k.tasks[peer].mm == shared);
        assert_eq!(k.spaces.users(&k.tasks, peer), 1);
        assert_eq!(k.spaces.users(&k.tasks, execer), 1);
        let mut blocked = [false; TASKS];
        assert!(
            k.prepare_turn(stale, 0, memory::nanos(), &mut blocked)
                .is_none()
        );
        assert_eq!(k.tasks[execer].choice(execer), Some(fresh));
        assert_eq!(k.memory.free_cpus(), 0b1111);

        // Dispatch the old choice on its unchanged root. The new image
        // may now borrow a different root before the first worker returns.
        k.tasks[peer].affinity = 1 << 2;
        let placed = k
            .prepare_turn(preserved, 0, memory::nanos(), &mut blocked)
            .unwrap();
        assert_eq!(placed.owner.cpu, 2);
        assert!(!k.dispatch_worker(placed));
        assert!(!send(&mut k, execer, 3));
        assert!(k.tasks[0].context.is_none() && k.tasks[1].context.is_none());
        k.assert_task_ownership();
        assert_eq!(k.collect(3).unwrap().0, execer);
        assert_eq!(k.tasks[execer].ctx().regs.tls, 0);
        assert!(k.tasks[peer].context.is_none());
        assert_eq!(k.collect(2).unwrap().0, peer);
        assert_eq!(k.tasks[peer].ctx().regs.tls, 47);
        k.assert_task_ownership();

        k.current = 1;
        k.memory.activate(k.spaces[k.task().mm].space());
        k.exit_current(19 << 8);
        k.current = 0;
        k.memory.activate(k.spaces[k.task().mm].space());
        assert_eq!(syscall(&mut k, (260, 61), [2, 0, 0, 0, 0, 0]), Ok(2));
        assert_eq!(syscall(&mut k, (260, 61), [2, 0, 0, 0, 0, 0]), Err(10));
        k.drain_workers();
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }
}

#[test]
fn forked_roots_with_anonymous_aliases_run_serially_until_unmap() {
    use crate::test_support::kernel;
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.cpus = 4;
    k.memory.start_workers(4);
    k.tasks[0].affinity = 0b1111;
    let addr = k.vm_call(222, [0, 4096, 3, 0x21, usize::MAX, 0]).unwrap();
    assert_eq!(k.process_call(220, [17, 0, 0, 0, 0, 0]), Ok(2));
    assert!(k.tasks[0].mm != k.tasks[1].mm);
    for slot in 0..2 {
        let cpu = slot + 1;
        assert!(send(&mut k, slot, cpu));
        assert_eq!(k.collect(cpu).unwrap().0, slot);
        k.current = slot;
        k.memory.activate(k.spaces[k.task().mm].space());
        assert_eq!(k.vm_call(215, [addr, 4096, 0, 0, 0, 0]), Ok(0));
    }
    assert!(!send(&mut k, 0, 3));
    assert!(!send(&mut k, 1, 1));
    k.drain_workers();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn unrelated_roots_return_in_reverse_order_and_at_shutdown() {
    use crate::test_support::kernel;
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.cpus = 4;
    k.memory.start_workers(4);
    k.tasks[0].affinity = 0b1111;
    assert_eq!(k.process_call(220, [17, 0, 0, 0, 0, 0]), Ok(2));
    for slot in 0..2 {
        k.tasks[slot].ctx_mut().regs.tls = 42 + slot;
        assert!(!send(&mut k, slot, slot + 1));
    }
    assert!(k.collect(3).is_none());
    assert_eq!(k.collect(2).unwrap().0, 1);
    assert!(k.tasks[0].context.is_none());
    assert_eq!(k.tasks[1].ctx().regs.tls, 43);
    assert!(!send(&mut k, 1, 3));
    k.drain_workers();
    for slot in 0..2 {
        assert_eq!(k.tasks[slot].ctx().regs.tls, 42 + slot);
        assert!(k.spaces[k.tasks[slot].mm].space.is_some());
    }
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn shutdown_rejects_an_outstanding_worker_before_releasing_any_keys() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let mut arena = [0; 4096];
    let mut k = crate::test_support::kernel(&mut arena);
    k.cpus = 2;
    k.memory.start_workers(2);
    k.tasks[0].affinity = 3;
    let mm = k.task().mm;
    let fds = k.task().fd_table;
    let before = k.task().choice(0).unwrap();
    let placed = before.admit(Some(before), 1).unwrap();
    assert!(!send(&mut k, 0, 1));
    assert!(catch_unwind(AssertUnwindSafe(|| k.drain_tasks())).is_err());
    assert!(k.memory.busy(1));
    assert_eq!(k.spaces.refs(mm), 1);
    assert_eq!(k.tables.refs(fds), 1);
    k.assert_task_ownership();
    k.drain_workers();
    assert_eq!(k.task().choice(0), Some(placed));
    assert!(k.task().mm == mm && k.task().fd_table == fds);
    assert!(k.memory.resident(placed, k.spaces[mm].space()));
    k.drain_tasks();
    assert!(k.spaces.get(mm).is_none() && k.tables.get(fds).is_none());
    let next_mm = k.spaces.vacant().unwrap().identity();
    let next_fds = k.tables.vacant().unwrap().identity();
    assert_eq!(next_mm.0, mm.identity().0);
    assert_eq!(next_fds.0, fds.identity().0);
    assert!(next_mm.1 > mm.identity().1 && next_fds.1 > fds.identity().1);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn reaping_and_reusing_the_same_task_and_vm_slots_changes_the_recipient() {
    let mut arena = [0; 4096];
    let mut k = crate::test_support::kernel(&mut arena);
    k.cpus = 2;
    k.memory.start_workers(2);
    k.tasks[0].affinity = 3;
    let mut captured = None;
    let mut previous: Option<Recipient> = None;
    for pid in 2..5 {
        assert_eq!(k.process_call(220, [17, 0, 0, 0, 0, 0]), Ok(pid));
        let mut blocked = [false; TASKS];
        let fresh = k.tasks[1].choice(1).unwrap();
        if let Some(stale) = captured {
            assert!(
                k.prepare_turn(stale, 0, memory::nanos(), &mut blocked)
                    .is_none()
            );
            assert_eq!(k.tasks[1].choice(1), Some(fresh));
            assert_eq!(k.current, 0);
            assert_eq!(k.memory.free_cpus(), 3);
            assert!(!k.tasks[1].has_run);
        }
        captured = Some(fresh);
        assert!(!send(&mut k, 1, 1));
        let actual = k.tasks[1].recipient(1).unwrap();
        if let Some(old) = previous {
            assert_eq!(
                (old.cpu, old.task, old.vm),
                (actual.cpu, actual.task, actual.vm)
            );
            assert_ne!(old.tid, actual.tid);
            assert_ne!(old.pid, actual.pid);
            assert!(old.generation < actual.generation);
            let (mut regs, mut root) = (None, None);
            assert_eq!(
                old.restore(
                    Some(actual),
                    &mut regs,
                    &mut root,
                    (old.tid, old.generation)
                ),
                Err((old.tid, old.generation))
            );
            assert!(regs.is_none() && root.is_none());
        }
        previous = Some(actual);
        assert_eq!(k.collect(1).unwrap().0, 1);
        k.current = 1;
        k.memory.activate(k.spaces[k.task().mm].space());
        k.exit_current(0);
        assert!(k.tasks[1].recipient(1).is_none());
        k.current = 0;
        k.memory.activate(k.spaces[k.task().mm].space());
        assert_eq!(k.process_call(260, [pid, 0, 0, 0, 0, 0]), Ok(pid));
        assert!(k.tasks[1].recipient(1).is_none());
    }
    k.drain_workers();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn stop_or_group_exit_before_user_entry_never_dispatches_the_selected_thread() {
    use crate::test_support::{USER, kernel};
    use keruba_linux::signal::{SIGKILL, SIGSTOP};
    for signal in [SIGSTOP, SIGKILL] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        k.cpus = 2;
        k.memory.start_workers(2);
        k.tasks[0].affinity = 3;
        assert_eq!(k.process_call(220, [17, 0, 0, 0, 0, 0]), Ok(2));
        k.current = 1;
        k.memory.activate(k.spaces[k.task().mm].space());
        assert_eq!(
            k.process_call(220, [0x9_0f00, USER + 4096, 0, USER + 128, 0, 0]),
            Ok(3)
        );
        k.tasks[2].affinity = 2;
        assert_eq!(
            crate::test_support::syscall(&mut k, (131, 234), [2, 3, signal as usize, 0, 0, 0]),
            Ok(0)
        );
        assert_eq!(k.process().killed, signal == SIGKILL);
        let mut blocked = [true; TASKS];
        blocked[2] = false;
        let (_, selected) = selection::pick(&k.tasks, &blocked, 1, k.memory.free_cpus());
        let winner = selected.unwrap();
        assert_eq!(winner.owner.task, 2);
        assert!(
            k.prepare_turn(winner, 0, memory::nanos(), &mut blocked)
                .is_none()
        );
        assert_eq!(blocked, [false; TASKS]);
        if signal == SIGSTOP {
            assert_eq!(k.tasks[1].state, State::Stopped);
            assert_eq!(k.tasks[2].state, State::Stopped);
        } else {
            assert_eq!(k.current, 1);
            assert!(matches!(k.tasks[1].state, State::Zombie(_)));
            assert_eq!(k.tasks[2].state, State::Free);
        }
        assert!(k.stats.cores[1].dispatched.is_none());
        assert_eq!(k.memory.free_cpus(), 3);
        assert_eq!(k.stats.migrations, 0);
        assert!(!k.tasks[2].has_run);
        k.assert_task_ownership();
        k.drain_workers();
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }
}

#[test]
fn interrupted_pipe_retry_waits_for_its_pinned_worker_before_entering_the_handler() {
    use crate::test_support::{USER, kernel, syscall};
    use keruba_linux::{layout::PAGE, signal};
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    k.cpus = 2;
    k.memory.start_workers(2);
    k.tasks[0].affinity = 2;
    let handler = USER + 3 * PAGE;
    let mm = k.task().mm;
    let space = k.spaces[mm].space.as_mut().unwrap();
    k.memory
        .map(space, USER + PAGE, handler, memory::Perm::Write, &[])
        .unwrap();
    k.memory
        .map(space, handler, handler + PAGE, memory::Perm::Execute, &[])
        .unwrap();
    k.task_mut().ctx_mut().regs.sp = handler;
    k.task_mut().ctx_mut().regs.pc = handler + 8;
    k.copyout(USER, &handler.to_le_bytes()).unwrap();
    k.copyout(USER + 8, &signal::SA_RESTORER.to_le_bytes())
        .unwrap();
    k.copyout(USER + 16, &(handler + 4).to_le_bytes()).unwrap();
    assert_eq!(syscall(&mut k, (134, 13), [10, USER, 0, 8, 0, 0]), Ok(0));
    assert_eq!(syscall(&mut k, (59, 293), [USER, 0, 0, 0, 0, 0]), Ok(0));
    let mut fd = [0; 4];
    k.copyin(USER, &mut fd).unwrap();
    assert_eq!(k.process_call(220, [17, 0, 0, 0, 0, 0]), Ok(2));
    let mut blocked = [false; TASKS];
    let read = Call {
        num: if cfg!(keruba_x86) { 0 } else { 63 },
        args: [u32::from_le_bytes(fd) as usize, USER + 64, 1, 0, 0, 0],
    };
    k.serve(read, true, &mut blocked);
    assert!(blocked[0] && k.tasks[0].pending.is_some());
    assert!(!send(&mut k, 1, 1));
    assert_eq!(k.memory.free_cpus(), 1);

    // CPU 0 can retry the read despite user affinity. The read still blocks.
    blocked.fill(false);
    let (_, selected) = selection::pick(&k.tasks, &blocked, 0, k.memory.free_cpus());
    let winner = selected.unwrap();
    assert_eq!(winner.owner.task, 0);
    assert!(
        k.prepare_turn(winner, 0, memory::nanos(), &mut blocked)
            .is_none()
    );
    assert!(blocked[0] && k.tasks[0].pending.is_some());
    assert!(!k.tasks[0].has_run);

    // A caught signal cancels the retry and installs the frame. The handler
    // needs user execution and cannot borrow the dispatcher's free CPU.
    k.queue_local(0, SignalInfo::new(10, 0)).unwrap();
    blocked.fill(false);
    let (_, selected) = selection::pick(&k.tasks, &blocked, 0, k.memory.free_cpus());
    assert!(
        k.prepare_turn(selected.unwrap(), 0, memory::nanos(), &mut blocked)
            .is_none()
    );
    assert!(k.tasks[0].pending.is_none());
    assert_eq!(k.tasks[0].ctx().regs.pc, handler);
    assert!(!k.tasks[0].has_run);
    assert_eq!(
        selection::pick(&k.tasks, &blocked, 0, k.memory.free_cpus()).1,
        None
    );
    assert_eq!(k.collect(1).unwrap().0, 1);
    assert!(!send(&mut k, 0, 1));
    assert_eq!(k.collect(1).unwrap().0, 0);
    assert_eq!(k.tasks[0].last_cpu, 1);
    assert_eq!(k.tasks[0].ctx().regs.pc, handler);
    k.drain_workers();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

// The hosted backend models a worker whose reply is already available
// when CPU 0 starts its user slice. Load real syscall trap frames for both.
mod paired {
    use super::*;
    use crate::test_support::{USER, install_next_image, kernel};

    fn siblings(arena: &mut [u8]) -> Kernel<'_> {
        let mut k = kernel(arena);
        k.cpus = 4;
        k.memory.start_workers(4);
        k.tasks[0].affinity = 0b1111;
        k.tasks[0].ctx_mut().regs.tls = 37;
        assert_eq!(
            k.process_call(220, [0x9_0f00, USER + 4096, 0, USER + 128, 0, 0]),
            Ok(2)
        );
        k
    }

    fn load(task: &mut Task, call: (usize, usize), arg: usize) {
        let r = &mut task.ctx_mut().regs;
        r.x.fill(0);
        if cfg!(keruba_x86) {
            r.esr = 256;
            r.x[0] = call.1;
            r.x[1] = arg;
        } else {
            r.esr = 0x15 << 26;
            r.x[8] = call.0;
            r.x[0] = arg;
        }
    }

    fn winner(k: &mut Kernel<'_>, slot: usize) -> (usize, Choice, Choice) {
        let mut blocked = [false; TASKS];
        let (cursor, choice) = selection::pick(&k.tasks, &blocked, slot, k.memory.free_cpus());
        let first = k
            .prepare_turn(choice.unwrap(), 0, memory::nanos(), &mut blocked)
            .unwrap();
        assert_eq!(first.owner.task, slot);
        (cursor, choice.unwrap(), first)
    }

    fn run(k: &mut Kernel<'_>, slot: usize) {
        let (mut cursor, first, _) = winner(k, slot);
        let before = k.tick.stops;
        assert!(k.try_pair(first, &mut cursor, &mut [false; TASKS], 0));
        assert_eq!(cursor, if slot == 0 { 2 } else { 1 });
        assert_eq!(k.tick.stops, before + 1);
        assert_eq!(k.memory.free_cpus(), 15);
        k.assert_task_ownership();
    }

    fn finish(k: &mut Kernel<'_>) {
        k.drain_workers();
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }

    #[test]
    fn two_traps_keep_distinct_registers_tls_and_affinity_in_both_orders() {
        let mut arena = [0; 4096];
        let mut k = siblings(&mut arena);
        for local in [0, 1] {
            k.tasks[local].affinity = 1;
            k.tasks[1 - local].affinity = 8;
            for first in [0, 1] {
                for task in &mut k.tasks[..2] {
                    load(task, (178, 186), 99);
                }
                run(&mut k, first);
                assert_eq!(k.tasks[local].last_cpu, 0);
                assert_eq!(k.tasks[1 - local].last_cpu, 3);
                assert_eq!(k.tasks[0].ctx().regs.x[0], 1);
                assert_eq!(k.tasks[1].ctx().regs.x[0], 2);
                assert_eq!(k.tasks[0].ctx().regs.tls, 37);
                assert_eq!(k.tasks[1].ctx().regs.tls, USER + 128);
            }
        }
        assert_eq!(k.stats.cores[0].runs, 4);
        assert_eq!(k.stats.cores[3].runs, 4);
        finish(&mut k);
    }

    #[test]
    fn itimer_expires_on_combined_user_time_before_either_syscall() {
        let mut arena = [0; 4096];
        for local in [0, 1] {
            for first in [0, 1] {
                let mut k = siblings(&mut arena);
                k.tasks[local].affinity = 1;
                k.tasks[1 - local].affinity = 8;
                // Start ITIMER_VIRTUAL with one microsecond plus Linux's
                // initial tick. Leave 200 ns. Each user slice alone falls
                // short, together the 100 ns and 150 ns reach the budget.
                let mut timer = [0; 32];
                timer[24] = 1;
                k.copyout(USER, &timer).unwrap();
                assert_eq!(k.system_call(103, [1, USER, 0, 0, 0, 0]), Ok(0));
                k.tasks[0].usage.charge_user(0, 4_000_800);
                let mask = 1 << (26 - 1);
                for (i, task) in k.tasks[..2].iter_mut().enumerate() {
                    task.signals
                        .set_mask(keruba_linux::signal::SIG_BLOCK, mask)
                        .unwrap();
                    load(task, (102, 36), 1);
                    let out = if cfg!(keruba_x86) { 2 } else { 1 };
                    task.ctx_mut().regs.x[out] = USER + i * 32;
                }
                k.copyout(USER, &[0xaa; 64]).unwrap();
                memory::with_timed_pair(|| run(&mut k, first));
                for task in &k.tasks[..2] {
                    assert_eq!(task.ctx().regs.x[0], 0);
                }
                let mut out = [0xaa; 64];
                k.copyin(USER, &mut out).unwrap();
                assert_eq!(out, [0; 64]);
                assert_eq!(k.process().dispositions.shared.pending(), mask);
                assert_eq!(k.take_matching_signal(mask).unwrap().signal, 26);
                assert!(k.take_matching_signal(mask).is_none());
                finish(&mut k);
            }
        }
    }

    #[test]
    fn both_intervals_count_before_the_first_trap_and_only_finished_calls_count_as_system_time() {
        let mut arena = [0; 4096];
        for local in [0, 1] {
            for first in [0, 1] {
                let mut k = siblings(&mut arena);
                k.tasks[local].affinity = 1;
                k.tasks[1 - local].affinity = 8;
                for (i, task) in k.tasks[..2].iter_mut().enumerate() {
                    // clock_gettime(CLOCK_PROCESS_CPUTIME_ID, ...)
                    load(task, (113, 228), 2);
                    let out = if cfg!(keruba_x86) { 2 } else { 1 };
                    task.ctx_mut().regs.x[out] = USER + i * 16;
                }
                memory::with_timed_pair(|| run(&mut k, first));
                assert_eq!(k.tasks[local].usage.user_time_ns(), 100);
                assert_eq!(k.tasks[1 - local].usage.user_time_ns(), 150);
                assert_eq!(k.stats.cores[0].user_ns, 100);
                assert_eq!(k.stats.cores[3].user_ns, 150);
                assert_eq!(k.stats.overlap_ns, 70);
                let read = |i: usize| {
                    assert_eq!(k.tasks[i].ctx().regs.x[0], 0);
                    let mut bytes = [0; 16];
                    k.copyin(USER + i * 16, &mut bytes).unwrap();
                    assert_eq!(bytes[..8], [0; 8]);
                    u64::from_le_bytes(bytes[8..].try_into().unwrap())
                };
                assert_eq!(read(first), 250);
                let usage = k.tasks[first].usage;
                let system = usage.cpu_time_ns() - usage.user_time_ns();
                assert!(system > 0);
                assert_eq!(read(1 - first), 250 + system);
                let total = k.process_usage(k.tasks[0].group);
                assert_eq!(total.user_time_ns(), 250);
                assert!(total.cpu_time_ns() > 250 + system);
                finish(&mut k);
            }
        }
    }

    #[test]
    fn classify_the_second_siblings_trap_before_the_first_unmaps_the_page() {
        let mut arena = [0; 4096];
        for local in [0, 1] {
            for first in [0, 1] {
                for mapped in [false, true] {
                    let mut k = siblings(&mut arena);
                    k.tasks[local].affinity = 1;
                    k.tasks[1 - local].affinity = 8;
                    // Task one requests munmap while task two reports a
                    // write to a read-only page (or a hole in the control).
                    assert_eq!(k.vm_call(226, [USER, 4096, 1, 0, 0, 0]), Ok(0));
                    if !mapped {
                        assert_eq!(k.vm_call(215, [USER, 4096, 0, 0, 0, 0]), Ok(0));
                    }
                    let addr = USER + 17;
                    assert_eq!(k.memory.mapped(k.space(), addr), mapped);
                    load(&mut k.tasks[0], (215, 11), USER);
                    let len = if cfg!(keruba_x86) { 2 } else { 1 };
                    k.tasks[0].ctx_mut().regs.x[len] = 4096;
                    let frame = &mut k.tasks[1].ctx_mut().regs;
                    frame.far = addr;
                    if cfg!(keruba_x86) {
                        frame.esr = 14;
                        frame.x[16] = if mapped { 7 } else { 6 };
                    } else {
                        frame.esr = (0x24 << 26) | (1 << 6) | if mapped { 15 } else { 7 };
                    }
                    run(&mut k, first);
                    assert_eq!(k.tasks[0].ctx().regs.x[0], 0);
                    assert!(!k.memory.mapped(k.space(), addr));
                    assert_eq!(k.tasks[0].signals.pending(), 0);
                    assert_eq!(k.process().dispositions.shared.pending(), 0);
                    k.current = 1;
                    let expected = SignalInfo::fault(11, if mapped { 2 } else { 1 }, addr);
                    assert_eq!(k.take_matching_signal(1 << 10), Some(expected));
                    assert_eq!(k.pending_signals(), 0);
                    finish(&mut k);
                }
            }
        }
    }

    #[test]
    fn the_surviving_thread_gets_its_trap_after_peer_exit() {
        let mut arena = [0; 4096];
        let mut k = siblings(&mut arena);
        load(&mut k.tasks[1], (93, 60), 37);
        load(&mut k.tasks[0], (178, 186), 99);
        memory::with_timed_pair(|| run(&mut k, 1));
        let retired = k.process().departed;
        assert_eq!(retired.user_time_ns() + k.task().usage.user_time_ns(), 250);
        assert!(retired.cpu_time_ns() > retired.user_time_ns());
        assert_eq!(k.process_usage(k.tasks[0].group).user_time_ns(), 250);
        assert_eq!(k.tasks[1].state, State::Free);
        assert_eq!(k.tasks[0].ctx().regs.x[0], 1);
        assert_eq!(k.spaces.refs(k.tasks[0].mm), 1);
        finish(&mut k);
    }

    #[test]
    fn exec_discards_a_retired_trap_even_when_the_leader_slot_is_reused() {
        for execer in [0, 1] {
            let mut arena = [0; 4096];
            let mut k = siblings(&mut arena);
            install_next_image(&mut k);
            k.copyout(USER, b"/next\0").unwrap();
            load(&mut k.tasks[execer], (221, 59), USER);
            load(&mut k.tasks[1 - execer], (94, 231), 13);
            let old = k.tasks[0].choice(0).unwrap();
            memory::with_timed_pair(|| run(&mut k, execer));
            let retired = k.process().departed;
            assert_eq!(retired.cpu_time_ns(), retired.user_time_ns());
            assert!(retired.user_time_ns() > 0);
            assert_eq!(k.process_usage(k.tasks[0].group).user_time_ns(), 250);
            assert!(k.task().usage.cpu_time_ns() > k.task().usage.user_time_ns());
            let fresh = k.tasks[0].choice(0).unwrap();
            assert_eq!(fresh.owner.tid, 1);
            assert_ne!(fresh.root_generation, old.root_generation);
            assert_eq!(k.tasks[1].state, State::Free);
            assert_eq!(k.spaces.refs(k.tasks[0].mm), 1);
            finish(&mut k);
        }
    }

    #[test]
    fn a_masked_alarm_on_the_first_turn_reaches_the_unmasked_peer_before_entry() {
        use crate::test_support::syscall;
        use keruba_linux::{layout::PAGE, signal};

        let mut arena = [0; PAGE];
        let mut k = siblings(&mut arena);
        k.tasks[0].affinity = 2;
        k.tasks[1].affinity = 1;
        let handler = USER + 3 * PAGE;
        let mm = k.task().mm;
        let space = k.spaces[mm].space.as_mut().unwrap();
        k.memory
            .map(space, USER + PAGE, handler, memory::Perm::Write, &[])
            .unwrap();
        k.memory
            .map(space, handler, handler + PAGE, memory::Perm::Execute, &[])
            .unwrap();
        k.tasks[1].ctx_mut().regs.sp = handler;
        k.tasks[1].ctx_mut().regs.pc = handler + 8;
        k.copyout(USER, &handler.to_le_bytes()).unwrap();
        k.copyout(USER + 8, &signal::SA_RESTORER.to_le_bytes())
            .unwrap();
        k.copyout(USER + 16, &(handler + 4).to_le_bytes()).unwrap();
        assert_eq!(syscall(&mut k, (134, 13), [14, USER, 0, 8, 0, 0]), Ok(0));
        let alarm = 1 << 13;
        k.tasks[0]
            .signals
            .set_mask(signal::SIG_BLOCK, alarm)
            .unwrap();
        k.processes[k.tasks[0].group].alarm = Some(memory::nanos());
        load(&mut k.tasks[0], (178, 186), 0);
        let (mut cursor, first, solo) = winner(&mut k, 0);
        assert_eq!(k.process().alarm, None);
        assert_eq!(k.process().dispositions.shared.pending(), alarm);
        let mut blocked = [false; TASKS];
        assert!(!k.try_pair(first, &mut cursor, &mut blocked, 0));
        assert_eq!(cursor, 1);
        assert!(!k.tasks[1].has_run);
        k.dispatch_worker(solo);
        let (slot, slice) = k.collect(1).unwrap();
        assert_eq!(slot, 0);
        k.memory.activate(k.spaces[mm].space());
        k.trap(slice, &mut blocked);
        assert_eq!(k.tasks[0].ctx().regs.x[0], 1);
        let (_, _, next) = winner(&mut k, cursor);
        assert_eq!(next.owner.cpu, 0);
        assert_eq!(k.process().dispositions.shared.pending(), 0);
        assert_eq!(k.tasks[1].ctx().regs.pc, handler);
        finish(&mut k);
    }

    #[test]
    fn a_flexible_lead_keeps_both_winners_and_leaves_the_worker_to_its_peer() {
        for weighted in [false, true] {
            let mut arena = [0; 4096];
            let mut k = siblings(&mut arena);
            assert_eq!(
                k.process_call(220, [0x9_0f00, USER + 2048, 0, USER + 256, 0, 0]),
                Ok(3)
            );
            // Thread 3 makes CPU 0 an attractive place for other work.
            // The next winner, thread 2, can only run on CPU 1.
            for (i, mask) in [3, 2, 1].into_iter().enumerate() {
                k.tasks[i].affinity = mask;
                load(&mut k.tasks[i], (178, 186), 99);
            }
            k.tasks[0].has_run = true;
            k.tasks[0].last_cpu = 0;
            k.tasks[1].has_run = true;
            k.tasks[1].last_cpu = 1;
            if weighted {
                assert_eq!(k.priority_call(true, [0, 2, 10, 0, 0, 0]), Ok(0));
                assert_eq!(k.priority_call(true, [0, 3, 19, 0, 0, 0]), Ok(0));
            }
            let mut blocked = [false; TASKS];
            let free = k.memory.free_cpus();
            let (mask, cost) = crate::priority::candidates(&mut k.tasks, &blocked, free);
            assert_eq!(cost, if weighted { 31 } else { 0 });
            let (mut cursor, selected) = selection::pick(&k.tasks, &mask, 0, free);
            let first = selected.unwrap();
            let solo = k
                .prepare_turn(first, cost, memory::nanos(), &mut blocked)
                .unwrap();
            assert_eq!((solo.owner.task, solo.owner.cpu), (0, 1));
            assert_eq!(k.tasks[0].choice(0), selected);
            assert!(k.try_pair(first, &mut cursor, &mut blocked, cost));
            assert_eq!(cursor, 2);
            assert_eq!(k.stats.migrations, 0);
            assert_eq!((k.tasks[0].last_cpu, k.tasks[1].last_cpu), (0, 1));
            assert_eq!(k.tasks[0].ctx().regs.x[0], 1);
            assert_eq!(k.tasks[1].ctx().regs.x[0], 2);
            assert!(!k.tasks[2].has_run);
            assert_eq!(k.memory.free_cpus(), free);
            k.assert_task_ownership();
            finish(&mut k);
        }
    }

    #[test]
    fn a_niced_sibling_keeps_the_weighted_cursor_and_credits() {
        let mut arena = [0; 4096];
        let mut k = siblings(&mut arena);
        k.tasks[0].affinity = 2;
        k.tasks[1].affinity = 1;
        assert_eq!(k.priority_call(true, [0, 2, 10, 0, 0, 0]), Ok(0));
        let mut cursor = 0;
        // With weights 20:10 the ideal sequence is 0,1,0. Pair the
        // first two turns but never skip a repeat winner to make a pair.
        for iteration in 0..8 {
            for task in &mut k.tasks[..2] {
                load(task, (178, 186), 99);
            }
            let mut blocked = [false; TASKS];
            let free = k.memory.free_cpus();
            let (mask, cost) = crate::priority::candidates(&mut k.tasks, &blocked, free);
            assert_eq!(cost, 30);
            let (next, chosen) = selection::pick(&k.tasks, &mask, cursor, free);
            cursor = next;
            let first = chosen.unwrap();
            let solo = k
                .prepare_turn(first, cost, memory::nanos(), &mut blocked)
                .unwrap();
            assert_eq!(first.owner.task, 0);
            let paired = k.try_pair(first, &mut cursor, &mut blocked, cost);
            assert_eq!(paired, iteration % 2 == 0);
            if paired {
                assert_eq!(cursor, 2);
                assert_eq!(k.tasks[1].ctx().regs.x[0], 2);
            } else {
                assert_eq!(cursor, next);
                k.dispatch_worker(solo);
                let (slot, slice) = k.collect(1).unwrap();
                assert_eq!(slot, 0);
                k.memory.activate(k.spaces[k.tasks[0].mm].space());
                k.trap(slice, &mut blocked);
            }
            assert_eq!(k.tasks[0].ctx().regs.x[0], 1);
        }
        assert_eq!(k.stats.cores[1].runs, 8);
        assert_eq!(k.stats.cores[0].runs, 4);
        finish(&mut k);
    }

    #[test]
    fn refusing_a_weighted_turn_does_not_pay_or_advance_it() {
        let mut arena = [0; 4096];
        let mut k = siblings(&mut arena);
        k.tasks[0].affinity = 2;
        k.tasks[1].affinity = 2;
        assert_eq!(k.priority_call(true, [0, 2, 10, 0, 0, 0]), Ok(0));
        for task in &mut k.tasks[..2] {
            load(task, (178, 186), 99);
        }
        let mut blocked = [false; TASKS];
        let (mask, cost) = crate::priority::candidates(&mut k.tasks, &blocked, 15);
        let (mut cursor, chosen) = selection::pick(&k.tasks, &mask, 0, 15);
        let first = chosen.unwrap();
        k.prepare_turn(first, cost, memory::nanos(), &mut blocked)
            .unwrap();
        let before = k.tasks.each_ref().map(|t| t.priority);
        for _ in 0..4 {
            assert!(!k.try_pair(first, &mut cursor, &mut blocked, cost));
            assert_eq!(k.tasks.each_ref().map(|t| t.priority), before);
            assert_eq!(cursor, 1);
            assert!(!k.tasks[1].has_run);
        }
        k.tasks[1].affinity = 1;
        assert!(k.try_pair(first, &mut cursor, &mut blocked, cost));
        assert_eq!(cursor, 2);
        assert_eq!(k.tasks[1].ctx().regs.x[0], 2);
        finish(&mut k);
    }

    #[test]
    fn retry_affinity_and_signal_turns_keep_the_serial_path() {
        let mut arena = [0; 4096];
        let mut k = siblings(&mut arena);
        k.tasks[0].affinity = 2;
        let (mut cursor, first, solo) = winner(&mut k, 0);
        let mut blocked = [false; TASKS];
        k.tasks[1].affinity = 4;
        assert!(!k.try_pair(first, &mut cursor, &mut blocked, 0));
        k.tasks[1].affinity = 1;
        blocked[1] = true;
        assert!(!k.try_pair(first, &mut cursor, &mut blocked, 0));
        blocked[1] = false;
        k.tasks[1].pending.park(Call {
            num: 178,
            args: [0; 6],
        });
        assert!(!k.try_pair(first, &mut cursor, &mut blocked, 0));
        assert!(k.tasks[1].pending.take().is_some());
        k.queue_local(1, SignalInfo::new(10, 0)).unwrap();
        assert!(!k.try_pair(first, &mut cursor, &mut blocked, 0));
        assert_eq!(cursor, 1);
        assert!(!k.tasks[1].has_run);
        assert!(k.dispatch_worker(solo));
        assert_eq!(k.collect(1).unwrap().0, 0);
        finish(&mut k);
    }
}
