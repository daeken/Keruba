use super::*;
use crate::test_support::{USER, kernel, syscall};

mod anonymous;
mod files;
mod heap;
mod limits;
mod shared_vm;
mod siblings;

#[test]
fn vfork_shares_memory_until_exit_but_uses_a_separate_fd_table_and_registers() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let vm = k.task().mm;
    let fds = k.task().fd_table;
    k.task_mut().ctx_mut().regs.tls = 77;
    k.copyout(USER, b"old").unwrap();
    assert_eq!(
        k.clone_process([VM | VFORK | SETTLS | 17, 0, 0, 123, 0, 0]),
        Ok(2)
    );
    assert_eq!(k.task().state, State::Vfork);
    assert_eq!(k.spaces.refs(vm), 2);
    assert_eq!(k.task().ctx().regs.tls, 77);
    k.current = 1;
    assert!(k.task().mm == vm && k.task().fd_table != fds);
    assert_eq!(k.task().ctx().regs.tls, 123);
    k.copyout(USER, b"new").unwrap();
    k.exit_current(0);
    assert_eq!(k.spaces.refs(vm), 1);
    k.current = 0;
    assert_eq!(k.task().state, State::Live);
    let mut bytes = [0; 3];
    k.copyin(USER, &mut bytes).unwrap();
    assert_eq!(&bytes, b"new");
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn fork_is_a_snapshot_even_when_slots_are_recycled() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.copyout(USER, b"A").unwrap();
    let mut last = crate::resources::Key::NONE;
    for pid in 2..8 {
        assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(pid));
        assert!(k.tasks[1].mm != last && k.tasks[1].mm != k.tasks[0].mm);
        last = k.tasks[1].mm;
        k.current = 1;
        k.memory.activate(k.spaces[last].space());
        k.copyout(USER, b"B").unwrap();
        k.exit_current(0);
        assert!(k.spaces.get(last).is_none());
        k.current = 0;
        k.memory.activate(k.spaces[k.task().mm].space());
        let mut byte = [0];
        k.copyin(USER, &mut byte).unwrap();
        assert_eq!(&byte, b"A");
        assert_eq!(k.process_call(260, [pid, 0, 0, 0, 0, 0]), Ok(pid));
    }
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

const TOP: usize = USER + 4096;
const THREAD_FLAGS: usize = 0x3d0f00;
const PTID: usize = USER + 64;
const CTID: usize = USER + 68;

fn spawn(k: &mut Kernel<'_>) -> Result<usize> {
    k.clone_process([THREAD_FLAGS, TOP, PTID, USER + 128, CTID, 0])
}

fn word(k: &Kernel<'_>, address: usize) -> i32 {
    let mut bytes = [0; 4];
    k.copyin(address, &mut bytes).unwrap();
    i32::from_le_bytes(bytes)
}

