use super::*;
use std::panic::{AssertUnwindSafe, catch_unwind};

#[test]
fn retiring_siblings_respects_holes_and_a_departed_leaders_reservation() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let proc = k.fs.mkdir(vfs::ROOT, b"proc", 0o555, 0).unwrap();
    k.fs.mount_proc(proc).unwrap();
    k.fs.publish_task(0, 1);
    let outside_wait = [USER + 256, 0, 0, 0, 0, 0];
    assert_eq!(k.futex(outside_wait), Err(RETRY));
    assert_eq!(fork(&mut k), Ok(2));

    switch_to(&mut k, 1);
    assert_eq!(spawn(&mut k), Ok(3));
    assert_eq!(spawn(&mut k), Ok(4));
    let split_flags = THREAD_FLAGS & !CLONE_FILES;
    assert_eq!(
        k.clone_process([split_flags, TOP, PTID, USER + 128, CTID, 0]),
        Ok(5)
    );
    assert_eq!(spawn(&mut k), Ok(6));
    let group = k.task().group;
    let departed = State::LeaderExited(7 << 8);
    k.exit_thread(7 << 8);
    switch_to(&mut k, 3);
    k.exit_thread(0);
    assert!(
        k.processes[group]
            .members
            .matches(&[false, false, true, false, true, true])
    );

    let wait = [CTID, 0, 17, 0, 0, 0];
    switch_to(&mut k, 2);
    k.copyout(CTID, &17u32.to_le_bytes()).unwrap();
    for slot in [4, 5, 2] {
        switch_to(&mut k, slot);
        assert_eq!(k.futex(wait), Err(RETRY));
    }
    k.tasks[5].state = State::Stopped;
    let mm = k.task().mm;
    let shared = k.task().fd_table;
    let split = k.tasks[4].fd_table;
    assert!(shared != split && k.tasks[5].fd_table == shared);

    k.retire_siblings();

    assert_eq!(
        (k.current, k.task().tid, k.task().state),
        (2, 3, State::Live)
    );
    assert!(k.process().members.sole(2));
    assert!(k.task().pending.futex.is_none());
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(k.tasks[1].state, departed);
    assert!(k.fs.lookup(proc, b"2/task/2", true).is_ok());
    for (slot, path) in [(3, b"2/task/4"), (4, b"2/task/5"), (5, b"2/task/6")] {
        assert_eq!(k.tasks[slot].state, State::Free);
        assert_eq!(k.fs.lookup(proc, path, true), Err(2));
    }
    assert_eq!(k.spaces.refs(mm), 1);
    assert_eq!(k.tables.refs(shared), 1);
    assert!(k.tables.get(split).is_none());
    switch_to(&mut k, 0);
    assert!(k.process().members.sole(0));
    assert!(k.task().pending.futex.is_some());
    assert_eq!(k.futex(outside_wait), Err(RETRY));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn retiring_siblings_leaves_the_clear_tid_wake_for_a_waiter_in_another_group() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    assert_eq!(
        k.clone_process([
            THREAD_FLAGS & !CHILD_CLEARTID,
            TOP,
            PTID,
            USER + 128,
            CTID,
            0
        ]),
        Ok(3)
    );
    k.copyout(CTID, &2u32.to_le_bytes()).unwrap();
    switch_to(&mut k, 1);
    assert_eq!(k.clone_process([VM | VFORK | 17, 0, 0, 0, 0, 0]), Ok(4));
    assert_eq!(k.task().state, State::Vfork);
    assert!(k.tasks[3].group != k.task().group && k.tasks[3].mm == k.task().mm);

    // The vfork child enrolled last. Its parent clears CTID before the other
    // waiting sibling retires, so all local waits need to be removed first.
    let wait = [CTID, 0, 2, 0, 0, 0];
    for slot in [0, 2, 3] {
        switch_to(&mut k, slot);
        assert_eq!(k.futex(wait), Err(RETRY));
    }
    switch_to(&mut k, 0);
    k.retire_siblings();
    assert!(k.task().pending.futex.is_none());
    assert_eq!(k.tasks[1].state, State::Free);
    assert_eq!(k.tasks[2].state, State::Free);
    switch_to(&mut k, 3);
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(k.futex(wait), Ok(0));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn sibling_retirement_rejects_equal_counts_with_different_members_before_cancellation() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    assert_eq!(spawn(&mut k), Ok(3));
    assert_eq!(fork(&mut k), Ok(4));
    k.copyout(CTID, &17u32.to_le_bytes()).unwrap();
    for slot in [1, 2, 0] {
        switch_to(&mut k, slot);
        assert_eq!(k.futex([CTID, 0, 17, 0, 0, 0]), Err(RETRY));
    }
    let actual = k.process().members;
    let incorrect = actual.retire(2).unwrap().join(3).unwrap();
    assert_eq!(incorrect.count(), actual.count());
    k.process_mut().members = incorrect;

    assert!(catch_unwind(AssertUnwindSafe(|| k.retire_siblings())).is_err());

    assert_eq!(k.process().members, incorrect);
    assert_eq!(word(&k, CTID), 17);
    for task in &k.tasks[..3] {
        assert_eq!(task.state, State::Live);
        assert!(task.pending.futex.is_some());
    }
    k.process_mut().members = actual;
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}
