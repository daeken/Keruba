//! Exercise the raw native poll arguments, their masks and timeout writeback.
use super::*;
use crate::{
    Call, RESUME, memory,
    test_support::{USER, kernel, syscall},
};
use keruba_linux::{
    layout::PAGE,
    signal::{Action, SA_RESTART, SA_RESTORER},
};

const PPOLL: (usize, usize) = (73, 271);
const PSELECT6: (usize, usize) = (72, 270);
const SIGRETURN: (usize, usize) = (139, 15);
const SIGNAL: u8 = 10;
const ORIGINAL_MASK: u64 = 1 << (SIGNAL - 1);
const WAIT_MASK: u64 = 1 << (12 - 1);
const TIMEOUT: usize = USER + 16;
const MASK: usize = USER + 32;
const MASK_ARG: usize = USER + 48;
const FDS: usize = USER + 64;
const DURATION_NS: u64 = 5_000_000;
const REMAINING_NS: u64 = 2_000_000;

fn setup(k: &mut Kernel<'_>) {
    k.task_mut()
        .signals
        .set_mask(SIG_SETMASK, ORIGINAL_MASK)
        .unwrap();
    k.copyout(MASK, &WAIT_MASK.to_le_bytes()).unwrap();
    k.copyout(MASK_ARG, &MASK.to_le_bytes()).unwrap();
    k.copyout(MASK_ARG + 8, &8usize.to_le_bytes()).unwrap();
    k.copyout(TIMEOUT + 8, &DURATION_NS.to_le_bytes()).unwrap();
}

#[test]
fn expiry_writes_back_zero_and_restores_the_mask_on_both_native_calls() {
    for (nr, args) in [
        (PPOLL, [0, 0, TIMEOUT, MASK, 8, 0]),
        (PSELECT6, [0, 0, 0, 0, TIMEOUT, MASK_ARG]),
    ] {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        setup(&mut k);
        assert_eq!(syscall(&mut k, nr, args), Err(RETRY));
        assert_eq!(k.task().signals.mask(), WAIT_MASK);
        assert_eq!(k.task().pending.saved_mask, Some(ORIGINAL_MASK));
        assert_eq!(k.read_timespec(TIMEOUT), Ok(DURATION_NS));

        // Host tests use a fixed clock. Set the stored deadline to now.
        k.task_mut().pending.deadline = Some(memory::nanos());
        assert_eq!(syscall(&mut k, nr, args), Ok(0));
        assert_eq!(k.read_timespec(TIMEOUT), Ok(0));
        assert_eq!(k.task().signals.mask(), ORIGINAL_MASK);
        assert_eq!(k.task().pending.saved_mask, None);

        k.task_mut().pending.deadline = None;
        assert_eq!(syscall(&mut k, nr, args), Ok(0));
        assert_eq!(k.task().pending.deadline, None);
    }
}

#[test]
fn fd_readiness_after_retry_writes_the_original_deadline_remainder() {
    for nr in [PPOLL, PSELECT6] {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        setup(&mut k);
        let table = k.task().fd_table;
        let (read, write) = k
            .files
            .pipe2(&mut k.tables[table], fd::FileLimit::INITIAL, 0)
            .unwrap();
        let args = if nr == PPOLL {
            k.copyout(FDS, &read.to_le_bytes()).unwrap();
            k.copyout(FDS + 4, &POLLIN.to_le_bytes()).unwrap();
            [FDS, 1, TIMEOUT, MASK, 8, 0]
        } else {
            k.copyout(FDS, &(1u64 << read).to_le_bytes()).unwrap();
            [read as usize + 1, FDS, 0, 0, TIMEOUT, MASK_ARG]
        };
        assert_eq!(syscall(&mut k, nr, args), Err(RETRY));
        assert_eq!(
            k.task().pending.deadline,
            Some(memory::nanos() + DURATION_NS)
        );
        assert_eq!(k.files.pipe_write(&k.tables[table], write, b"x"), Ok(1));

        // Model elapsed time, and verify the retry skips a changed timeout.
        k.task_mut().pending.deadline = Some(memory::nanos() + REMAINING_NS);
        k.copyout(TIMEOUT + 8, &0u64.to_le_bytes()).unwrap();
        assert_eq!(syscall(&mut k, nr, args), Ok(1));
        assert_eq!(k.read_timespec(TIMEOUT), Ok(REMAINING_NS));
        assert_eq!(k.task().signals.mask(), ORIGINAL_MASK);
        assert_eq!(k.task().pending.saved_mask, None);
        if nr == PPOLL {
            let mut revents = [0; 2];
            k.copyin(FDS + 6, &mut revents).unwrap();
            assert_eq!(u16::from_le_bytes(revents), POLLIN);
        }
    }
}