#[test]
fn clone3_publishes_one_thread_only_after_all_checks() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let mut args = [0usize; 11];
    let address = USER + 512;
    let store = |k: &mut Kernel<'_>, fields: &[usize]| {
        for (index, field) in fields.iter().enumerate() {
            k.copyout(address + index * 8, &field.to_le_bytes())
                .unwrap();
        }
    };
    let call = |k: &mut Kernel<'_>| k.process_call(435, [address, 88, 0, 0, 0, 0]);
    args[0] = THREAD_FLAGS | CHILD_SETTID;
    args[3] = PTID;
    args[2] = TOP;
    args[5] = USER;
    args[6] = 4096;
    args[7] = USER + 256;
    store(&mut k, &args);
    assert_eq!(call(&mut k), Err(14));
    assert_eq!(word(&k, PTID), 0);
    assert_eq!(k.process().members.count(), 1);
    assert_eq!(k.spaces.refs(k.task().mm), 1);
    assert_eq!(k.tables.refs(k.task().fd_table), 1);
    assert_eq!(k.next_pid, 2);
    args[2] = CTID;
    args[6] = usize::MAX;
    store(&mut k, &args);
    assert_eq!(call(&mut k), Err(22));
    args[6] = 4096;
    store(&mut k, &args);
    assert_eq!(call(&mut k), Ok(2));
    assert_eq!(word(&k, PTID), 2);
    assert_eq!(word(&k, CTID), 2);
    assert_eq!(k.process().members.count(), 2);
    k.current = 1;
    assert_eq!(k.task().ctx().regs.sp, TOP);
    assert_eq!(k.task().ctx().regs.tls, USER + 256);
    assert_eq!(k.process_call(172, [0; 6]), Ok(1));
    assert_eq!(k.process_call(178, [0; 6]), Ok(2));
    assert_eq!(k.process_call(96, [CTID, 0, 0, 0, 0, 0]), Ok(2));
    k.exit_thread(0);
    k.current = 0;
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(k.process_call(260, [usize::MAX, 0, 1, 0, 0, 0]), Err(10));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn recycled_tids_cannot_receive_a_signal_or_leak_process_references() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    for id in 2..130 {
        assert_eq!(spawn(&mut k), Ok(id));
        assert_eq!(
            k.signal_call(131, [1, id - 1, 0, 0, 0, 0]),
            if id == 2 { Ok(0) } else { Err(3) }
        );
        assert_eq!(k.signal_call(131, [id, id, 10, 0, 0, 0]), Err(3));
        assert_eq!(k.signal_call(131, [1, id, 10, 0, 0, 0]), Ok(0));
        assert_eq!(k.tasks[0].signals.pending(), 0);
        assert_eq!(k.tasks[1].signals.pending(), 1 << 9);
        k.current = 1;
        assert_eq!(k.process_call(93, [0; 6]), Err(RESUME));
        k.current = 0;
        k.assert_task_ownership();
        assert_eq!(k.process().members.count(), 1);
        assert_eq!(k.spaces.refs(k.task().mm), 1);
        assert_eq!(k.tables.refs(k.task().fd_table), 1);
        assert!(k.tasks[1].pending.futex.is_none());
        assert_eq!(k.tasks[1].state, State::Free);
    }
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn shutdown_drains_waits_and_shared_tables_even_after_leader_exit() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let dir = k.fs.mkdir(vfs::ROOT, b"proc", 0o555, 0).unwrap();
    k.fs.mount_proc(dir).unwrap();
    k.fs.publish_task(0, 1);
    let fds = k.task().fd_table;
    let mm = k.task().mm;
    k.files.pipe2(&mut k.tables[fds], 0).unwrap();
    syscall(&mut k, (19, 290), [0; 6]).unwrap(); // eventfd2
    syscall(&mut k, (20, 291), [0; 6]).unwrap(); // epoll_create1

    assert_eq!(fork(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(spawn(&mut k), Ok(3));
    k.exit_thread(1 << 8);
    assert_eq!(k.tasks[1].state, State::LeaderExited(1 << 8));
    switch_to(&mut k, 2);
    let args = [USER + 256, 0, 0, 0, 0, 0];
    assert_eq!(syscall(&mut k, (98, 202), args), Err(RETRY));
    let pending = &mut k.task_mut().pending;
    pending.park(crate::Call {
        num: if cfg!(keruba_x86) { 202 } else { 98 },
        args,
    });
    pending.deadline = Some(u64::MAX);
    assert!(pending.futex.is_some());
    assert!(k.fs.lookup(dir, b"2/task/3", true).is_ok());

    switch_to(&mut k, 0);
    assert_eq!(fork(&mut k), Ok(4));
    switch_to(&mut k, 3);
    k.exit_current(0);
    assert_eq!(k.tasks[3].state, State::Zombie(0));
    switch_to(&mut k, 0);
    assert_eq!(spawn(&mut k), Ok(5));
    k.tasks[4].state = State::Stopped;
    k.tasks[4].pending.saved_mask = Some(1);
    assert_eq!(k.clone_process([VM | VFORK | 17, 0, 0, 0, 0, 0]), Ok(6));
    assert_eq!(k.tasks[0].state, State::Vfork);
    assert_eq!(k.spaces.refs(mm), 3);
    assert_eq!(k.tables.refs(fds), 2);

    k.memory.park();
    k.drain_tasks();
    assert!(k.spaces.get(mm).is_none() && k.tables.get(fds).is_none());
    assert!(k.tasks.iter().all(|t| t.state == State::Free));
    for name in [b"1", b"2", b"3", b"4", b"5", b"6"] {
        assert_eq!(k.fs.lookup(dir, name, true), Err(2));
    }
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
#[should_panic(expected = "resource owner mismatch")]
fn shutdown_rejects_an_extra_vm_reference() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.spaces.share(k.task().mm);
    k.drain_tasks();
}

#[test]
#[should_panic(expected = "resource owner mismatch")]
fn shutdown_rejects_an_extra_table_reference() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.tables.share(k.task().fd_table);
    k.drain_tasks();
}

#[test]
#[should_panic(expected = "wrong live thread slots")]
fn shutdown_rejects_wrong_live_thread_slots_even_at_the_right_count() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    let wrong = k.process().members.retire(1).unwrap().join(2).unwrap();
    assert_eq!(wrong.count(), k.process().members.count());
    k.process_mut().members = wrong;
    k.drain_tasks();
}

#[test]
#[should_panic(expected = "open description after task drain")]
fn shutdown_rejects_orphaned_pipe_descriptions() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.files.pipe2(&mut crate::Fds::new(), 0).unwrap();
    k.drain_tasks();
}

