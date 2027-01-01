//! Exercise native argument registers, vector layout and descriptor offsets.
use super::*;
use crate::test_support::{USER, kernel, syscall};
use keruba_linux::layout::PAGE;

const A: usize = USER + 128;
const B: usize = USER + 512;
const READ: (usize, usize) = (63, 0);
const WRITE: (usize, usize) = (64, 1);
const PREAD: (usize, usize) = (67, 17);
const PWRITE: (usize, usize) = (68, 18);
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
        .install(
            &mut k.tables[k.tasks[0].fd_table],
            fd::FileLimit::INITIAL,
            Target::File(node),
            2 | flags,
            false,
        )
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
    assert_eq!(k.files.offset(k.fds(), fd as i32), Ok(0));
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
    assert_eq!(k.files.offset(k.fds(), fd as i32), Ok(0));
    assert_ne!(k.files.getfl(k.fds(), fd as i32).unwrap() & O_APPEND, 0);
    args[5] = 0;
    args[3] = usize::MAX;
    vectors(&mut k);
    assert_eq!(syscall(&mut k, PREADV2, args), Ok(5));
    assert_eq!(&contents(&k), b"XYZde");
    assert_eq!(k.files.offset(k.fds(), fd as i32), Ok(5));
    assert_eq!(syscall(&mut k, PWRITEV2, args), Ok(5));
    assert_eq!(k.files.offset(k.fds(), fd as i32), Ok(10));
    args[3] = usize::MAX - 1;
    assert_eq!(syscall(&mut k, PREADV2, args), Err(EINVAL));
    args[3] = 0;
    args[5] = (RWF_APPEND | RWF_NOAPPEND) as usize;
    assert_eq!(syscall(&mut k, PWRITEV2, args), Err(EINVAL));
    args[5] = 0x8000;
    assert_eq!(syscall(&mut k, PREADV2, args), Err(95));
    assert_eq!(k.files.offset(k.fds(), fd as i32), Ok(10));
}

#[test]
fn v2_can_use_a_pipe_only_without_an_explicit_position() {
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    vectors(&mut k);
    let (r, w) = k
        .files
        .pipe2(
            &mut k.tables[k.tasks[0].fd_table],
            fd::FileLimit::INITIAL,
            0,
        )
        .unwrap();
    let mut read = [r as usize, USER, 3, usize::MAX, 0, 0];
    let mut write = [w as usize, USER, 3, usize::MAX, usize::MAX, 0];
    assert_eq!(syscall(&mut k, PREADV2, read), Err(RETRY));
    assert_eq!(syscall(&mut k, PWRITEV2, write), Ok(5));
    k.copyout(A, b"---").unwrap();
    k.copyout(B, b"--").unwrap();
    assert_eq!(syscall(&mut k, PREADV2, read), Ok(5));
    assert_eq!(&contents(&k), b"abcde");
    assert_eq!(syscall(&mut k, PREADV2, read), Err(RETRY));

    read[3] = 0;
    write[3] = 0;
    assert_eq!(syscall(&mut k, PREADV2, read), Err(ESPIPE));
    assert_eq!(syscall(&mut k, PWRITEV2, write), Err(ESPIPE));
    // An empty vector does not make an explicitly positioned pipe
    // operation seekable. The -1 variant remains ordinary vectored I/O.
    read[2] = 0;
    write[2] = 0;
    assert_eq!(syscall(&mut k, PREADV, read), Err(ESPIPE));
    assert_eq!(syscall(&mut k, PWRITEV, write), Err(ESPIPE));
    assert_eq!(syscall(&mut k, PREADV2, read), Err(ESPIPE));
    assert_eq!(syscall(&mut k, PWRITEV2, write), Err(ESPIPE));
    read[3] = usize::MAX;
    write[3] = usize::MAX;
    assert_eq!(syscall(&mut k, PREADV2, read), Ok(0));
    assert_eq!(syscall(&mut k, PWRITEV2, write), Ok(0));
}

