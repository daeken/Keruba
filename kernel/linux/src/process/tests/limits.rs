//! Exercise both native syscall dispatchers with a real process table.
use super::*;
use keruba_linux::layout::PAGE;

const STACK: usize = 3;
const SIZE: usize = exec::STACK_SIZE;
const PAIR: usize = USER + 256;

fn store(k: &mut Kernel<'_>, soft: usize, hard: usize) {
    k.copyout(PAIR, &soft.to_le_bytes()).unwrap();
    k.copyout(PAIR + 8, &hard.to_le_bytes()).unwrap();
}

fn load(k: &Kernel<'_>, at: usize) -> (usize, usize) {
    let read = |p| {
        let mut buf = [0u8; 8];
        assert_eq!(k.copyin(p, &mut buf), Ok(()), "limit read at {p:#x}");
        usize::from_le_bytes(buf)
    };
    (read(at), read(at + 8))
}

fn limit(k: &mut Kernel<'_>, pid: usize, set: usize, get: usize) -> Result<usize> {
    syscall(k, (261, 302), [pid, STACK, set, get, 0, 0])
}

fn stack(k: &mut Kernel<'_>, pid: usize) -> (usize, usize) {
    assert_eq!(limit(k, pid, 0, PAIR), Ok(0));
    load(k, PAIR)
}

#[test]
fn stack_is_shared_by_tid_and_copied_by_fork_and_vfork() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    store(&mut k, SIZE / 2, SIZE);
    assert_eq!(limit(&mut k, 2, PAIR, PAIR), Ok(0));
    assert_eq!(load(&k, PAIR), (SIZE, SIZE));
    switch_to(&mut k, 1);
    assert_eq!(stack(&mut k, 0), (SIZE / 2, SIZE));
    assert_eq!(fork(&mut k), Ok(3));
    assert_eq!(k.clone_process([VM | VFORK | 17, 0, 0, 0, 0, 0]), Ok(4));
    switch_to(&mut k, 3);
    assert_eq!(stack(&mut k, 0), (SIZE / 2, SIZE));
    store(&mut k, 0, 0);
    assert_eq!(limit(&mut k, 0, PAIR, 0), Ok(0));
    assert_eq!(stack(&mut k, 0), (0, 0));
    k.exit_current(0);
    switch_to(&mut k, 1);
    assert_eq!(stack(&mut k, 1), (SIZE / 2, SIZE));
    store(&mut k, 256, SIZE);
    assert_eq!(
        syscall(&mut k, (164, 160), [STACK, PAIR, 0, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(stack(&mut k, 3), (SIZE / 2, SIZE));
    switch_to(&mut k, 0);
    assert_eq!(syscall(&mut k, (163, 97), [STACK, PAIR, 0, 0, 0, 0]), Ok(0));
    assert_eq!(load(&k, PAIR), (256, SIZE));
    k.drain_tasks();
}

#[test]
fn old_value_copy_fault_follows_the_update_but_bad_input_never_commits() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    store(&mut k, 1234, 5678);
    assert_eq!(limit(&mut k, 0, PAIR, TOP - 1), Err(14));
    assert_eq!(limit(&mut k, 0, TOP - 1, PAIR), Err(14));
    assert_eq!(limit(&mut k, 77, PAIR, 0), Err(3));
    assert_eq!(stack(&mut k, 0), (1234, 5678));
    for (soft, hard, err) in [(2, 1, 22), (1, SIZE + 1, 1), (usize::MAX, usize::MAX, 1)] {
        store(&mut k, soft, hard);
        assert_eq!(limit(&mut k, 0, PAIR, 0), Err(err));
    }
    assert_eq!(stack(&mut k, 0), (1234, 5678));
    let caps = k.task().caps;
    k.task_mut().caps.effective = 0;
    store(&mut k, 1234, 5679);
    assert_eq!(limit(&mut k, 0, PAIR, 0), Err(1));
    store(&mut k, 5678, 5678);
    assert_eq!(limit(&mut k, 0, PAIR, 0), Ok(0));
    k.task_mut().caps = caps;
    store(&mut k, SIZE, SIZE);
    assert_eq!(limit(&mut k, 0, PAIR, 0), Ok(0));
    assert_eq!(stack(&mut k, 0), (SIZE, SIZE));
    k.drain_tasks();
}

#[test]
fn data_has_no_separate_quota_and_rejects_a_finite_limit() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let call = |k: &mut Kernel<'_>, set| syscall(k, (261, 302), [0, 2, set, PAIR, 0, 0]);
    assert_eq!(call(&mut k, 0), Ok(0));
    assert_eq!(load(&k, PAIR), (usize::MAX, usize::MAX));
    assert_eq!(call(&mut k, PAIR), Ok(0));
    store(&mut k, 0, usize::MAX);
    assert_eq!(call(&mut k, PAIR), Err(1));
    assert_eq!(call(&mut k, 0), Ok(0));
    assert_eq!(load(&k, PAIR), (usize::MAX, usize::MAX));
    k.drain_tasks();
}