#[test]
fn leader_exit_defers_parent_notification_and_usage_until_final_wait() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(2));
    k.current = 1;
    k.memory.activate(k.spaces[k.task().mm].space());
    assert_eq!(spawn(&mut k), Ok(3));
    k.tasks[1].usage.charge_user(0, 1_250_000);
    k.tasks[2].usage.charge_user(0, 2_500_000);
    k.exit_thread(37 << 8);
    assert_eq!(k.tasks[1].state, State::LeaderExited(37 << 8));
    let child = k.tasks[1].group;
    assert!(k.processes[child].members.sole(2));
    k.assert_task_ownership();
    k.current = 0;
    k.memory.activate(k.spaces[k.task().mm].space());
    assert_eq!(k.process_call(260, [2, 0, 1, 0, 0, 0]), Ok(0));
    k.current = 2;
    k.memory.activate(k.spaces[k.task().mm].space());
    assert_eq!(k.process_usage(k.task().group).cpu_time_ns(), 3_750_000);
    assert_eq!(k.process_call(165, [1, USER, 0, 0, 0, 0]), Ok(0));
    assert_eq!(word(&k, USER + 8), 2500);
    assert_eq!(k.process_call(165, [0, USER, 0, 0, 0, 0]), Ok(0));
    assert_eq!(word(&k, USER + 8), 3750);
    k.exit_thread(0);
    assert!(k.processes[child].members.is_empty());
    k.assert_task_ownership();
    k.current = 0;
    k.memory.activate(k.spaces[k.task().mm].space());
    assert_eq!(k.process_call(95, [1, 2, USER, 0x1000004, 0, 0]), Ok(0)); // WNOWAIT|WEXITED
    assert_eq!(k.process().children.cpu_time_ns(), 0);
    assert_eq!(k.process_call(260, [2, USER, 0, TOP - 1, 0, 0]), Err(14));
    assert_eq!(k.process().children.cpu_time_ns(), 0);
    assert_eq!(k.process_call(260, [2, USER, 0, USER + 32, 0, 0]), Ok(2));
    assert!(!k.processes.contains(child));
    assert_eq!(word(&k, USER), 37 << 8);
    assert_eq!(word(&k, USER + 40), 3750);
    assert_eq!(k.process_call(165, [usize::MAX, USER, 0, 0, 0, 0]), Ok(0));
    assert_eq!(word(&k, USER + 8), 3750);
    assert_eq!(k.process_call(260, [2, 0, 0, 0, 0, 0]), Err(10));
    assert_eq!(k.process().children.cpu_time_ns(), 3_750_000);
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn failed_exec_preserves_siblings_and_successful_commit_cancels_waits() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    assert_eq!(k.futex([CTID, 0, 0, 0, 0, 0]), Err(RETRY));
    k.current = 1;
    k.copyout(USER, b"/missing\0").unwrap();
    assert_eq!(k.process_call(221, [USER, 0, 0, 0, 0, 0]), Err(2));
    assert_eq!(k.process().members.count(), 2);
    assert!(k.tasks[0].pending.futex.is_some());
    k.become_leader();
    assert_eq!(k.current, 0);
    assert_eq!(k.task().tid, 1);
    assert_eq!(k.process().members.count(), 1);
    assert_eq!(k.tasks[1].state, State::Free);
    assert_eq!(k.spaces.refs(k.task().mm), 1);
    assert_eq!(k.tables.refs(k.task().fd_table), 1);
    assert_eq!(k.futex([CTID, 1, 1, 0, 0, 0]), Ok(0));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn proc_exec_keeps_the_leader_and_retires_every_worker_view() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let dir = k.fs.mkdir(vfs::ROOT, b"proc", 0o555, 0).unwrap();
    k.fs.mount_proc(dir).unwrap();
    k.fs.publish_task(0, 1);
    assert_eq!(spawn(&mut k), Ok(2));
    assert_eq!(spawn(&mut k), Ok(3));
    k.current = 1;
    k.fs.set_caller(1);
    let alias = k.fs.lookup(dir, b"thread-self", false).unwrap();
    let leader = k.fs.lookup(dir, b"self/task/1", true).unwrap();
    let survivor = k.fs.lookup(dir, b"thread-self/comm", true).unwrap();
    let sibling = k.fs.lookup(dir, b"3/status", true).unwrap();
    assert_eq!(k.fs.readlink(alias).unwrap(), b"1/task/2");
    k.become_leader();
    assert_eq!(k.fs.readlink(alias).unwrap(), b"1/task/1");
    assert_eq!(k.fs.lookup(dir, b"thread-self", true), Ok(leader));
    assert_eq!(k.fs.lookup(dir, b"1/task/2", true), Err(2));
    assert_eq!(k.fs.lookup(dir, b"1/task/3", true), Err(2));
    assert_eq!(spawn(&mut k), Ok(4));
    assert_eq!(spawn(&mut k), Ok(5));
    assert_eq!(k.fs.info(survivor), Err(2));
    assert_eq!(k.fs.info(sibling), Err(2));
}

