//! Separately waitable processes can share one address space.
use super::*;
use keruba_linux::signal::SignalStack;

fn clone_vm(k: &mut Kernel<'_>, flags: usize) -> Result<usize> {
    let flags = flags | VM | SIGCHLD as usize;
    let tls = USER + 512;
    #[cfg(keruba_x86)]
    let args = [flags, TOP, PTID, CTID, tls, 0];
    #[cfg(not(keruba_x86))]
    let args = [flags, TOP, PTID, tls, CTID, 0];
    syscall(k, (220, 56), args)
}

#[test]
fn shared_vm_child_is_waitable_and_joins_the_same_private_futex_queue() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let mm = k.task().mm;
    let parent_files = k.task().fd_table;
    let flags = CHILD_CLEARTID | CHILD_SETTID | PARENT_SETTID | SETTLS;
    assert_eq!(clone_vm(&mut k, flags), Ok(2));
    assert_eq!(k.task().state, State::Live);
    assert_eq!((word(&k, PTID), word(&k, CTID)), (2, 2));
    assert_eq!(k.spaces.users(&k.tasks, 0), 2);
    assert_eq!(k.tables.users(&k.tasks, 0), 1);
    assert_eq!(wait4(&mut k, 2, USER, WNOHANG), Ok(0));
    let wait = [PTID, 128, 2, 0, 0, 0];
    assert_eq!(k.futex(wait), Err(RETRY));
    switch_to(&mut k, 1);
    assert!(k.task().mm == mm && k.task().fd_table != parent_files);
    assert!(k.task().vfork_parent.is_none());
    assert!(k.process().members.sole(1));
    assert_eq!((k.process().pid, k.process().ppid, k.task().tid), (2, 1, 2));
    assert_eq!(k.task().ctx().regs.sp, TOP);
    assert_eq!(k.task().ctx().regs.tls, USER + 512);
    assert_eq!(k.futex([PTID, 129, 1, 0, 0, 0]), Ok(1));
    k.copyout(USER + 72, &45i32.to_le_bytes()).unwrap();
    k.exit_current(37 << 8);
    switch_to(&mut k, 0);
    assert_eq!(k.futex(wait), Ok(0));
    assert_eq!(word(&k, USER + 72), 45);
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(k.spaces.users(&k.tasks, 0), 1);
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    assert_eq!(word(&k, USER), 37 << 8);
    assert_eq!(wait4(&mut k, 2, USER, 0), Err(10));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn shared_vm_child_exec_splits_only_its_group_from_the_old_image() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    install_next_image(&mut k);
    let mm = k.task().mm;
    k.copyout(USER, b"/next\0").unwrap();
    assert_eq!(clone_vm(&mut k, CHILD_SETTID | CHILD_CLEARTID), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(spawn(&mut k), Ok(3));
    assert_eq!(k.spaces.users(&k.tasks, 2), 3);
    switch_to(&mut k, 2);
    assert_eq!(
        syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
        Err(RESUME)
    );
    assert_eq!(k.current, 1);
    assert_eq!(k.task().tid, 2);
    assert!(k.task().mm != mm);
    assert_eq!(k.spaces.users(&k.tasks, 1), 1);
    assert_eq!(k.spaces.users(&k.tasks, 0), 1);
    assert_eq!(k.tasks[2].state, State::Free);
    assert_eq!(k.tasks[0].state, State::Live);
    k.assert_task_ownership();
    k.exit_current(49 << 8);
    switch_to(&mut k, 0);
    assert!(k.task().mm == mm);
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(word(&k, PTID), 3);
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    assert_eq!(word(&k, USER), 49 << 8);
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn clone_vm_clears_only_the_child_alt_stack_and_keeps_vfork_distinct() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let stack = SignalStack {
        sp: USER + 0x10000,
        size: 16384,
        flags: 0,
    };
    k.task_mut()
        .signals
        .set_alternate_stack(stack, TOP)
        .unwrap();
    k.task_mut().signals.set_mask(2, 4).unwrap();
    for (pid, flags) in [(2, 0), (3, VFORK)] {
        assert_eq!(clone_vm(&mut k, flags), Ok(pid));
        assert_eq!(
            k.task().state,
            if flags == 0 {
                State::Live
            } else {
                State::Vfork
            }
        );
        switch_to(&mut k, 1);
        let expected = if flags == 0 {
            SignalStack::DISABLED
        } else {
            stack
        };
        assert_eq!(k.task().signals.alternate_stack(), expected);
        assert_eq!(k.task().signals.mask(), 4);
        k.task_mut().signals.set_mask(2, 0).unwrap();
        k.exit_current(0);
        switch_to(&mut k, 0);
        assert_eq!(k.task().state, State::Live);
        assert_eq!(k.task().signals.alternate_stack(), stack);
        assert_eq!(k.task().signals.mask(), 4);
        assert_eq!(wait4(&mut k, pid, USER, 0), Ok(pid));
    }
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}