#[test]
fn worker_exec_sizes_only_the_next_stack_and_failed_load_preserves_siblings() {
    for size in [PAGE, PAGE + 1, 10 * PAGE, 11 * PAGE, SIZE] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        install_next_image(&mut k);
        assert_eq!(spawn(&mut k), Ok(2));
        switch_to(&mut k, 1);
        let mm = k.task().mm;
        k.copyout(USER, b"/next\0").unwrap();
        for small in [0, 255] {
            store(&mut k, small, SIZE);
            assert_eq!(limit(&mut k, 0, PAIR, 0), Ok(0));
            assert_eq!(syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]), Err(7));
            assert_eq!(k.current, 1);
            assert_eq!(k.tasks[0].state, State::Live);
            assert_eq!(k.spaces.refs(mm), 2);
            assert_eq!(stack(&mut k, 1), (small, SIZE));
            k.assert_task_ownership();
        }
        // A small stack fits the vectors alone. Two copies of the same
        // argument overflow it even though each string fits individually.
        let args = USER + 512;
        let name = USER + 1024;
        k.copyout(name, &[b'x'; 2048]).unwrap();
        k.copyout(name + 2048, &[0]).unwrap();
        for (n, ptr) in [name, name, 0].iter().enumerate() {
            k.copyout(args + n * 8, &ptr.to_le_bytes()).unwrap();
        }
        store(&mut k, PAGE, SIZE);
        assert_eq!(limit(&mut k, 0, PAIR, 0), Ok(0));
        assert_eq!(syscall(&mut k, (221, 59), [USER, args, 0, 0, 0, 0]), Err(7));
        assert_eq!(k.spaces.refs(mm), 2);
        assert_eq!(k.tasks[0].state, State::Live);
        store(&mut k, size, SIZE);
        assert_eq!(limit(&mut k, 0, PAIR, 0), Ok(0));
        assert_eq!(
            syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
            Err(RESUME)
        );
        assert_eq!(k.current, 0);
        assert_eq!(k.task().tid, 1);
        assert_eq!(k.tasks[1].state, State::Free);
        // The next entry from the scheduler activates the replacement root.
        switch_to(&mut k, 0);
        let bottom = exec::STACK_TOP - size.next_multiple_of(PAGE);
        assert!(k.memory.mapped(k.space(), bottom));
        assert!(!k.memory.mapped(k.space(), bottom - 1));
        assert_eq!(load(&k, k.task().ctx().regs.sp).0, 1);
        assert_eq!(limit(&mut k, 0, 0, bottom), Ok(0));
        assert_eq!(load(&k, bottom), (size, SIZE));
        k.copyout(bottom, &[0; 16]).unwrap();
        assert_eq!(limit(&mut k, 0, bottom, 0), Ok(0));
        assert!(k.memory.mapped(k.space(), bottom));
        assert_eq!(load(&k, k.task().ctx().regs.sp).0, 1);
        k.drain_tasks();
    }
}

fn nofile(k: &mut Kernel<'_>, pid: usize, set: usize) -> Result<(usize, usize)> {
    syscall(k, (261, 302), [pid, 7, set, PAIR, 0, 0])?;
    Ok(load(k, PAIR))
}

fn split_table(k: &mut Kernel<'_>) {
    let old = k.task().fd_table;
    let limit = k.process().nofile;
    let fd = k
        .files
        .install(
            &mut k.tables[old],
            limit,
            keruba_linux::fd::Target::Console,
            2,
            false,
        )
        .unwrap();
    assert_eq!(
        syscall(k, (436, 436), [fd as usize, u32::MAX as usize, 2, 0, 0, 0]),
        Ok(0)
    );
    assert!(k.task().fd_table != old);
    assert_eq!(k.files.getfd(k.fds(), fd), Err(9));
    assert_eq!(k.files.getfd(&k.tables[old], fd), Ok(0));
}

