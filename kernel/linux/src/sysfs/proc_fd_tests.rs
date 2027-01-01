use super::*;
use crate::test_support::{USER, kernel, syscall};
use vfs::ROOT;

const OUT: usize = USER + 128;
const STACK: usize = USER + keruba_linux::layout::PAGE;

fn mount_proc(k: &mut Kernel<'_>) {
    let proc = k.fs.mkdir(ROOT, b"/proc", 0o555, 0).unwrap();
    k.fs.mount_proc(proc).unwrap();
    k.fs.publish_task(0, 1);
    k.fs.set_caller(0);
    assert_eq!(open(k, b"/init\0", 0), Ok(0));
}

fn switch_to(k: &mut Kernel<'_>, slot: usize) {
    k.current = slot;
    k.memory.activate(k.spaces[k.tasks[slot].mm].space());
    k.fs.set_caller(slot);
}

fn start_worker(k: &mut Kernel<'_>) {
    const SHARED_THREAD: usize = 0x10000 | 0x800 | 0x400 | 0x200 | 0x100;
    assert_eq!(
        syscall(k, (220, 56), [SHARED_THREAD, STACK, 0, 0, 0, 0]),
        Ok(2)
    );
    switch_to(k, 1);
}

fn open(k: &mut Kernel<'_>, path: &[u8], flags: u32) -> Result<usize, i32> {
    k.copyout(USER, path).unwrap();
    let flags = flags as usize;
    #[cfg(keruba_x86)]
    let flags = to_x86_open(flags);
    syscall(k, (56, 257), [AT_FDCWD as usize, USER, flags, 0o600, 0, 0])
}

fn readlink(k: &mut Kernel<'_>, dir: i32, path: &[u8]) -> Result<usize, i32> {
    k.copyout(USER, path).unwrap();
    syscall(k, (78, 267), [dir as usize, USER, OUT, 64, 0, 0])
}

fn assert_link(k: &mut Kernel<'_>, dir: i32, path: &[u8], expected: &[u8]) {
    assert_eq!(readlink(k, dir, path), Ok(expected.len()));
    let mut bytes = [0; 64];
    k.copyin(OUT, &mut bytes[..expected.len()]).unwrap();
    assert_eq!(&bytes[..expected.len()], expected);
}

fn assert_entries(k: &mut Kernel<'_>, dir: usize, expected: &[&[u8]]) {
    let mut bytes = [0; 256];
    let args = [dir, OUT, bytes.len(), 0, 0, 0];
    let len = syscall(k, (61, 217), args).unwrap();
    k.copyin(OUT, &mut bytes[..len]).unwrap();
    let mut pos = 0;
    for name in expected {
        let record_len = u16::from_le_bytes(bytes[pos + 16..pos + 18].try_into().unwrap());
        let field = &bytes[pos + D_NAME..pos + usize::from(record_len)];
        let end = field.iter().position(|&byte| byte == 0).unwrap();
        assert_eq!(&field[..end], *name);
        pos += usize::from(record_len);
    }
    assert_eq!(pos, len);
    assert_eq!(syscall(k, (61, 217), args), Ok(0));
}

#[test]
fn initrd_statfs_and_fstatfs_agree_on_ram_and_proc() {
    let mut arena = [0; 3 * keruba_linux::layout::PAGE];
    let mut k = kernel(&mut arena);
    mount_proc(&mut k);
    for (path, magic) in [
        (b"/\0".as_slice(), 0x0102_1994u64),
        (b"/init\0", 0x0102_1994),
        (b"/proc\0", 0x9fa0),
        (b"/proc/uptime\0", 0x9fa0),
    ] {
        let fd = open(&mut k, path, O_PATH).unwrap();
        let mut by_name = [0u8; 120];
        assert_eq!(syscall(&mut k, (43, 137), [USER, OUT, 0, 0, 0, 0]), Ok(0));
        k.copyin(OUT, &mut by_name).unwrap();
        assert_eq!(&by_name[..8], &magic.to_le_bytes());
        k.copyout(OUT, &[0xa5; 120]).unwrap();
        assert_eq!(syscall(&mut k, (44, 138), [fd, OUT, 0, 0, 0, 0]), Ok(0));
        let mut by_fd = [0u8; 120];
        k.copyin(OUT, &mut by_fd).unwrap();
        assert_eq!(by_name, by_fd);
        assert_eq!(syscall(&mut k, (57, 3), [fd, 0, 0, 0, 0, 0]), Ok(0));
        assert_eq!(
            syscall(&mut k, (44, 138), [fd, OUT, 0, 0, 0, 0]),
            Err(EBADF)
        );
    }
    k.copyout(USER, b"/missing\0").unwrap();
    assert_eq!(
        syscall(&mut k, (43, 137), [USER, OUT, 0, 0, 0, 0]),
        Err(ENOENT)
    );
    k.copyout(USER, b"/\0").unwrap();
    assert_eq!(
        syscall(&mut k, (43, 137), [USER, 0, 0, 0, 0, 0]),
        Err(EFAULT)
    );
}