#[test]
fn proc_stat_distinguishes_group_ticks_and_wait_retires_the_last_view() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let dir = k.fs.mkdir(vfs::ROOT, b"proc", 0o555, 0).unwrap();
    k.fs.mount_proc(dir).unwrap();
    k.fs.publish_task(0, 1);
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(2));
    k.current = 1;
    k.memory.activate(k.spaces[k.task().mm].space());
    assert_eq!(spawn(&mut k), Ok(3));
    k.tasks[1].usage.charge_user(0, 25_000_000);
    k.tasks[2].usage.charge_user(0, 35_000_000);
    let leader = k.fs.lookup(dir, b"2/stat", true).unwrap();
    let member = k.fs.lookup(dir, b"2/task/2/stat", true).unwrap();
    let worker = k.fs.lookup(dir, b"2/task/3/stat", true).unwrap();
    let field = |k: &Kernel<'_>, node, number: usize| {
        let mut bytes = [0; 512];
        let info = k.fs.info(node).unwrap().unwrap();
        let n = k.read_proc(info, 0, &mut bytes).unwrap();
        // Field 3 follows PID and (comm). User ticks are 14 and thread count is 20.
        std::str::from_utf8(&bytes[..n])
            .unwrap()
            .rsplit_once(')')
            .unwrap()
            .1
            .split_whitespace()
            .nth(number - 3)
            .unwrap()
            .parse::<u64>()
            .unwrap()
    };
    assert_eq!(field(&k, leader, 14), 6);
    assert_eq!(field(&k, member, 14), 2);
    assert_eq!(field(&k, worker, 14), 3);
    assert_eq!(field(&k, leader, 20), 2);
    k.current = 2;
    k.exit_current(0);
    k.current = 0;
    k.memory.activate(k.spaces[k.task().mm].space());
    assert_eq!(k.fs.info(worker), Err(2));
    assert!(k.processes[k.tasks[1].group].members.is_empty());
    assert_eq!(field(&k, leader, 20), 1);
    assert_eq!(field(&k, leader, 14), 6);
    assert_eq!(k.process_call(260, [2, 0, 0, 0, 0, 0]), Ok(2));
    assert_eq!(k.fs.info(leader), Err(2));
    assert_eq!(k.fs.info(member), Err(2));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn exhausting_then_reusing_the_last_slot_preserves_identity_and_resources() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let vm = k.task().mm;
    let fd = k.task().fd_table;
    let slots = k.tasks.len();
    for tid in 2..=slots {
        assert_eq!(spawn(&mut k), Ok(tid));
    }
    k.copyout(PTID, &(-1_i32).to_le_bytes()).unwrap();
    assert_eq!(spawn(&mut k), Err(11));
    assert_eq!(word(&k, PTID), -1);
    assert!(k.process().members.matches(&[true; crate::TASKS]));
    assert_eq!(k.process().members.count(), slots);
    assert_eq!(k.spaces.refs(vm), slots);
    assert_eq!(k.tables.refs(fd), slots);
    k.current = slots - 1;
    k.exit_thread(0);
    k.current = 0;
    assert_eq!(spawn(&mut k), Ok(slots + 1));
    assert_eq!(word(&k, PTID), (slots + 1) as i32);
    k.retire_siblings();
    assert_eq!(k.process().members.count(), 1);
    assert_eq!(k.spaces.refs(vm), 1);
    assert_eq!(k.tables.refs(fd), 1);
    assert!(k.tasks[1..].iter().all(|t| t.state == State::Free));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn process_cpu_clock_keeps_departed_usage_and_thread_clock_is_local() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let clock = |k: &mut Kernel<'_>, id| {
        let args = [id, USER, 0, 0, 0, 0];
        assert_eq!(crate::test_support::syscall(k, (113, 228), args), Ok(0));
        assert_eq!(word(k, USER), 0);
        word(k, USER + 8)
    };
    k.task_mut().usage.charge_user(0, 200);
    assert_eq!(spawn(&mut k), Ok(2));
    k.current = 1;
    assert_eq!(clock(&mut k, 3), 0);
    k.task_mut().usage.charge_user(500, 800);
    k.task_mut().usage.charge_kernel(memory::nanos() - 50);
    assert_eq!(clock(&mut k, 3), 350);
    assert_eq!(clock(&mut k, 2), 550);
    k.exit_thread(0);
    k.current = 0;
    assert_eq!(clock(&mut k, 3), 200);
    assert_eq!(clock(&mut k, 2), 550);
    assert_eq!(k.process_call(165, [2, USER, 0, 0, 0, 0]), Err(22));
    assert_eq!(k.process_call(165, [0, TOP - 1, 0, 0, 0, 0]), Err(14));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

fn switch_to(k: &mut Kernel<'_>, slot: usize) {
    k.current = slot;
    k.memory.activate(k.spaces[k.task().mm].space());
}

const WNOHANG: usize = 1;
const WNOTHREAD: usize = 0x2000_0000;
const CHILD_SIGNAL: u64 = 1 << (SIGCHLD - 1);

fn fork(k: &mut Kernel<'_>) -> Result<usize> {
    syscall(k, (220, 57), [SIGCHLD as usize, 0, 0, 0, 0, 0])
}

fn wait4(k: &mut Kernel<'_>, pid: usize, out: usize, flags: usize) -> Result<usize> {
    syscall(k, (260, 61), [pid, out, flags, 0, 0, 0])
}

