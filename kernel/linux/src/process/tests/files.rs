//! Exercise descriptor sharing with the real process and task pools.
use super::*;
use crate::resources::Key;
use keruba_linux::fd::{Fds, FileLimit, O_NONBLOCK};

fn unshare(k: &mut Kernel<'_>, flags: usize) -> Result<usize> {
    syscall(k, (97, 272), [flags, 0, 0, 0, 0, 0])
}

fn fcntl(k: &mut Kernel<'_>, fd: i32, cmd: usize, arg: u32) -> Result<usize> {
    syscall(k, (25, 72), [fd as usize, cmd, arg as usize, 0, 0, 0])
}

#[test]
fn kcmp_file_compares_own_open_descriptions() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.copyout(USER, b"/init\0").unwrap();
    let open = |k: &mut Kernel<'_>| syscall(k, (56, 257), [(-100i32) as usize, USER, 0, 0, 0, 0]);
    let first = open(&mut k).unwrap();
    let second = open(&mut k).unwrap();
    let dup = syscall(&mut k, (23, 32), [first, 0, 0, 0, 0, 0]).unwrap();
    let cmp = |k: &mut Kernel<'_>, pid1, pid2, fd1, fd2| {
        syscall(k, (272, 312), [pid1, pid2, 0, fd1, fd2, 0])
    };
    assert_eq!(cmp(&mut k, 1, 1, first, dup), Ok(0));
    let order = cmp(&mut k, 1, 1, dup, second).unwrap();
    assert!(matches!(order, 1 | 2));
    assert_eq!(cmp(&mut k, 1, 1, second, first), Ok(3 - order));

    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(unshare(&mut k, CLONE_FILES), Ok(0));
    assert_eq!(syscall(&mut k, (57, 3), [dup, 0, 0, 0, 0, 0]), Ok(0));
    assert_eq!(cmp(&mut k, 2, 1, first, dup), Ok(0));
    assert_eq!(cmp(&mut k, 1, 2, first, dup), Err(9));
    assert_eq!(k.clone_process([CLONE_FILES | 17, 0, 0, 0, 0, 0]), Ok(3));
    assert_eq!(cmp(&mut k, 2, 3, first, first), Err(1));
    k.drain_tasks();
}

#[test]
fn only_the_caller_leaves_a_shared_table_and_its_next_thread_joins_it() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let original = k.task().fd_table;
    let (r, w) = k
        .files
        .pipe2(&mut k.tables[original], FileLimit::INITIAL, 0)
        .unwrap();
    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(unshare(&mut k, 0), Ok(0));
    assert_eq!(unshare(&mut k, CLONE_FILES | 1), Err(22));
    assert_eq!(unshare(&mut k, CLONE_FILES | (1usize << 32)), Err(22));
    assert_eq!(unshare(&mut k, CLONE_FILES | 0x200), Err(38));
    assert!(k.task().fd_table == original);
    assert_eq!(k.tables.refs(original), 2);
    assert_eq!(unshare(&mut k, CLONE_FILES), Ok(0));
    let private = k.task().fd_table;
    assert!(private != original);
    assert_eq!(k.tables.refs(original), 1);
    assert_eq!(unshare(&mut k, CLONE_FILES), Ok(0));
    assert!(k.task().fd_table == private);
    assert_eq!(fcntl(&mut k, r, 2, FD_CLOEXEC), Ok(0));
    assert_eq!(fcntl(&mut k, r, 4, O_NONBLOCK), Ok(0));
    assert_eq!(spawn(&mut k), Ok(3));
    switch_to(&mut k, 2);
    assert!(k.task().fd_table == private);
    assert_eq!(fcntl(&mut k, r, 1, 0), Ok(FD_CLOEXEC as usize));
    assert_eq!(syscall(&mut k, (57, 3), [w as usize, 0, 0, 0, 0, 0]), Ok(0));
    k.exit_thread(0);
    switch_to(&mut k, 1);
    assert_eq!(fcntl(&mut k, w, 1, 0), Err(9));
    k.exit_thread(0);
    switch_to(&mut k, 0);
    assert!(k.tables.get(private).is_none());
    assert_eq!(fcntl(&mut k, w, 1, 0), Ok(0));
    assert_eq!(fcntl(&mut k, r, 1, 0), Ok(0));
    assert_eq!(fcntl(&mut k, r, 3, 0), Ok(O_NONBLOCK as usize));
    k.assert_task_ownership();
    k.drain_tasks();
}

