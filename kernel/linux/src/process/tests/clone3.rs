//! Waitable clone3 uses a versioned argument block on both ABIs.
use super::*;
use keruba_linux::signal::{Action, SIG_DFL};

const BLOCK: usize = USER + 512;
const HANDLE: usize = USER + 72;

fn args(flags: usize) -> [usize; 11] {
    [
        flags,
        HANDLE,
        CTID,
        PTID,
        SIGCHLD as usize,
        0,
        0,
        USER + 256,
        0,
        0,
        0,
    ]
}

fn call(k: &mut Kernel<'_>, fields: [usize; 11], len: usize) -> Result<usize> {
    for (i, value) in fields.into_iter().enumerate() {
        k.copyout(BLOCK + i * 8, &value.to_le_bytes()).unwrap();
    }
    syscall(k, (435, 435), [BLOCK, len, 0, 0, 0, 0])
}

fn finish(k: &mut Kernel<'_>) {
    k.assert_task_ownership();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn all_abi_sizes_and_zero_tail_accept_a_waitable_child() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let mut fields = args(0);
    assert_eq!(call(&mut k, fields, 63), Err(22));
    assert_eq!(call(&mut k, fields, 4097), Err(7));
    k.copyout(BLOCK + 159, &[1]).unwrap();
    assert_eq!(call(&mut k, fields, 160), Err(7));
    k.copyout(BLOCK + 159, &[0]).unwrap();
    assert_eq!(k.next_pid, 2);
    for (i, len) in [64, 80, 88, 160].into_iter().enumerate() {
        // A nonzero word beyond the declared structure is never read.
        fields[10] = usize::from(len < 88);
        let pid = i + 2;
        assert_eq!(call(&mut k, fields, len), Ok(pid));
        assert!(k.tasks[0].mm != k.tasks[1].mm);
        assert!(k.tasks[0].fd_table != k.tasks[1].fd_table);
        assert_eq!(k.tasks[1].ctx().regs.sp, k.tasks[0].ctx().regs.sp);
        switch_to(&mut k, 1);
        k.exit_current(0);
        switch_to(&mut k, 0);
        assert_eq!(wait4(&mut k, pid, 0, 0), Ok(pid));
    }
    finish(&mut k);
}

#[test]
fn separate_parent_outputs_and_child_store_obey_vm_and_table_sharing() {
    for share in [0, VM, VM | VFORK] {
        for files in [0, CLONE_FILES] {
            let mut arena = [0; 4096];
            let mut k = kernel(&mut arena);
            for at in [PTID, CTID, HANDLE] {
                k.copyout(at, &(-1i32).to_le_bytes()).unwrap();
            }
            let mut fields = args(
                share | files | SETTLS | PIDFD | PARENT_SETTID | CHILD_SETTID | CHILD_CLEARTID,
            );
            fields[5] = USER + 1024;
            fields[6] = 2048;
            assert_eq!(call(&mut k, fields, 88), Ok(2));
            let sharing = share & VM != 0;
            assert_eq!(k.task().state == State::Vfork, share & VFORK != 0);
            assert_eq!((word(&k, PTID), word(&k, HANDLE)), (2, 0));
            assert_eq!(word(&k, CTID), if sharing { 2 } else { -1 });
            assert_eq!(k.pidfd_target(0), Ok((2, false)));
            switch_to(&mut k, 1);
            assert_eq!(k.task().ctx().regs.x[0], 0);
            assert_eq!(k.task().ctx().regs.sp, USER + 3072);
            assert_eq!(k.task().ctx().regs.tls, USER + 256);
            assert_eq!(k.task().clear_tid, CTID);
            assert_eq!(word(&k, CTID), 2);
            assert_eq!(word(&k, PTID), if sharing { 2 } else { -1 });
            assert_eq!(word(&k, HANDLE), if sharing { 0 } else { -1 });
            assert_eq!(
                k.pidfd_target(0),
                if files != 0 { Ok((2, false)) } else { Err(9) }
            );
            k.exit_current(42 << 8);
            switch_to(&mut k, 0);
            assert_eq!(k.task().state, State::Live);
            assert_eq!(word(&k, CTID), if sharing { 0 } else { -1 });
            assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
            assert_eq!(word(&k, USER), 42 << 8);
            finish(&mut k);
        }
    }
}