#[test]
fn zombie_is_reported_to_init_after_its_adopting_process_exits() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.copyout(USER, &CHILD_SIGNAL.to_le_bytes()).unwrap();
    assert_eq!(syscall(&mut k, (135, 14), [0, USER, 0, 8, 0, 0]), Ok(0));
    assert_eq!(fork(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(spawn(&mut k), Ok(3));
    switch_to(&mut k, 2);
    assert_eq!(fork(&mut k), Ok(4));
    switch_to(&mut k, 3);
    assert_eq!(syscall(&mut k, (93, 60), [37, 0, 0, 0, 0, 0]), Err(RESUME));

    switch_to(&mut k, 2);
    assert_eq!(
        k.take_matching_signal(CHILD_SIGNAL),
        Some(SignalInfo::child(1, 4, 0, 37))
    );
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(RESUME));
    switch_to(&mut k, 1);
    assert!(k.take_matching_signal(CHILD_SIGNAL).is_none());
    assert_eq!(k.processes[k.tasks[3].group].parent_tid, 2);
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(RESUME));

    switch_to(&mut k, 0);
    assert_eq!(
        k.take_matching_signal(CHILD_SIGNAL),
        Some(SignalInfo::child(1, 4, 0, 37))
    );
    assert_eq!(wait4(&mut k, 4, USER, WNOTHREAD), Ok(4));
    assert_eq!(word(&k, USER), 37 << 8);
    assert_eq!(wait4(&mut k, 2, USER, WNOTHREAD), Ok(2));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn adopted_zombie_obeys_init_sigchld_disposition_and_releases_slot() {
    for (handler, flags, notify) in [(SIG_IGN, 0, false), (0, SA_NOCLDWAIT, true)] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        k.copyout(USER, &CHILD_SIGNAL.to_le_bytes()).unwrap();
        assert_eq!(syscall(&mut k, (135, 14), [0, USER, 0, 8, 0, 0]), Ok(0));
        assert_eq!(fork(&mut k), Ok(2));
        switch_to(&mut k, 1);
        assert_eq!(spawn(&mut k), Ok(3));
        switch_to(&mut k, 2);
        assert_eq!(fork(&mut k), Ok(4));
        switch_to(&mut k, 3);
        let orphan = k.task().group;
        assert_eq!(syscall(&mut k, (93, 60), [37, 0, 0, 0, 0, 0]), Err(RESUME));

        switch_to(&mut k, 0);
        k.copyout(USER, &handler.to_le_bytes()).unwrap();
        k.copyout(USER + 8, &flags.to_le_bytes()).unwrap();
        assert_eq!(
            syscall(&mut k, (134, 13), [SIGCHLD as usize, USER, 0, 8, 0, 0]),
            Ok(0)
        );
        switch_to(&mut k, 2);
        assert_eq!(syscall(&mut k, (94, 231), [0; 6]), Err(RESUME));

        switch_to(&mut k, 0);
        assert_eq!(wait4(&mut k, 4, USER, WNOTHREAD | WNOHANG), Err(10));
        assert_eq!(wait4(&mut k, 2, USER, WNOTHREAD | WNOHANG), Err(10));
        assert_eq!(
            k.take_matching_signal(CHILD_SIGNAL),
            notify.then(|| SignalInfo::child(1, 4, 0, 37))
        );
        assert!(!k.processes.contains(orphan));
        assert_eq!(k.tasks[orphan.slot].state, State::Free);
        assert_eq!(fork(&mut k), Ok(5));
        assert_eq!(fork(&mut k), Ok(6));
        assert_eq!(fork(&mut k), Ok(7));
        assert_eq!(k.tasks[orphan.slot].tid, 7);
        assert!(!k.processes.contains(orphan));
        for slot in 1..=3 {
            switch_to(&mut k, slot);
            assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(RESUME));
        }
        switch_to(&mut k, 0);
        k.release_task(0);
        k.memory.assert_drained();
        k.fs.assert_drained();
    }
}

#[test]
fn thread_owned_wait_and_parent_death_follow_adoption_inside_the_process() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(3));
    let own = [3, USER, 0x2000_0001, 0, 0, 0]; // __WNOTHREAD | WNOHANG
    assert_eq!(k.process_call(260, own), Ok(0));
    switch_to(&mut k, 2);
    k.task_mut().parent_death_signal = 10;
    assert_eq!(k.process().parent_tid, 2);
    switch_to(&mut k, 0);
    assert_eq!(k.process_call(260, own), Err(10));
    assert_eq!(k.process_call(260, [3, USER, 1, 0, 0, 0]), Ok(0));
    switch_to(&mut k, 1);
    k.exit_thread(0);
    switch_to(&mut k, 2);
    assert_eq!(k.process().ppid, 1);
    assert_eq!(k.process().parent_tid, 1);
    assert_eq!(k.take_matching_signal(1 << 9).unwrap().signal, 10);
    k.exit_current(37 << 8);
    switch_to(&mut k, 0);
    assert_eq!(k.process_call(260, own), Ok(3));
    assert_eq!(word(&k, USER), 37 << 8);
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn exec_migrates_the_surviving_parents_children_without_reporting_its_death() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(3));
    k.tasks[2].parent_death_signal = 10;
    k.become_leader();
    assert_eq!(k.task().tid, 1);
    switch_to(&mut k, 2);
    assert_eq!(k.process().parent_tid, 1);
    assert!(k.take_matching_signal(1 << 9).is_none());
    k.exit_current(0);
    switch_to(&mut k, 0);
    assert_eq!(k.process_call(260, [3, USER, 0x2000_0001, 0, 0, 0]), Ok(3));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

fn install_next_image(k: &mut Kernel<'_>) {
    // The hosted test loads the image without running the fixture's code.
    let mut image = *include_bytes!("../../../m3-fixture-probe/fixture/fixture");
    let machine: u16 = if cfg!(keruba_x86) { 62 } else { 183 };
    image[18..20].copy_from_slice(&machine.to_le_bytes());
    k.fs.insert_newc(vfs::NewcEntry {
        path: b"next",
        data: &image,
        mode: vfs::S_IFREG | 0o755,
        uid: 0,
        gid: 0,
        major: 0,
        minor: 0,
    })
    .unwrap();
}

