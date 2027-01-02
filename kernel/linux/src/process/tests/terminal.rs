//! Controlling-terminal ownership follows a process, independently of
//! inherited descriptors. Exercise the real ioctls on the console.
use super::*;

fn console(k: &mut Kernel<'_>) {
    let table = k.task().fd_table;
    let limit = k.process().nofile;
    assert_eq!(
        k.files
            .install(&mut k.tables[table], limit, Target::Console, 2, false),
        Ok(0)
    );
}

fn ioctl(k: &mut Kernel<'_>, request: usize) -> Result<usize> {
    syscall(k, (29, 16), [0, request, USER, 0, 0, 0])
}

fn switch(k: &mut Kernel<'_>, i: usize) {
    k.current = i;
    k.memory.activate(k.spaces[k.task().mm].space());
}

fn finish(k: &mut Kernel<'_>) {
    switch(k, 1);
    k.exit_current(0);
    switch(k, 0);
    assert_eq!(k.process_call(260, [2, 0, 0, 0, 0, 0]), Ok(2));
    k.release_task(0);
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn nonleader_detach_does_not_disturb_the_parent_foreground_group() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    console(&mut k);
    assert_eq!(ioctl(&mut k, 0x540e), Ok(0));
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(2));
    k.setpgid(2, 2).unwrap();
    k.copyout(USER, &2i32.to_le_bytes()).unwrap();
    assert_eq!(ioctl(&mut k, 0x5410), Ok(0));
    assert_eq!(ioctl(&mut k, 0x540e), Ok(0));
    switch(&mut k, 1);
    assert_eq!(ioctl(&mut k, 0x5429), Ok(0));
    assert_eq!(word(&k, USER), 1);
    assert_eq!(ioctl(&mut k, 0x5422), Ok(0));
    for request in [0x5422, 0x540f, 0x5410, 0x5429] {
        assert_eq!(ioctl(&mut k, request), Err(25));
    }
    assert_eq!(k.pending_signals(), 0);
    switch(&mut k, 0);
    assert_eq!(ioctl(&mut k, 0x540f), Ok(0));
    assert_eq!(word(&k, USER), 2);
    assert_eq!(k.pending_signals(), 0);
    finish(&mut k);
}

#[test]
fn leader_detach_clears_the_session_but_signals_only_foreground_group_one() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    console(&mut k);
    assert_eq!(ioctl(&mut k, 0x540e), Ok(0));
    assert_eq!(k.clone_process([17, 0, 0, 0, 0, 0]), Ok(2));
    k.setpgid(2, 2).unwrap();
    k.task_mut()
        .signals
        .set_mask(keruba_linux::signal::SIG_BLOCK, 1 << 17)
        .unwrap();
    assert_eq!(ioctl(&mut k, 0x5422), Ok(0));
    assert_eq!((k.tty.session, k.tty.fg), (0, 0));
    assert_eq!(k.pending_signals(), 1 | (1 << 17));
    assert_eq!(ioctl(&mut k, 0x540f), Err(25));
    switch(&mut k, 1);
    assert!(!k.process().has_ctty);
    assert_eq!(k.pending_signals(), 0);
    switch(&mut k, 0);
    assert_eq!(ioctl(&mut k, 0x540e), Ok(0));
    switch(&mut k, 1);
    // Acquiring a new terminal does not attach existing children.
    assert_eq!(ioctl(&mut k, 0x540f), Err(25));
    finish(&mut k);
}
