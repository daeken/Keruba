//! Waitable children, independent descriptor tables and process limits.
use super::*;
use crate::resources::Key;
use keruba_linux::fd::{Fds, MAX_FDS};

fn child(k: &mut Kernel<'_>, flags: usize) -> Result<usize> {
    syscall(k, (220, 56), [flags | SIGCHLD as usize, TOP, PTID, 0, 0, 0])
}
fn getfd(k: &mut Kernel<'_>, fd: usize) -> Result<usize> {
    syscall(k, (25, 72), [fd, 1, 0, 0, 0, 0])
}
fn run_image(k: &mut Kernel<'_>) -> Result<usize> {
    syscall(k, (221, 59), [USER, 0, 0, 0, 0, 0])
}
fn end(k: &mut Kernel<'_>) {
    k.assert_task_ownership();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn pidfd_is_visible_only_through_a_shared_table_independently_of_the_vm() {
    for mode in [0, VM, VM | VFORK] {
        for files in [0, CLONE_FILES] {
            let mut arena = [0; 4096];
            let mut k = kernel(&mut arena);
            let table = k.task().fd_table;
            let mm = k.task().mm;
            k.copyout(PTID, &(-1i32).to_le_bytes()).unwrap();
            assert_eq!(child(&mut k, mode | files | PIDFD), Ok(2));
            assert_eq!(word(&k, PTID), 0);
            assert_eq!(
                k.task().state,
                if mode & VFORK != 0 {
                    State::Vfork
                } else {
                    State::Live
                }
            );
            assert_eq!(k.tables.users(&k.tasks, 0), 1 + usize::from(files != 0));
            switch_to(&mut k, 1);
            assert_eq!(k.task().fd_table == table, files != 0);
            assert_eq!(k.task().mm == mm, mode != 0);
            assert_eq!(word(&k, PTID), if mode != 0 { 0 } else { -1 });
            if files != 0 {
                assert_eq!(k.pidfd_target(0), Ok((2, false)));
                assert_eq!(getfd(&mut k, 0), Ok(FD_CLOEXEC as usize));
            } else {
                assert_eq!(k.pidfd_target(0), Err(9));
            }
            k.exit_current(77 << 8);
            switch_to(&mut k, 0);
            assert_eq!(k.task().state, State::Live);
            assert_eq!(k.tables.users(&k.tasks, 0), 1);
            assert_eq!(k.pidfd_target(0), Ok((2, false)));
            assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
            assert_eq!(word(&k, USER), 77 << 8);
            end(&mut k);
        }
    }
}

#[test]
fn pidfd_failure_never_publishes_a_child_or_closes_the_parent_table() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let table = k.task().fd_table;
    let mm = k.task().mm;
    assert_eq!(syscall(&mut k, (19, 290), [0; 6]), Ok(0));
    k.process_mut().nofile.set(1, MAX_FDS as u64).unwrap();
    k.copyout(PTID, &37i32.to_le_bytes()).unwrap();
    for flags in [0, CLONE_FILES] {
        for mode in [0, VM, VM | VFORK] {
            assert_eq!(child(&mut k, flags | mode | PIDFD), Err(24));
            assert_eq!(word(&k, PTID), 37);
            assert_eq!(k.next_pid, 2);
            assert_eq!(k.tasks[1].state, State::Free);
            assert_eq!(k.task().state, State::Live);
            assert_eq!(getfd(&mut k, 0), Ok(0));
            assert!(k.task().fd_table == table && k.task().mm == mm);
            assert_eq!((k.tables.refs(table), k.spaces.refs(mm)), (1, 1));
            k.assert_task_ownership();
        }
    }
    end(&mut k);
}