#[test]
fn sole_owner_exec_invalidates_the_saved_translation_binding() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    install_next_image(&mut k);
    k.copyout(USER, b"/next\0").unwrap();
    let before = k.task().choice(0).unwrap();
    assert_eq!(
        syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
        Err(RESUME)
    );
    let after = k.task().choice(0).unwrap();
    assert_eq!(before.owner, after.owner);
    assert_eq!(before.principal, after.principal);
    assert_ne!(before.root_generation, after.root_generation);
    assert!(before.admit(Some(after), 0).is_none());
    assert!(!k.memory.resident(before, k.space()));
    assert!(k.memory.can_enter(after, k.space(), 1));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn exec_after_leader_exit_moves_only_the_survivor_and_frees_its_old_slot() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    install_next_image(&mut k);
    assert_eq!(fork(&mut k), Ok(2));
    assert_eq!(fork(&mut k), Ok(3));
    let group = k.tasks[1].group;
    let other = k.tasks[2].group;
    switch_to(&mut k, 1);
    assert_eq!(spawn(&mut k), Ok(4));
    assert!(
        k.processes[group]
            .members
            .matches(&[false, true, false, true])
    );
    assert!(k.processes[other].members.sole(2));
    k.exit_thread(13 << 8);
    assert!(k.processes[group].members.sole(3));
    k.assert_task_ownership();

    switch_to(&mut k, 3);
    k.copyout(USER, b"/next\0").unwrap();
    assert_eq!(
        syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
        Err(RESUME)
    );
    assert_eq!((k.current, k.task().tid), (1, 2));
    assert_eq!(k.task().group, group);
    assert!(k.processes[group].members.sole(1));
    assert!(k.processes[other].members.sole(2));
    assert_eq!(k.tasks[3].state, State::Free);
    k.assert_task_ownership();

    switch_to(&mut k, 0);
    assert_eq!(fork(&mut k), Ok(5));
    assert_eq!(k.tasks[3].tid, 5);
    assert!(k.processes[k.tasks[3].group].members.sole(3));
    switch_to(&mut k, 1);
    k.exit_current(42 << 8);
    switch_to(&mut k, 0);
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    assert_eq!(word(&k, USER), 42 << 8);
    assert!(!k.processes.contains(group));
    assert!(k.processes[other].members.sole(2));
    k.drain_tasks();
}

#[test]
fn worker_exec_keeps_children_and_old_vfork_cannot_release_the_new_image() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    install_next_image(&mut k);
    let vfork = |k: &mut Kernel<'_>| syscall(k, (220, 58), [VM | VFORK | 17, 0, 0, 0, 0, 0]);
    let old_mm = k.task().mm;
    let parent_fds = k.task().fd_table;
    let path = USER + 256;
    k.copyout(path, b"/next\0").unwrap();
    assert_eq!(
        syscall(
            &mut k,
            (59, 293),
            [USER, keruba_linux::fd::O_CLOEXEC as usize, 0, 0, 0, 0]
        ),
        Ok(0)
    );
    let read_end = word(&k, USER);
    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    k.copyout(CTID, &2_i32.to_le_bytes()).unwrap();
    assert_eq!(fork(&mut k), Ok(3));
    switch_to(&mut k, 0);
    assert_eq!(vfork(&mut k), Ok(4));
    assert_eq!(k.task().state, State::Vfork);
    for slot in [2, 3] {
        switch_to(&mut k, slot);
        // PR_SET_PDEATHSIG, SIGUSR1.
        assert_eq!(syscall(&mut k, (167, 157), [1, 10, 0, 0, 0, 0]), Ok(0));
    }

    switch_to(&mut k, 1);
    assert_eq!(
        syscall(&mut k, (221, 59), [path, 0, 0, 0, 0, 0]),
        Err(RESUME)
    );
    assert_eq!(k.current, 0);
    assert_eq!(syscall(&mut k, (178, 186), [0; 6]), Ok(1));
    assert_eq!(k.task().ctx().regs.pc, 0x400078);
    assert_eq!(k.process().members.count(), 1);
    assert_eq!(k.process().exe.unwrap().bytes(), b"next");
    assert_eq!(k.tasks[1].state, State::Free);
    assert!(k.task().mm != old_mm);
    assert!(k.task().fd_table == parent_fds);
    assert_eq!(k.spaces.refs(old_mm), 1);
    assert!(matches!(k.fd_target(read_end), Err(9)));

    switch_to(&mut k, 2);
    assert_eq!(syscall(&mut k, (173, 110), [0; 6]), Ok(1));
    assert!(k.take_matching_signal(1 << 9).is_none());
    assert!(k.fd_target(read_end).is_ok());
    assert_eq!(syscall(&mut k, (93, 60), [3, 0, 0, 0, 0, 0]), Err(RESUME));
    switch_to(&mut k, 0);
    let status = k.task().ctx().regs.sp - 8;
    assert_eq!(wait4(&mut k, 3, status, WNOTHREAD), Ok(3));
    assert_eq!(word(&k, status), 3 << 8);
    assert_eq!(vfork(&mut k), Ok(5));
    assert_eq!(k.tasks[1].tid, 5);

    switch_to(&mut k, 3);
    assert_eq!(syscall(&mut k, (173, 110), [0; 6]), Ok(1));
    assert_eq!(k.take_matching_signal(1 << 9).unwrap().signal, 10);
    assert!(k.fd_target(read_end).is_ok());
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(syscall(&mut k, (93, 60), [4, 0, 0, 0, 0, 0]), Err(RESUME));
    assert!(k.spaces.get(old_mm).is_none());
    assert_eq!(k.tasks[0].state, State::Vfork);
    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (93, 60), [5, 0, 0, 0, 0, 0]), Err(RESUME));
    switch_to(&mut k, 0);
    assert_eq!(k.task().state, State::Live);
    assert_eq!(wait4(&mut k, 4, status, WNOTHREAD), Ok(4));
    assert_eq!(word(&k, status), 4 << 8);
    assert_eq!(wait4(&mut k, 5, status, WNOTHREAD), Ok(5));
    assert_eq!(word(&k, status), 5 << 8);
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn vfork_completion_cannot_release_a_job_control_stop() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(k.clone_process([VM | VFORK | 17, 0, 0, 0, 0, 0]), Ok(3));
    assert_eq!(k.task().state, State::Vfork);
    switch_to(&mut k, 0);
    k.send(1, SignalInfo::new(19, 0)).unwrap();
    k.deliver();
    assert_eq!(k.task().state, State::Stopped);
    assert_eq!(k.tasks[1].state, State::Vfork);
    switch_to(&mut k, 2);
    k.exit_current(0);
    assert_eq!(k.tasks[1].state, State::Stopped);
    k.send(1, SignalInfo::new(18, 0)).unwrap();
    assert_eq!(k.tasks[0].state, State::Live);
    assert_eq!(k.tasks[1].state, State::Live);
    switch_to(&mut k, 0);
    assert_eq!(k.process_call(260, [3, USER, 0, 0, 0, 0]), Ok(3));
    k.retire_siblings();
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn directed_fatal_signal_ends_vfork_wait_without_resuming_parent_userspace() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(k.clone_process([VM | VFORK | 17, 0, 0, 0, 0, 0]), Ok(3));
    switch_to(&mut k, 2);
    assert_eq!(k.signal_call(131, [2, 2, 9, 0, 0, 0]), Ok(0));
    assert_eq!(k.tasks[1].state, State::Live);
    switch_to(&mut k, 1);
    k.deliver();
    assert_eq!(k.task().state, State::Zombie(9));
    switch_to(&mut k, 0);
    assert_eq!(k.process_call(260, [2, USER, 0, 0, 0, 0]), Ok(2));
    assert_eq!(word(&k, USER), 9);
    // Recycling the parent's slot must not reconnect the orphan to it.
    assert_eq!(spawn(&mut k), Ok(4));
    switch_to(&mut k, 2);
    assert_eq!(k.process().ppid, 1);
    assert_eq!(k.spaces.refs(k.task().mm), 1);
    k.exit_current(0);
    switch_to(&mut k, 0);
    assert_eq!(k.process_call(260, [3, USER, 0, 0, 0, 0]), Ok(3));
    assert_eq!(k.tasks[1].tid, 4);
    k.retire_siblings();
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn kill_accepts_a_worker_tid_but_targets_its_process() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    for number in [155, 156] {
        assert_eq!(k.process_call(number, [2, 0, 0, 0, 0, 0]), Ok(1));
    }
    assert_eq!(k.signal_call(129, [2, 0, 0, 0, 0, 0]), Ok(0));
    assert_eq!(k.signal_call(129, [2, 10, 0, 0, 0, 0]), Ok(0));
    assert_eq!(k.tasks[1].signals.pending(), 0);
    assert_eq!(k.take_matching_signal(1 << 9).unwrap().signal, 10);
    k.retire_siblings();
    assert_eq!(k.signal_call(129, [2, 0, 0, 0, 0, 0]), Err(3));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