#[test]
fn zero_length_scalar_pipe_io_checks_position_before_access_and_buffer() {
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    let (r, w) = k
        .files
        .pipe2(
            &mut k.tables[k.tasks[0].fd_table],
            fd::FileLimit::INITIAL,
            0,
        )
        .unwrap();
    let (r, w) = (r as usize, w as usize);
    let unmapped = USER + PAGE;

    k.copyout(A, b"ab").unwrap();
    assert_eq!(syscall(&mut k, WRITE, [w, A, 2, 0, 0, 0]), Ok(2));
    for (ordinary, positioned, right, wrong) in [(READ, PREAD, r, w), (WRITE, PWRITE, w, r)] {
        assert_eq!(
            syscall(&mut k, ordinary, [right, unmapped, 0, 0, 0, 0]),
            Ok(0)
        );
        assert_eq!(
            syscall(&mut k, ordinary, [wrong, unmapped, 0, 0, 0, 0]),
            Err(EBADF)
        );
        for fd in [right, wrong] {
            for len in [0, 1] {
                assert_eq!(
                    syscall(&mut k, positioned, [fd, unmapped, len, 0, 0, 0]),
                    Err(ESPIPE)
                );
            }
        }
        assert_eq!(
            syscall(&mut k, positioned, [usize::MAX, unmapped, 0, 0, 0, 0]),
            Err(EBADF)
        );
        assert_eq!(
            syscall(
                &mut k,
                positioned,
                [usize::MAX, unmapped, 0, usize::MAX, 0, 0]
            ),
            Err(EINVAL)
        );
    }
    assert_eq!(syscall(&mut k, READ, [r, B, 2, 0, 0, 0]), Ok(2));
    let mut bytes = [0; 2];
    k.copyin(B, &mut bytes).unwrap();
    assert_eq!(&bytes, b"ab");
    assert_eq!(syscall(&mut k, READ, [r, B, 1, 0, 0, 0]), Err(RETRY));
}

#[test]
fn zero_length_positioned_regular_file_io_checks_access_and_preserves_state() {
    let mut arena = [0; 4 * PAGE];
    let mut k = kernel(&mut arena);
    let fd = file(&mut k, 0);
    k.copyout(A, b"data").unwrap();
    assert_eq!(syscall(&mut k, WRITE, [fd, A, 4, 0, 0, 0]), Ok(4));
    let unmapped = USER + PAGE;
    for call in [PREAD, PWRITE] {
        assert_eq!(syscall(&mut k, call, [fd, unmapped, 0, 100, 0, 0]), Ok(0));
        assert_eq!(
            syscall(&mut k, call, [fd, unmapped, 0, usize::MAX, 0, 0]),
            Err(EINVAL)
        );
    }
    k.copyout(A, b"/file\0").unwrap();
    for (mode, call) in [(0, PWRITE), (1, PREAD), (O_PATH, PREAD)] {
        let args = [usize::MAX, A, mode as usize, 0, 0, 0];
        let restricted = syscall(&mut k, (56, 257), args).unwrap();
        assert_eq!(
            syscall(&mut k, call, [restricted, unmapped, 0, 0, 0, 0]),
            Err(EBADF)
        );
    }
    assert_eq!(syscall(&mut k, PREAD, [fd, B, 8, 0, 0, 0]), Ok(4));
    let mut bytes = [0; 4];
    k.copyin(B, &mut bytes).unwrap();
    assert_eq!(&bytes, b"data");
    assert_eq!(k.files.offset(k.fds(), fd as i32), Ok(4));
}

#[test]
fn native_pipe2_packet_flag_round_trips_on_the_writer() {
    let mut arena = [0; PAGE];
    let mut k = kernel(&mut arena);
    let direct = if cfg!(keruba_x86) { 0o40000 } else { 0o200000 };
    assert_eq!(
        syscall(&mut k, (59, 293), [USER, direct, 0, 0, 0, 0]),
        Ok(0)
    );
    let mut raw = [0; 8];
    k.copyin(USER, &mut raw).unwrap();
    let r = u32::from_le_bytes(raw[..4].try_into().unwrap()) as usize;
    let w = u32::from_le_bytes(raw[4..].try_into().unwrap()) as usize;
    let fcntl = (25, 72);
    assert_eq!(syscall(&mut k, fcntl, [r, 3, 0, 0, 0, 0]), Ok(0));
    assert_eq!(syscall(&mut k, fcntl, [w, 3, 0, 0, 0, 0]), Ok(direct | 1));
    k.copyout(A, b"abc").unwrap();
    for _ in 0..2 {
        assert_eq!(syscall(&mut k, (64, 1), [w, A, 3, 0, 0, 0]), Ok(3));
    }
    assert_eq!(syscall(&mut k, (63, 0), [r, B, 1, 0, 0, 0]), Ok(1));
    assert_eq!(syscall(&mut k, (63, 0), [r, B, 8, 0, 0, 0]), Ok(3));
    let mut out = [0; 3];
    k.copyin(B, &mut out).unwrap();
    assert_eq!(&out, b"abc");
    assert_eq!(syscall(&mut k, fcntl, [w, 4, 0, 0, 0, 0]), Ok(0));
    assert_eq!(syscall(&mut k, fcntl, [w, 3, 0, 0, 0, 0]), Ok(1));
}