#[test]
fn pidfd_refusal_preserves_duplicate_pipe_writers_until_the_last_parent_close() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let table = k.task().fd_table;
    let (r, w) = k
        .files
        .pipe2(&mut k.tables[table], FileLimit::INITIAL, 0)
        .unwrap();
    let alias = k
        .files
        .dup(&mut k.tables[table], FileLimit::INITIAL, w)
        .unwrap();
    assert_eq!((r, w, alias), (0, 1, 2));
    k.process_mut().nofile.set(3, MAX_FDS as u64).unwrap();
    let mut byte = [0];
    for mode in [0, VM, VM | VFORK] {
        assert_eq!(child(&mut k, mode | PIDFD), Err(24));
        assert_eq!(k.task().state, State::Live);
        assert_eq!(k.next_pid, 2);
        assert_eq!(k.files.pipe_read(&k.tables[table], r, &mut byte), Err(11));
        k.assert_task_ownership();
    }
    assert_eq!(syscall(&mut k, (57, 3), [w as usize, 0, 0, 0, 0, 0]), Ok(0));
    assert_eq!(k.files.pipe_write(&k.tables[table], alias, b"x"), Ok(1));
    assert_eq!(k.files.pipe_read(&k.tables[table], r, &mut byte), Ok(1));
    assert_eq!(byte, *b"x");
    assert_eq!(k.files.pipe_read(&k.tables[table], r, &mut byte), Err(11));
    assert_eq!(
        syscall(&mut k, (57, 3), [alias as usize, 0, 0, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(k.files.pipe_read(&k.tables[table], r, &mut byte), Ok(0));
    end(&mut k);
}

#[test]
fn shared_table_allocations_use_each_callers_own_limit_including_remote_prlimit() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(syscall(&mut k, (19, 290), [0; 6]), Ok(0));
    assert_eq!(child(&mut k, CLONE_FILES), Ok(2));
    let fd = k.task().fd_table;
    let set = |k: &mut Kernel<'_>, pid: usize, soft: u64| {
        k.copyout(USER, &soft.to_le_bytes()).unwrap();
        k.copyout(USER + 8, &(MAX_FDS as u64).to_le_bytes())
            .unwrap();
        assert_eq!(syscall(k, (261, 302), [pid, 7, USER, 0, 0, 0]), Ok(0));
    };
    let duplicate = |k: &mut Kernel<'_>| syscall(k, (23, 32), [0; 6]);
    set(&mut k, 2, 1);
    assert_eq!(duplicate(&mut k), Ok(1));
    switch_to(&mut k, 1);
    assert!(k.task().fd_table == fd);
    assert_eq!(getfd(&mut k, 1), Ok(0));
    assert_eq!(duplicate(&mut k), Err(24));
    set(&mut k, 1, 2);
    set(&mut k, 0, 8);
    assert_eq!(duplicate(&mut k), Ok(2));
    switch_to(&mut k, 0);
    assert_eq!(duplicate(&mut k), Err(24));
    assert_eq!(getfd(&mut k, 2), Ok(0));
    assert_eq!(syscall(&mut k, (57, 3), [2, 0, 0, 0, 0, 0]), Ok(0));
    switch_to(&mut k, 1);
    assert_eq!(getfd(&mut k, 2), Err(9));
    assert_eq!(duplicate(&mut k), Ok(2));
    k.exit_current(0);
    switch_to(&mut k, 0);
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    assert_eq!(k.process().nofile.soft(), 2);
    end(&mut k);
}

#[test]
fn exec_by_a_worker_detaches_only_the_surviving_process_before_cloexec() {
    // The current vfork profile does not admit new threads in the child.
    // Direct vfork exec (including failure and retry) is covered below.
    for mode in [0, VM] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        install_next_image(&mut k);
        k.copyout(USER, b"/next\0").unwrap();
        assert_eq!(syscall(&mut k, (19, 290), [0; 6]), Ok(0));
        let original = k.task().fd_table;
        assert_eq!(child(&mut k, CLONE_FILES | mode | PIDFD), Ok(2));
        switch_to(&mut k, 1);
        assert_eq!(spawn(&mut k), Ok(3));
        switch_to(&mut k, 2);
        assert_eq!(k.tables.users(&k.tasks, 2), 3);
        assert_eq!(run_image(&mut k), Err(RESUME));
        assert_eq!(k.current, 1);
        assert_eq!(k.task().tid, 2);
        assert!(k.task().fd_table != original);
        assert_eq!(k.tables.users(&k.tasks, 1), 1);
        assert_eq!(k.tables.refs(original), 1);
        assert_eq!(getfd(&mut k, 0), Ok(0));
        assert_eq!(getfd(&mut k, 1), Err(9));
        assert_eq!(syscall(&mut k, (57, 3), [0; 6]), Ok(0));
        k.assert_task_ownership();
        switch_to(&mut k, 0);
        assert_eq!(k.task().state, State::Live);
        assert_eq!(getfd(&mut k, 0), Ok(0));
        assert_eq!(k.pidfd_target(1), Ok((2, false)));
        end(&mut k);
    }
}

#[test]
fn sharing_needs_no_vacancy_and_failed_exec_preserves_all_external_owners() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    install_next_image(&mut k);
    let table = k.task().fd_table;
    let mut held = [Key::NONE; crate::TASKS - 1];
    for key in &mut held {
        *key = k.tables.put_files(k.tables.vacant().unwrap(), Fds::new());
    }
    assert_eq!(child(&mut k, 0), Err(11));
    assert_eq!(child(&mut k, CLONE_FILES | VM | VFORK | PIDFD), Ok(2));
    switch_to(&mut k, 1);
    let mm = k.task().mm;
    k.copyout(USER, b"/none\0").unwrap();
    assert_eq!(run_image(&mut k), Err(2));
    k.copyout(USER, b"/next\0").unwrap();
    for _ in 0..crate::TASKS {
        assert_eq!(run_image(&mut k), Err(11));
        assert_eq!(k.tasks[0].state, State::Vfork);
        assert!(k.task().mm == mm && k.task().fd_table == table);
        assert_eq!(k.tables.users(&k.tasks, 1), 2);
        assert_eq!(k.spaces.users(&k.tasks, 1), 2);
        assert_eq!(k.pidfd_target(0), Ok((2, false)));
        assert!(!k.process().execed);
    }
    for key in held {
        assert!(k.tables.release(key).is_some());
    }
    k.assert_task_ownership();
    assert_eq!(run_image(&mut k), Err(RESUME));
    assert_eq!(getfd(&mut k, 0), Err(9));
    switch_to(&mut k, 0);
    assert_eq!(k.task().state, State::Live);
    assert_eq!(k.pidfd_target(0), Ok((2, false)));
    end(&mut k);
}