// Native 64-bit robust-list layout. The link follows the lock word, as
// it does in a glibc mutex. None of these addresses overlap clone's TLS.
const HEAD: usize = USER + 512;
const LOCK: usize = USER + 640;
const LINK: usize = LOCK + 32;
const WAITERS: u32 = 1 << 31;
const DIED: u32 = 1 << 30;

fn robust_head(k: &mut Kernel<'_>, first: usize, pending: usize) {
    for (address, value) in [
        (HEAD, first),
        (HEAD + 8, (-32isize) as usize),
        (HEAD + 16, pending),
    ] {
        k.copyout(address, &value.to_le_bytes()).unwrap();
    }
    assert_eq!(k.dispatch(99, [HEAD, 24, 0, 0, 0, 0]), Ok(0));
}

fn robust_node(k: &mut Kernel<'_>, link: usize, next: usize, word: u32) {
    k.copyout(link - 32, &word.to_le_bytes()).unwrap();
    k.copyout(link, &next.to_le_bytes()).unwrap();
}

#[test]
fn robust_registration_is_per_thread_and_reports_native_size() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    robust_head(&mut k, HEAD, 0);
    assert_eq!(k.dispatch(99, [0, 23, 0, 0, 0, 0]), Err(22));
    assert_eq!(spawn(&mut k), Ok(2));
    assert_eq!(k.tasks[1].robust_head, 0);
    let query = |k: &mut Kernel<'_>, tid, address| {
        let args = [tid, address, USER + 8, 0, 0, 0];
        #[cfg(keruba_x86)]
        return k.dispatch_x86(274, args);
        #[cfg(not(keruba_x86))]
        k.dispatch(100, args)
    };
    assert_eq!(query(&mut k, 0, USER), Ok(0));
    let read = |k: &Kernel<'_>, address| {
        let mut bytes = [0; 8];
        k.copyin(address, &mut bytes).unwrap();
        usize::from_le_bytes(bytes)
    };
    assert_eq!(read(&k, USER), HEAD);
    assert_eq!(read(&k, USER + 8), 24);
    assert_eq!(query(&mut k, 2, USER), Ok(0));
    assert_eq!(read(&k, USER), 0);
    k.current = 1;
    assert_eq!(query(&mut k, 1, USER), Ok(0));
    assert_eq!(read(&k, USER), HEAD);
    k.copyout(USER + 8, &0usize.to_le_bytes()).unwrap();
    assert_eq!(query(&mut k, 0, TOP), Err(14));
    assert_eq!(read(&k, USER + 8), 24);
    k.exit_thread(0);
    k.current = 0;
    assert_eq!(query(&mut k, 2, USER), Err(3));
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(3));
    assert_eq!(k.tasks[1].robust_head, 0);
    k.current = 1;
    k.exit_current(0);
    k.current = 0;
    assert_eq!(k.process_call(260, [3, 0, 0, 0, 0, 0]), Ok(3));
    k.release_task(0);
    k.memory.assert_drained();
}