#[test]
fn a_read_only_timeout_keeps_the_success_result_and_restores_the_mask() {
    const READ_ONLY: usize = USER + PAGE;
    for (nr, args) in [
        (PPOLL, [0, 0, READ_ONLY, MASK, 8, 0]),
        (PSELECT6, [0, 0, 0, 0, READ_ONLY, MASK_ARG]),
    ] {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        setup(&mut k);
        let mut bytes = [0; 16];
        bytes[8..].copy_from_slice(&DURATION_NS.to_le_bytes());
        let mm = k.task().mm;
        k.memory
            .map(
                k.spaces[mm].space.as_mut().unwrap(),
                READ_ONLY,
                READ_ONLY + PAGE,
                memory::Perm::Read,
                &bytes,
            )
            .unwrap();
        assert_eq!(syscall(&mut k, nr, args), Err(RETRY));
        k.task_mut().pending.deadline = Some(memory::nanos());
        assert_eq!(syscall(&mut k, nr, args), Ok(0));
        assert_eq!(k.read_timespec(READ_ONLY), Ok(DURATION_NS));
        assert_eq!(k.task().signals.mask(), ORIGINAL_MASK);
        assert_eq!(k.task().pending.saved_mask, None);
    }
}

#[test]
fn interruption_reports_eintr_and_sigreturn_restores_the_original_mask() {
    const CODE: usize = USER + PAGE;
    const HANDLER: usize = CODE;
    const RESTORER: usize = CODE + 16;
    const RETURN_PC: usize = CODE + 32;
    const STACK: usize = CODE + PAGE;
    const STACK_END: usize = STACK + 2 * PAGE;
    for (nr, args) in [
        (PPOLL, [0, 0, TIMEOUT, MASK, 8, 0]),
        (PSELECT6, [0, 0, 0, 0, TIMEOUT, MASK_ARG]),
    ] {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        setup(&mut k);
        let mm = k.task().mm;
        k.memory
            .map(
                k.spaces[mm].space.as_mut().unwrap(),
                CODE,
                CODE + PAGE,
                memory::Perm::Execute,
                &[],
            )
            .unwrap();
        k.memory
            .map(
                k.spaces[mm].space.as_mut().unwrap(),
                STACK,
                STACK_END,
                memory::Perm::Write,
                &[],
            )
            .unwrap();
        let regs = &mut k.task_mut().ctx_mut().regs;
        regs.pc = RETURN_PC;
        regs.sp = STACK_END - 16;
        k.process_mut()
            .dispositions
            .set_action(
                SIGNAL,
                Action {
                    handler: HANDLER,
                    flags: SA_RESTART | SA_RESTORER,
                    restorer: RESTORER,
                    mask: 0,
                },
            )
            .unwrap();
        assert_eq!(syscall(&mut k, nr, args), Err(RETRY));
        let native_nr = if cfg!(keruba_x86) { nr.1 } else { nr.0 };
        k.task_mut().pending.park(Call {
            num: native_nr,
            args,
        });
        k.task_mut().pending.deadline = Some(memory::nanos() + REMAINING_NS);
        k.queue_local(0, SignalInfo::new(SIGNAL, 0)).unwrap();

        k.deliver();
        assert_eq!(k.task().ctx().regs.pc, HANDLER);
        assert_eq!(k.read_timespec(TIMEOUT), Ok(REMAINING_NS));
        assert!(k.task().pending.is_none());
        assert_eq!(k.task().pending.deadline, None);
        assert_eq!(k.task().signals.mask(), ORIGINAL_MASK | WAIT_MASK);

        // The x86 handler's ret has popped the restorer before sigreturn.
        #[cfg(keruba_x86)]
        {
            k.task_mut().ctx_mut().regs.sp += 8;
        }
        assert_eq!(syscall(&mut k, SIGRETURN, [0; 6]), Err(RESUME));
        assert_eq!(k.task().ctx().regs.pc, RETURN_PC);
        assert_eq!(k.task().ctx().regs.x[0] as isize, -4);
        assert_eq!(k.task().signals.mask(), ORIGINAL_MASK);
        assert_eq!(k.task().pending.saved_mask, None);
    }
}
