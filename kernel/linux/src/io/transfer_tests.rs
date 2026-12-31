//! Exercise native argument registers, vector layout and descriptor offsets.
use super::test_support::{USER, kernel, syscall};
use super::*;
use keruba_linux::layout::PAGE;

const A: usize = USER + 128;
const B: usize = USER + 512;
const PREADV: (usize, usize) = (69, 295);
const PWRITEV: (usize, usize) = (70, 296);
const PREADV2: (usize, usize) = (286, 327);
const PWRITEV2: (usize, usize) = (287, 328);

fn vectors(k: &mut Kernel<'_>) {
    for (i, word) in [A, 3, 0, 0, B, 2].into_iter().enumerate() {
        k.copyout(USER + 8 * i, &word.to_le_bytes()).unwrap();
    }
    k.copyout(A, b"abc").unwrap();
    k.copyout(B, b"de").unwrap();
}

fn file(k: &mut Kernel<'_>, flags: u32) -> usize {
    let node =
        k.fs.open(
            vfs::ROOT,
            b"file",
            vfs::OpenOptions {
                read: true,
                write: true,
                create: true,
                mode: 0o600,
                ..vfs::OpenOptions::default()
            },
        )
        .unwrap();
    k.fs.retain(node).unwrap();
    k.files
        .install(&mut k.tasks[0].fds, Target::File(node), 2 | flags, false)
        .unwrap() as usize
}

fn contents(k: &Kernel<'_>) -> [u8; 5] {
    let mut data = [0; 5];
    k.copyin(A, &mut data[..3]).unwrap();
    k.copyin(B, &mut data[3..]).unwrap();
    data
}

#[test]
fn positional_vectors_scatter_partial_eof_without_moving_the_offset() {
    let mut arena = [0; 4 * PAGE];
    let mut k = kernel(&mut arena);
    let fd = file(&mut k, 0);
    vectors(&mut k);
    // v1 ignores both the high position word and the unused flags register.
    let mut args = [fd, USER, 3, 0, usize::MAX, usize::MAX];
    assert_eq!(syscall(&mut k, PWRITEV, args), Ok(5));
    args[3] = 1;
    assert_eq!(syscall(&mut k, PREADV, args), Ok(4));
    assert_eq!(&contents(&k), b"bcdee");
    args[3] = 1 << 32;
    assert_eq!(syscall(&mut k, PREADV, args), Ok(0));
    args[3] = usize::MAX;
    assert_eq!(syscall(&mut k, PREADV, args), Err(EINVAL));
    assert_eq!(syscall(&mut k, PWRITEV, args), Err(EINVAL));
    assert_eq!(k.files.offset(&k.task().fds, fd as i32), Ok(0));
}

#[test]
fn v2_uses_current_offset_only_for_minus_one_and_flags_are_per_call() {
    let mut arena = [0; 4 * PAGE];
    let mut k = kernel(&mut arena);
    let fd = file(&mut k, O_APPEND);
    vectors(&mut k);
    let mut args = [fd, USER, 3, 0, 123, 0];
    assert_eq!(syscall(&mut k, PWRITEV2, args), Ok(5));
    args[5] = RWF_NOAPPEND as usize;
    k.copyout(A, b"XYZ").unwrap();
    assert_eq!(syscall(&mut k, PWRITEV2, args), Ok(5));
    assert_eq!(k.files.offset(&k.task().fds, fd as i32), Ok(0));
    assert_ne!(
        k.files.getfl(&k.task().fds, fd as i32).unwrap() & O_APPEND,
        0
    );
    args[5] = 0;
    args[3] = usize::MAX;
    vectors(&mut k);
    assert_eq!(syscall(&mut k, PREADV2, args), Ok(5));
    assert_eq!(&contents(&k), b"XYZde");
    assert_eq!(k.files.offset(&k.task().fds, fd as i32), Ok(5));
    assert_eq!(syscall(&mut k, PWRITEV2, args), Ok(5));
    assert_eq!(k.files.offset(&k.task().fds, fd as i32), Ok(10));
    args[3] = usize::MAX - 1;
    assert_eq!(syscall(&mut k, PREADV2, args), Err(EINVAL));
    args[3] = 0;
    args[5] = (RWF_APPEND | RWF_NOAPPEND) as usize;
    assert_eq!(syscall(&mut k, PWRITEV2, args), Err(EINVAL));
    args[5] = 0x8000;
    assert_eq!(syscall(&mut k, PREADV2, args), Err(95));
    assert_eq!(k.files.offset(&k.task().fds, fd as i32), Ok(10));
}

#[test]
fn v2_can_use_a_pipe_only_without_an_explicit_position() {
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    vectors(&mut k);
    let (r, w) = k.files.pipe2(&mut k.tasks[0].fds, 0).unwrap();
    let mut args = [w as usize, USER, 3, 0, 0, 0];
    assert_eq!(syscall(&mut k, PWRITEV2, args), Err(29));
    args[3] = usize::MAX;
    assert_eq!(syscall(&mut k, PWRITEV2, args), Ok(5));
    args[0] = r as usize;
    k.copyout(A, b"---").unwrap();
    assert_eq!(syscall(&mut k, PREADV2, args), Ok(5));
    assert_eq!(&contents(&k), b"abcde");
}