#[test]
fn split_tables_share_one_process_limit_and_fork_copies_it() {
    const FCNTL: (usize, usize) = (25, 72);
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let initial = nofile(&mut k, 0, 0).unwrap();
    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    split_table(&mut k);
    let split = k.task().fd_table;
    store(&mut k, 0, initial.1);
    assert_eq!(nofile(&mut k, 2, PAIR), Ok(initial));
    assert_eq!(syscall(&mut k, (59, 293), [USER, 0, 0, 0, 0, 0]), Err(24));
    switch_to(&mut k, 0);
    assert_eq!(nofile(&mut k, 1, 0), Ok((0, initial.1)));
    assert_eq!(syscall(&mut k, (59, 293), [USER, 0, 0, 0, 0, 0]), Err(24));
    assert_eq!(syscall(&mut k, (73, 271), [USER, 1, 0, 0, 0, 0]), Err(22));
    store(&mut k, 9, initial.1);
    assert_eq!(nofile(&mut k, 0, PAIR), Ok((0, initial.1)));
    assert_eq!(fork(&mut k), Ok(3));

    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (19, 290), [0; 6]), Ok(0));
    assert_eq!(syscall(&mut k, FCNTL, [0, 0, 8, 0, 0, 0]), Ok(8));
    store(&mut k, 5, initial.1);
    assert_eq!(nofile(&mut k, 2, PAIR), Ok((9, initial.1)));
    assert_eq!(syscall(&mut k, FCNTL, [8, 1, 0, 0, 0, 0]), Ok(0));
    assert_eq!(syscall(&mut k, FCNTL, [0, 0, 8, 0, 0, 0]), Err(22));

    switch_to(&mut k, 2);
    assert_eq!(nofile(&mut k, 0, 0), Ok((9, initial.1)));
    assert_eq!(syscall(&mut k, FCNTL, [0, 0, 8, 0, 0, 0]), Ok(8));

    switch_to(&mut k, 1);
    k.exit_thread(0);
    switch_to(&mut k, 0);
    assert!(k.tables.get(split).is_none());
    assert_eq!(nofile(&mut k, 0, 0), Ok((5, initial.1)));
    k.assert_task_ownership();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn split_table_can_close_before_or_after_the_leader() {
    for leader_first in [false, true] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        let initial = nofile(&mut k, 0, 0).unwrap();
        assert_eq!(fork(&mut k), Ok(2));
        switch_to(&mut k, 1);
        assert_eq!(spawn(&mut k), Ok(3));
        switch_to(&mut k, 2);
        split_table(&mut k);
        let split = k.tasks[2].fd_table;
        let original = k.tasks[1].fd_table;
        let (first, last) = if leader_first { (1, 2) } else { (2, 1) };
        switch_to(&mut k, first);
        k.exit_thread(0);
        switch_to(&mut k, last);
        assert!(
            k.tables
                .get(if leader_first { original } else { split })
                .is_none()
        );
        k.assert_task_ownership();
        store(&mut k, 7, initial.1);
        assert_eq!(nofile(&mut k, 2, PAIR), Ok(initial));
        assert_eq!(k.process().nofile.soft(), 7);
        k.exit_current(0);
        switch_to(&mut k, 0);
        assert!(k.tables.get(original).is_none() && k.tables.get(split).is_none());
        k.assert_task_ownership();
        assert_eq!(nofile(&mut k, 2, 0), Ok((7, initial.1)));
        assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
        assert_eq!(nofile(&mut k, 2, 0), Err(3));
        assert_eq!(nofile(&mut k, 0, 0), Ok(initial));
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }
}

#[test]
fn nofile_survives_leader_exit_and_table_reuse_until_wait_reaps_the_process() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let initial = nofile(&mut k, 0, 0).unwrap();
    assert_eq!(fork(&mut k), Ok(2));
    switch_to(&mut k, 1);
    let first = k.task().fd_table;
    assert_eq!(spawn(&mut k), Ok(3));
    k.exit_thread(0);
    switch_to(&mut k, 2);
    assert!(k.task().fd_table == first);
    store(&mut k, 7, initial.1);
    assert_eq!(nofile(&mut k, 2, PAIR), Ok(initial));
    assert_eq!(nofile(&mut k, 3, 0), Ok((7, initial.1)));
    assert_eq!(k.process().nofile.soft(), 7);
    k.exit_current(0);
    switch_to(&mut k, 0);
    assert!(k.tables.get(first).is_none());
    k.assert_task_ownership();
    assert_eq!(nofile(&mut k, 3, 0), Err(3));
    assert_eq!(fork(&mut k), Ok(4));
    let reused = k.tasks[2].fd_table;
    assert_eq!(first.identity().0, reused.identity().0);
    assert!(first != reused);
    store(&mut k, 4, 5);
    assert_eq!(nofile(&mut k, 2, PAIR), Ok((7, initial.1)));
    assert_eq!(nofile(&mut k, 2, 0), Ok((4, 5)));
    assert_eq!(nofile(&mut k, 4, 0), Ok(initial));
    assert_eq!(nofile(&mut k, 0, 0), Ok(initial));
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    assert_eq!(nofile(&mut k, 2, 0), Err(3));
    assert_eq!(fork(&mut k), Ok(5));
    assert_eq!(nofile(&mut k, 5, 0), Ok(initial));
    k.drain_tasks();
}

#[test]
fn split_worker_exec_keeps_its_own_table_and_the_process_limit() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    install_next_image(&mut k);
    let initial = nofile(&mut k, 0, 0).unwrap();
    let old = k.task().fd_table;
    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    split_table(&mut k);
    let kept = k.task().fd_table;
    store(&mut k, 8, initial.1);
    assert_eq!(nofile(&mut k, 1, PAIR), Ok(initial));
    store(&mut k, 9, 3);
    assert_eq!(nofile(&mut k, 2, PAIR), Err(22));
    assert_eq!(nofile(&mut k, 0, 0), Ok((8, initial.1)));
    k.copyout(USER, b"/next\0").unwrap();
    assert_eq!(
        syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
        Err(RESUME)
    );
    assert_eq!((k.current, k.task().tid), (0, 1));
    assert!(k.tables.get(old).is_none());
    assert!(k.task().fd_table == kept);
    assert_eq!(k.process().nofile.soft(), 8);
    k.assert_task_ownership();
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}