#[test]
fn clone_and_clone3_can_copy_descriptors_while_sharing_the_process_and_vm() {
    for modern in [false, true] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let original = k.task().fd_table;
        let (r, w) = k
            .files
            .pipe2(&mut k.tables[original], FileLimit::INITIAL, 0)
            .unwrap();
        assert_eq!(fcntl(&mut k, r, 2, FD_CLOEXEC), Ok(0));
        let flags = THREAD_FLAGS & !CLONE_FILES;
        let tls = USER + 128;
        if modern {
            let at = USER + 512;
            for (index, value) in [flags, 0, CTID, PTID, 0, USER, 4096, tls]
                .into_iter()
                .enumerate()
            {
                k.copyout(at + 8 * index, &value.to_le_bytes()).unwrap();
            }
            assert_eq!(syscall(&mut k, (435, 435), [at, 64, 0, 0, 0, 0]), Ok(2));
        } else {
            #[cfg(keruba_x86)]
            let args = [flags, TOP, PTID, CTID, tls, 0];
            #[cfg(not(keruba_x86))]
            let args = [flags, TOP, PTID, tls, CTID, 0];
            assert_eq!(syscall(&mut k, (220, 56), args), Ok(2));
        }
        assert_eq!(word(&k, PTID), 2);
        let leader = &k.tasks[0];
        let worker = &k.tasks[1];
        assert!(leader.group == worker.group && leader.mm == worker.mm);
        assert!(worker.fd_table != original);
        assert_eq!(k.spaces.refs(leader.mm), 2);
        assert_eq!(k.tables.refs(original), 1);
        let private = worker.fd_table;
        switch_to(&mut k, 1);
        assert_eq!(fcntl(&mut k, r, 1, 0), Ok(FD_CLOEXEC as usize));
        assert_eq!(fcntl(&mut k, r, 2, 0), Ok(0));
        assert_eq!(fcntl(&mut k, w, 4, O_NONBLOCK), Ok(0));
        k.exit_thread(0);
        switch_to(&mut k, 0);
        assert!(k.tables.get(private).is_none());
        assert_eq!(fcntl(&mut k, r, 1, 0), Ok(FD_CLOEXEC as usize));
        assert_eq!(fcntl(&mut k, w, 3, 0), Ok((O_NONBLOCK | 1) as usize));
        k.assert_task_ownership();
        k.drain_tasks();
    }
}

#[test]
fn failed_table_reservation_changes_no_owner_and_publishes_no_tid() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let original = k.task().fd_table;
    k.files
        .pipe2(&mut k.tables[original], FileLimit::INITIAL, 0)
        .unwrap();
    assert_eq!(spawn(&mut k), Ok(2));
    let mut held = [Key::NONE; crate::TASKS - 1];
    for key in &mut held {
        *key = k.tables.put(k.tables.vacant().unwrap(), Fds::new());
    }
    assert_eq!(unshare(&mut k, CLONE_FILES), Err(11));
    assert!(k.task().fd_table == original);
    let args = [
        (THREAD_FLAGS | CHILD_SETTID) & !CLONE_FILES,
        TOP,
        PTID,
        USER + 128,
        CTID,
        0,
    ];
    assert_eq!(k.clone_process(args), Err(11));
    assert_eq!(word(&k, PTID), 2);
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(k.next_pid, 3);
    assert_eq!(k.process().members.count(), 2);
    assert_eq!(k.spaces.refs(k.task().mm), 2);
    assert_eq!(k.tables.refs(original), 2);
    for key in held {
        assert!(k.tables.release(key).is_some());
    }
    k.assert_task_ownership();
    assert_eq!(k.clone_process(args), Ok(3));
    assert_eq!(word(&k, PTID), 3);
    assert_eq!(word(&k, CTID), 3);
    k.drain_tasks();
}
