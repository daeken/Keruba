//! Exercise the actual LP64 socket, read and signal paths on the in-memory
//! provider. The clock advances only on this host test's thread.
use super::{Nic, Storage, local_buffers, network};
use crate::{Call, Kernel, RETRY, memory, test_support};
use keruba_linux::{fd::O_NONBLOCK, signal, vfs::Result};
use test_support::USER;

const OPT: usize = USER + 32;
const LEN: usize = USER + 64;
const DATA: usize = USER + 96;
const IOV: usize = USER + 128;
const MSG: usize = USER + 160;

fn get_i32(k: &Kernel<'_>, ptr: usize) -> Result<i32> {
    let mut bytes = [0; 4];
    k.copyin(ptr, &mut bytes)?;
    Ok(i32::from_le_bytes(bytes))
}

fn pair(k: &mut Kernel<'_>, kind: usize) -> (usize, usize) {
    k.socket_call(199, [1, kind, 0, USER, 0, 0]).unwrap();
    (
        get_i32(k, USER).unwrap() as usize,
        get_i32(k, USER + 4).unwrap() as usize,
    )
}

fn with_pair(run: impl FnOnce(&mut Kernel<'_>, usize, usize)) {
    let mut buffers = local_buffers();
    let mut storage = Storage::empty(&mut buffers);
    let mut ram = vec![0; 65536];
    let mut k = test_support::kernel_with_network(&mut ram, network(Nic::pair().0, &mut storage));
    let (fd, peer) = pair(&mut k, 1);
    run(&mut k, fd, peer);
}

fn set(k: &mut Kernel<'_>, fd: usize, sec: i64, usec: i64) -> Result<usize> {
    k.copyout(OPT, &sec.to_le_bytes())?;
    k.copyout(OPT + 8, &usec.to_le_bytes())?;
    test_support::syscall(k, (208, 54), [fd, 1, 20, OPT, 16, 0])
}

fn get(k: &mut Kernel<'_>, fd: usize, cap: i32) -> Result<([u8; 16], i32)> {
    k.copyout(LEN, &cap.to_le_bytes())?;
    k.copyout(OPT, &[0xff; 16])?;
    test_support::syscall(k, (209, 55), [fd, 1, 66, OPT, LEN, 0])?;
    let mut bytes = [0; 16];
    k.copyin(OPT, &mut bytes)?;
    Ok((bytes, get_i32(k, LEN)?))
}

#[test]
fn timeval_abi_handles_aliases_lengths_normalization_and_errors() {
    with_pair(|k, fd, peer| {
        assert_eq!(get(k, fd, 23), Ok(([0; 16], 16)));
        let dup = k.dispatch(23, [fd, 0, 0, 0, 0, 0]).unwrap();
        set(k, dup, 2, 1).unwrap();
        let mut expected = [0; 16];
        expected[..8].copy_from_slice(&2i64.to_le_bytes());
        expected[8..].copy_from_slice(&4000i64.to_le_bytes());
        assert_eq!(get(k, fd, 16), Ok((expected, 16)));
        assert_eq!(get(k, peer, 16), Ok(([0; 16], 16)));
        expected[10..].fill(0xff);
        assert_eq!(get(k, fd, 10), Ok((expected, 10)));
        assert_eq!(get(k, fd, 0), Ok(([0xff; 16], 0)));
        assert_eq!(get(k, fd, -1), Err(22));
        for usec in [-1, 1_000_000] {
            assert_eq!(set(k, fd, 0, usec), Err(33));
        }
        assert_eq!(k.socket_call(208, [fd, 1, 66, OPT, 15, 0]), Err(22));
        assert_eq!(k.socket_call(208, [fd, 1, 66, 0, 16, 0]), Err(14));
        assert_eq!(get(k, fd, 10), Ok((expected, 10)));
        set(k, fd, -1, 0).unwrap();
        assert_eq!(get(k, fd, 16), Ok(([0; 16], 16)));
        assert_eq!(k.socket_call(207, [fd, DATA, 1, 0, 0, 0]), Err(11));
        k.task_mut().finish_wait();
        set(k, fd, i64::MAX, 999999).unwrap();
        assert_eq!(get(k, fd, 16), Ok(([0; 16], 16)));
        let (datagram, _) = pair(k, 2);
        assert_eq!(set(k, datagram, 1, 0), Err(92));
    });
}

fn advance_to(end: u64) {
    // The test clock advances 100 ns per sample. Only one 4-ms tick elapses.
    for _ in 0..=40_000 {
        if memory::nanos() >= end {
            return;
        }
    }
    panic!("receive deadline exceeded one test tick");
}

#[test]
fn read_readv_recvfrom_and_recvmsg_expire_and_the_next_call_gets_its_own_budget() {
    with_pair(|k, fd, _| {
        memory::with_timed_pair(|| {
            k.copyout(IOV, &DATA.to_le_bytes()).unwrap();
            k.copyout(IOV + 8, &1usize.to_le_bytes()).unwrap();
            k.copyout(MSG + 16, &IOV.to_le_bytes()).unwrap();
            k.copyout(MSG + 24, &1usize.to_le_bytes()).unwrap();
            for (nr, arg) in [(63, DATA), (65, IOV), (207, DATA), (212, MSG)] {
                let call = [fd, arg, usize::from(nr != 212), 0, 0, 0];
                set(k, fd, 0, 4000).unwrap();
                assert_eq!(k.dispatch(nr, call), Err(RETRY));
                let end = k.task().pending.deadline.unwrap();
                // Change the socket option through its OFD while the reader waits.
                set(k, fd, 0, 0).unwrap();
                assert_eq!(k.dispatch(nr, call), Err(RETRY));
                assert_eq!(k.task().pending.deadline, Some(end));
                advance_to(end);
                assert_eq!(k.dispatch(nr, call), Err(11));
                k.task_mut().finish_wait();
                assert_eq!(k.dispatch(nr, call), Err(RETRY));
                assert_eq!(k.task().pending.deadline, None);
                set(k, fd, -1, 0).unwrap();
                assert_eq!(k.dispatch(nr, call), Err(RETRY)); // originally unlimited
                k.task_mut().finish_wait();
            }
        })
    });
}

#[test]
fn data_or_eof_wins_on_retry_and_nonblocking_never_arms_a_deadline() {
    with_pair(|k, fd, peer| {
        memory::with_timed_pair(|| {
            set(k, fd, 0, 1).unwrap();
            let recv = [fd, DATA, 8, 0, 0, 0];
            let keruba_linux::fd::Target::Socket(id) = k.fd_target(fd as i32).unwrap() else {
                panic!("socketpair descriptor");
            };
            assert_eq!(k.socket_call(207, [fd, DATA, 8, 0x40, 0, 0]), Err(11));
            k.dispatch(25, [fd, 4, O_NONBLOCK as usize, 0, 0, 0])
                .unwrap();
            assert_eq!(k.dispatch(63, recv), Err(11));
            assert!(!k.task().pending.unix_receiving);
            k.dispatch(25, [fd, 4, 0, 0, 0, 0]).unwrap();
            assert_eq!(k.socket_call(207, recv), Err(RETRY));
            advance_to(k.task().pending.deadline.unwrap());
            assert_eq!(k.net.ready(id) & keruba_linux::fd::POLLIN, 0);
            k.copyout(USER, b"abc").unwrap();
            k.socket_call(206, [peer, USER, 3, 0, 0, 0]).unwrap();
            assert_ne!(k.net.ready(id) & keruba_linux::fd::POLLIN, 0);
            assert_eq!(k.socket_call(207, recv), Ok(3));
            let mut data = [0; 3];
            k.copyin(DATA, &mut data).unwrap();
            assert_eq!(&data, b"abc");
            k.task_mut().finish_wait();
            assert_eq!(k.dispatch(63, recv), Err(RETRY));
            k.socket_call(210, [peer, 1, 0, 0, 0, 0]).unwrap();
            assert_eq!(k.dispatch(63, recv), Ok(0));
        })
    });
}

#[test]
fn caught_signal_restarts_only_an_unlimited_stream_receive() {
    with_pair(|k, fd, _| {
        let args = [fd, DATA, 1, 0, 0, 0];
        for timed in [true, false] {
            set(k, fd, i64::from(timed), 0).unwrap();
            assert_eq!(k.dispatch(63, args), Err(RETRY));
            k.task_mut().pending.park(Call {
                num: if cfg!(keruba_x86) { 0 } else { 63 },
                args,
            });
            k.task_mut().ctx_mut().regs.pc = 0x1000;
            k.interrupt_pending(signal::Action {
                flags: signal::SA_RESTART,
                ..Default::default()
            })
            .unwrap();
            let regs = &k.task().ctx().regs;
            if timed {
                assert_eq!((regs.pc, regs.x[0] as isize), (0x1000, -4));
            } else {
                assert!(regs.pc < 0x1000);
            }
            assert!(!k.task().pending.unix_receiving);
            assert_eq!(k.task().pending.deadline, None);
        }
    });
}

#[test]
fn empty_accept_expires_and_a_pending_connection_can_be_accepted_immediately() {
    with_pair(|k, _, _| {
        memory::with_timed_pair(|| {
            let socket = |k: &mut Kernel<'_>| k.socket_call(198, [1, 1, 0, 0, 0, 0]).unwrap();
            let listener = socket(k);
            k.copyout(USER, &[1, 0, 0, b't']).unwrap();
            k.socket_call(200, [listener, USER, 4, 0, 0, 0]).unwrap();
            k.socket_call(201, [listener, 1, 0, 0, 0, 0]).unwrap();
            set(k, listener, 0, 1).unwrap();
            let accept = [listener, 0, 0, 0, 0, 0];
            assert_eq!(k.socket_call(202, accept), Err(RETRY));
            advance_to(k.task().pending.deadline.unwrap());
            assert_eq!(k.socket_call(202, accept), Err(11));
            k.task_mut().finish_wait();
            assert_eq!(k.socket_call(242, accept), Err(RETRY));
            let client = socket(k);
            k.socket_call(203, [client, USER, 4, 0, 0, 0]).unwrap();
            let accepted = k.socket_call(242, accept).unwrap();
            k.task_mut().finish_wait();
            assert_eq!(get(k, accepted, 16), Ok(([0; 16], 16)));
        })
    });
}
