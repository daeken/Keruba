//! Drive the scheduler with the in-memory syscall test kernel.
use super::*;

fn send(k: &mut Kernel<'_>, slot: usize, cpu: usize) -> bool {
    k.stats.enter(&mut k.tasks[slot], cpu);
    let stops = k.tick.stops;
    let serial = k.dispatch_worker(cpu, slot);
    assert_eq!(
        k.tick.stops - stops,
        usize::from(cfg!(keruba_x86) && serial)
    );
    serial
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
        assert!(k.tasks[1 - slot].context.is_some());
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
    assert!(!send(&mut k, 0, 1));
    assert!(catch_unwind(AssertUnwindSafe(|| k.drain_tasks())).is_err());
    assert!(k.memory.busy(1));
    assert_eq!(k.spaces.refs(mm), 1);
    assert_eq!(k.tables.refs(fds), 1);
    k.assert_task_ownership();
    k.drain_workers();
    k.drain_tasks();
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
    let mut previous: Option<Recipient> = None;
    for pid in 2..5 {
        assert_eq!(k.process_call(220, [17, 0, 0, 0, 0, 0]), Ok(pid));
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
