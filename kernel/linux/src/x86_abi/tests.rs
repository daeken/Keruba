use super::*;
use crate::{
    memory,
    test_support::{USER, kernel},
};
use keruba_linux::{layout::PAGE, vfs};

#[test]
fn native_stat_and_open_use_the_x86_layout_and_flags() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    k.copyout(USER, b"/init\0/\0").unwrap();
    let out = USER + 16;
    assert_eq!(k.dispatch_x86(4, [USER, out, 0, 0, 0, 0]), Ok(0));
    let mut native = [0; 144];
    k.copyin(out, &mut native).unwrap();
    assert_eq!(&native[16..24], &1u64.to_le_bytes());
    assert_eq!(&native[24..28], &(vfs::S_IFREG | 0o755).to_le_bytes());
    assert_eq!(k.dispatch_x86(2, [USER, 0o200000, 0, 0, 0, 0]), Err(20));
    let fd = k.dispatch_x86(2, [USER + 6, 0o200000, 0, 0, 0, 0]).unwrap();
    assert_eq!(k.dispatch_x86(72, [fd, 3, 0, 0, 0, 0]), Ok(0o300000));
    assert_eq!(k.dispatch_x86(33, [fd, fd, 0, 0, 0, 0]), Ok(fd));
    assert_eq!(k.dispatch_x86(33, [63, 63, 0, 0, 0, 0]), Err(9));
}

#[test]
fn native_flock_retries_and_releases_open_description_locks() {
    const LOCK_EX: usize = 2;
    const LOCK_NB: usize = 4;
    const LOCK_UN: usize = 8;
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    k.copyout(USER, b"/init\0").unwrap();
    let first = k.dispatch_x86(2, [USER, 0, 0, 0, 0, 0]).unwrap();
    let second = k.dispatch_x86(2, [USER, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(k.dispatch_x86(73, [first, LOCK_EX, 0, 0, 0, 0]), Ok(0));
    assert_eq!(
        k.dispatch_x86(73, [second, LOCK_EX | LOCK_NB, 0, 0, 0, 0]),
        Err(11)
    );
    assert_eq!(
        k.dispatch_x86(73, [second, LOCK_EX, 0, 0, 0, 0]),
        Err(crate::RETRY)
    );
    assert_eq!(k.dispatch_x86(73, [first, LOCK_UN, 0, 0, 0, 0]), Ok(0));
    assert_eq!(k.dispatch_x86(73, [second, LOCK_EX, 0, 0, 0, 0]), Ok(0));
}

#[test]
fn native_sethostname_updates_the_nodename_in_uname() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let name = b"native-host";
    k.copyout(USER, name).unwrap();
    assert_eq!(k.dispatch_x86(170, [USER, name.len(), 0, 0, 0, 0]), Ok(0));
    assert_eq!(k.dispatch_x86(63, [USER, 0, 0, 0, 0, 0]), Ok(0));
    let mut nodename = [0; 65];
    k.copyin(USER + 65, &mut nodename).unwrap();
    assert_eq!(&nodename[..name.len()], name);
    assert_eq!(nodename[name.len()..], [0; 54]);
}

#[test]
fn native_clone_places_child_tid_and_tls_in_the_x86_operands() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let fs = USER + 256;
    let gs = USER + 512;
    let tls = USER + 768;
    let ctid = USER + 24;
    let clone_settls_child_settid = 17 | 0x80000 | 0x1000000;
    assert_eq!(
        k.dispatch_x86(158, [ARCH_SET_FS as usize, fs, 0, 0, 0, 0]),
        Ok(0)
    );
    assert_eq!(
        k.dispatch_x86(158, [ARCH_SET_GS as usize, gs, 0, 0, 0, 0]),
        Ok(0)
    );
    let set_fs = ARCH_SET_FS as usize;
    assert_eq!(
        k.dispatch_x86(158, [set_fs, memory::USER_LIMIT, 0, 0, 0, 0]),
        Err(1)
    );
    assert_eq!(
        k.dispatch_x86(158, [ARCH_GET_FS as usize, USER, 0, 0, 0, 0]),
        Ok(0)
    );
    let mut old = [0; 8];
    k.copyin(USER, &mut old).unwrap();
    assert_eq!(usize::from_le_bytes(old), fs);

    assert_eq!(
        k.dispatch_x86(56, [clone_settls_child_settid, 0, 0, ctid, tls, 0]),
        Ok(2)
    );
    // The syscall returned with the caller active. Check its private
    // word before explicitly selecting the child to inspect the store.
    let mut tid = [0; 4];
    k.copyin(ctid, &mut tid).unwrap();
    assert_eq!(i32::from_le_bytes(tid), 0);
    let child = k.tasks[1].ctx();
    let space = k.spaces[k.tasks[1].mm].space();
    k.memory.activate(space);
    k.memory.read(space, ctid, &mut tid).unwrap();
    assert_eq!(i32::from_le_bytes(tid), 2);
    k.memory.activate(k.spaces[k.tasks[0].mm].space());
    assert_eq!(child.regs.tls, tls);
    assert_eq!(child.regs.x[15], gs);
    assert_eq!(child.regs.x[0], 0);
    assert_eq!(k.task().ctx().regs.tls, fs);
}

#[test]
fn native_poll_and_select_preserve_the_original_relative_deadline() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    assert_eq!(
        k.dispatch_x86(7, [0, 0, u32::MAX as usize, 0, 0, 0]),
        Err(crate::RETRY)
    );
    assert_eq!(k.task().pending.deadline, None);
    assert_eq!(k.dispatch_x86(7, [0, 0, 10, 0, 0, 0]), Err(crate::RETRY));
    assert_eq!(
        k.task().pending.deadline,
        Some(memory::nanos() + 10_000_000)
    );
    k.task_mut().pending.deadline = None;

    let args = [0, 0, 0, 0, USER, 0];
    k.copyout(USER + 8, &5_000u64.to_le_bytes()).unwrap();
    assert_eq!(k.dispatch_x86(23, args), Err(crate::RETRY));
    assert_eq!(k.task().pending.deadline, Some(memory::nanos() + 5_000_000));
    k.copyout(USER + 8, &2_000u64.to_le_bytes()).unwrap();
    assert_eq!(k.dispatch_x86(23, args), Err(crate::RETRY));
    assert_eq!(k.task().pending.deadline, Some(memory::nanos() + 5_000_000));
    crate::Call { num: 23, args }
        .operation()
        .remainder(&mut k, args)
        .unwrap();
    let mut remaining = [0; 8];
    k.copyin(USER + 8, &mut remaining).unwrap();
    assert_eq!(u64::from_le_bytes(remaining), 5_000);
    k.task_mut().pending.deadline = Some(memory::nanos());
    assert_eq!(k.dispatch_x86(23, args), Ok(0));
    k.copyin(USER + 8, &mut remaining).unwrap();
    assert_eq!(u64::from_le_bytes(remaining), 0);
}