#[test]
fn legacy_child_tid_store_also_restores_the_callers_active_vm() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.copyout(CTID, &(-1i32).to_le_bytes()).unwrap();
    let flags = CHILD_SETTID | SIGCHLD as usize;
    assert_eq!(k.clone_process([flags, 0, 0, 0, CTID, 0]), Ok(2));
    // Do this before a scheduler switch could restore the current VM.
    assert_eq!(word(&k, CTID), -1);
    switch_to(&mut k, 1);
    assert_eq!(word(&k, CTID), 2);
    k.exit_current(0);
    switch_to(&mut k, 0);
    assert_eq!(wait4(&mut k, 2, 0, 0), Ok(2));
    finish(&mut k);
}

#[test]
fn rejected_arguments_leave_all_outputs_and_the_vfork_parent_untouched() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    for at in [PTID, CTID, HANDLE] {
        k.copyout(at, &53i32.to_le_bytes()).unwrap();
    }
    let both = PIDFD | PARENT_SETTID;
    let flags = both | VM | VFORK | CHILD_SETTID;
    let mut request = args(flags);
    for (i, value, error) in [
        (0, flags | 17, 22),
        (0, flags | CLEAR_SIGHAND | threads::SIGHAND, 22),
        (0, flags | threads::THREAD, 22),
        (1, PTID, 22),
        (1, TOP, 14),
        (2, TOP, 14),
        (3, TOP, 14),
        (4, 65, 22),
        (4, 0, 38),
        (5, USER, 22),
        (6, 4096, 22),
        (10, 1, 38),
    ] {
        let mut bad = request;
        bad[i] = value;
        assert_eq!(call(&mut k, bad, 88), Err(error));
    }
    request[5] = USER;
    request[6] = usize::MAX;
    assert_eq!(call(&mut k, request, 88), Err(22));
    assert_eq!(k.clone_process([both | 17, 0, PTID, 0, 0, 0]), Err(22));
    assert_eq!(
        k.clone_process([CLEAR_SIGHAND | 17, 0, 0, 0, 0, 0]),
        Err(22)
    );
    k.process_mut()
        .nofile
        .set(0, keruba_linux::fd::MAX_FDS as u64)
        .unwrap();
    for mode in [0, VM, VM | VFORK] {
        for files in [0, CLONE_FILES] {
            let fields = args(mode | files | both | CHILD_SETTID);
            assert_eq!(call(&mut k, fields, 88), Err(24));
            assert_eq!(k.task().state, State::Live);
            assert_eq!(k.next_pid, 2);
            assert_eq!(k.tasks[1].state, State::Free);
            assert_eq!(
                (word(&k, PTID), word(&k, CTID), word(&k, HANDLE)),
                (53, 53, 53)
            );
            k.assert_task_ownership();
        }
    }
    finish(&mut k);
}

#[test]
fn clear_sighand_is_independent_of_shared_memory_and_does_not_reset_the_parent() {
    for clear in [0, CLEAR_SIGHAND] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        for (sig, handler) in [(10, USER), (12, SIG_IGN)] {
            k.process_mut()
                .dispositions
                .set_action(
                    sig,
                    Action {
                        handler,
                        ..Action::default()
                    },
                )
                .unwrap();
        }
        let mut fields = args(VM | VFORK | clear);
        fields[5] = USER;
        fields[6] = TOP - USER;
        assert_eq!(call(&mut k, fields, 64), Ok(2));
        switch_to(&mut k, 1);
        let d = &k.process().dispositions;
        assert_eq!(
            d.action(10).unwrap().handler,
            if clear != 0 { SIG_DFL } else { USER }
        );
        assert_eq!(d.action(12).unwrap().handler, SIG_IGN);
        k.exit_current(0);
        switch_to(&mut k, 0);
        assert_eq!(k.process().dispositions.action(10).unwrap().handler, USER);
        assert_eq!(wait4(&mut k, 2, 0, 0), Ok(2));
        finish(&mut k);
    }
}