#[test]
fn worker_can_list_and_reopen_shared_proc_descriptors() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    mount_proc(&mut k);
    start_worker(&mut k);

    assert_link(&mut k, AT_FDCWD, b"/proc/self\0", b"1");
    assert_link(&mut k, AT_FDCWD, b"/proc/self/fd/0\0", b"/init");
    let reopened = open(&mut k, b"/proc/self/fd/0\0", 0).unwrap();
    assert_eq!(
        k.fd_target(reopened as i32).unwrap(),
        k.fd_target(0).unwrap()
    );
    let dir = open(&mut k, b"/proc/self/fd\0", O_DIRECTORY).unwrap();
    assert_link(&mut k, dir as i32, b"0\0", b"/init");
    assert_entries(&mut k, dir, &[b".", b"..", b"0", b"1", b"2"]);
}

#[test]
fn proc_descriptors_follow_the_leader_after_worker_unshare() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    mount_proc(&mut k);
    start_worker(&mut k);

    assert_eq!(syscall(&mut k, (436, 436), [0, 0, 2, 0, 0, 0]), Ok(0));
    assert_eq!(open(&mut k, b"/worker\0", O_CREAT), Ok(0));
    assert_eq!(open(&mut k, b"/worker\0", 0), Ok(1));
    assert_link(&mut k, AT_FDCWD, b"/proc/thread-self\0", b"1/task/2");
    assert_link(&mut k, AT_FDCWD, b"/proc/thread-self/fd/0\0", b"/worker");
    assert_link(&mut k, AT_FDCWD, b"/proc/self/task/2/fd/1\0", b"/worker");
    assert_link(&mut k, AT_FDCWD, b"/proc/self/fd/0\0", b"/init");
    assert_eq!(readlink(&mut k, AT_FDCWD, b"/proc/1/fd/1\0"), Err(ENOENT));
    let dir = open(&mut k, b"/proc/1/fd\0", O_DIRECTORY).unwrap();
    assert_entries(&mut k, dir, &[b".", b"..", b"0"]);
}

#[test]
fn writing_comm_changes_only_a_live_sibling_and_does_not_follow_slot_reuse() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    mount_proc(&mut k);
    start_worker(&mut k);
    switch_to(&mut k, 0);
    let leader = k.task().command.comm();
    let fd = open(&mut k, b"/proc/self/task/2/comm\0", 1).unwrap();
    k.copyout(OUT, b"0123456789abcdefg").unwrap();
    let write = |k: &mut Kernel<'_>| syscall(k, (64, 1), [fd, OUT, 17, 0, 0, 0]);
    assert_eq!(write(&mut k), Ok(17));
    assert_eq!(k.task().command.comm(), leader);
    assert_eq!(&k.tasks[1].command.comm(), b"0123456789abcde\0");
    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(crate::RESUME));
    switch_to(&mut k, 0);
    assert_eq!(
        syscall(&mut k, (220, 56), [0x10f00, STACK, 0, 0, 0, 0]),
        Ok(3)
    );
    assert_eq!(write(&mut k), Err(ENOENT));
    assert_eq!(k.tasks[1].command.comm(), leader);
    assert_eq!(open(&mut k, b"/proc/2/comm\0", 0), Err(ENOENT));
    let dir = open(&mut k, b"/proc/self/task\0", O_DIRECTORY).unwrap();
    assert_entries(&mut k, dir, &[b".", b"..", b"1", b"3"]);
}

#[test]
fn departed_leader_has_no_proc_descriptors_while_worker_retains_its_files() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    mount_proc(&mut k);
    start_worker(&mut k);
    let dir = open(&mut k, b"/proc/self/fd\0", O_DIRECTORY).unwrap();

    switch_to(&mut k, 0);
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(crate::RESUME));
    switch_to(&mut k, 1);

    assert!(k.fd_target(0).is_ok());
    assert_eq!(readlink(&mut k, dir as i32, b"0\0"), Err(ENOENT));
    assert_eq!(open(&mut k, b"/proc/self/fd/0\0", 0), Err(ENOENT));
    assert_entries(&mut k, dir, &[b".", b".."]);
}

#[test]
fn proc_descriptors_of_other_processes_remain_outside_the_supported_scope() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    mount_proc(&mut k);
    assert_eq!(syscall(&mut k, (220, 56), [17, 0, 0, 0, 0, 0]), Ok(2));
    switch_to(&mut k, 1);

    assert_link(&mut k, AT_FDCWD, b"/proc/self/fd/0\0", b"/init");
    assert_eq!(readlink(&mut k, AT_FDCWD, b"/proc/1/fd/0\0"), Err(ENOENT));
    let dir = open(&mut k, b"/proc/1/fd\0", O_DIRECTORY).unwrap();
    assert_entries(&mut k, dir, &[b".", b".."]);
}
