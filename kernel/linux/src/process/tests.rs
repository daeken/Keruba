use super::*;
use crate::test_support::{USER, kernel};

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