#[test]
fn robust_exit_marks_owned_words_preserves_other_owners_and_wakes_one() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    assert_eq!(spawn(&mut k), Ok(3));
    k.current = 1;
    robust_head(&mut k, LINK, LINK + 128);
    robust_node(&mut k, LINK, LINK + 64, 2 | WAITERS);
    robust_node(&mut k, LINK + 64, LINK + 128, 3 | WAITERS);
    robust_node(&mut k, LINK + 128, HEAD, 2);
    let wait = [LOCK, 0, (2 | WAITERS) as usize, 0, 0, 0];
    for i in [0, 2] {
        k.current = i;
        assert_eq!(k.futex(wait), Err(RETRY));
    }
    k.current = 1;
    k.exit_thread(0);
    k.current = 0;
    assert_eq!(word(&k, LOCK) as u32, DIED | WAITERS);
    assert_eq!(word(&k, LOCK + 64) as u32, 3 | WAITERS);
    assert_eq!(word(&k, LOCK + 128) as u32, DIED);
    assert_eq!(k.futex(wait), Ok(0));
    assert_eq!(k.futex([LOCK, 1, 3, 0, 0, 0]), Ok(1));
    k.current = 2;
    assert_eq!(k.futex(wait), Ok(0));
    k.exit_thread(0);
    k.current = 0;
    k.release_task(0);
    k.memory.assert_drained();
}

#[test]
fn robust_pending_unlock_releases_waiter_without_marking_unowned_word() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    let wait = [LOCK, 0, 0, 0, 0, 0];
    assert_eq!(k.futex(wait), Err(RETRY));
    k.current = 1;
    robust_head(&mut k, HEAD, LINK);
    k.exit_thread(0);
    k.current = 0;
    assert_eq!(k.futex(wait), Ok(0));
    assert_eq!(word(&k, LOCK), 0);
    k.release_task(0);
    k.memory.assert_drained();
}

#[test]
fn robust_exec_releases_both_lists_before_worker_changes_tid() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    robust_head(&mut k, LINK, 0);
    robust_node(&mut k, LINK, HEAD, 1);
    assert_eq!(spawn(&mut k), Ok(2));
    k.current = 1;
    for (address, value) in [
        (HEAD + 32, HEAD + 32),
        (HEAD + 40, (-32isize) as usize),
        (HEAD + 48, LINK + 64),
    ] {
        k.copyout(address, &value.to_le_bytes()).unwrap();
    }
    robust_node(&mut k, LINK + 64, HEAD + 32, 2);
    assert_eq!(k.set_robust_list(HEAD + 32, 24), Ok(0));
    k.copyout(USER, b"/missing\0").unwrap();
    assert_eq!(k.process_call(221, [USER, 0, 0, 0, 0, 0]), Err(2));
    assert_eq!(word(&k, LOCK), 1);
    assert_eq!(word(&k, LOCK + 64), 2);
    k.become_leader();
    assert_eq!(word(&k, LOCK) as u32, DIED);
    assert_eq!(word(&k, LOCK + 64) as u32, DIED);
    assert_eq!(k.task().robust_head, 0);
    assert_eq!(k.task().tid, 1);
    k.release_task(0);
    k.memory.assert_drained();
}

#[test]
fn robust_exit_respects_walk_bound_and_unreadable_or_incomplete_records() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    for tid in 2..=5 {
        assert_eq!(spawn(&mut k), Ok(tid));
        k.current = 1;
        match tid {
            2 => assert_eq!(k.set_robust_list(TOP, 24), Ok(0)),
            3 => robust_head(&mut k, 8, 0),
            4 => robust_head(&mut k, LINK + 2, 0),
            _ => {
                robust_head(&mut k, LINK, LINK + 64);
                robust_node(&mut k, LINK, LINK, 5);
                robust_node(&mut k, LINK + 64, HEAD, 5);
            }
        }
        k.exit_thread(0);
        k.current = 0;
        k.assert_task_ownership();
        assert_eq!(k.process().members.count(), 1);
        assert_eq!(k.spaces.refs(k.task().mm), 1);
    }
    assert_eq!(word(&k, LOCK) as u32, DIED);
    assert_eq!(word(&k, LOCK + 64) as u32, DIED);
    k.release_task(0);
    k.memory.assert_drained();
}

#[test]
fn tids_never_overlap_the_mutex_state_bits() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    k.next_pid = 0x3fff_ffff;
    assert_eq!(spawn(&mut k), Ok(0x3fff_ffff));
    assert_eq!(spawn(&mut k), Err(11));
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Err(11));
    assert_eq!(k.process().members.count(), 2);
    k.current = 1;
    k.exit_thread(0);
    k.current = 0;
    k.release_task(0);
    k.memory.assert_drained();
}
