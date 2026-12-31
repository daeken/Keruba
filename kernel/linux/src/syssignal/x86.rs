use super::{EFAULT, EINTR, EINVAL, ESRCH, Kernel, RESUME, sig, signal};
use crate::memory::Registers;
use keruba_linux::signal::{Action, SignalInfo, x86};

const SIGSEGV: u8 = 11;
const SI_KERNEL: i32 = 128;
const SI_TKILL: i32 = -6;
const EPERM: i32 = 1;

fn state_of(regs: &Registers) -> x86::UserState {
    x86::UserState {
        gprs: regs.x[..15].try_into().unwrap(),
        sp: regs.sp,
        pc: regs.pc,
        flags: regs.pstate,
        fpu: regs.simd,
    }
}

fn restore(regs: &mut Registers, state: &x86::UserState) {
    regs.x[..15].copy_from_slice(&state.gprs);
    regs.sp = state.sp;
    regs.pc = state.pc;
    regs.pstate = state.flags;
    regs.simd = state.fpu;
}

fn fault_context(regs: &Registers, info: SignalInfo) -> x86::FaultContext {
    if regs.esr < 32 && matches!(info.signal, 4 | 5 | 7 | 8 | 11) && info.code > 0 {
        x86::FaultContext {
            vector: regs.esr,
            error: regs.x[16],
            cr2: if regs.esr == 14 { regs.far } else { 0 },
        }
    } else {
        x86::FaultContext::default()
    }
}

impl Kernel<'_> {
    pub(super) fn signal_wait_ready_x86(&self) -> bool {
        let Some(call) = self.task().pending.filter(|call| call.num == 128) else {
            return false;
        };
        let mut bytes = [0; 8];
        // On wakeup Linux completes a synchronous wait before choosing a
        // handler, including when a second signal becomes pending at once.
        self.copyin(call.args[0], &mut bytes).is_ok()
            && self.pending_signals() & signal::signalfd_mask(u64::from_le_bytes(bytes)) != 0
    }

    pub(super) fn sigaltstack_x86(&mut self, new: usize, out: usize) -> Result<usize, i32> {
        let sp = self.task().ctx().regs.sp;
        let old = self.task().signals.alternate_stack().status(sp);
        if new != 0 {
            let mut bytes = [0; x86::STACK_BYTES];
            self.copyin(new, &mut bytes)?;
            self.task_mut()
                .signals
                .set_alternate_stack(x86::SignalStack::decode(&bytes), sp)?;
        }
        if out != 0 {
            self.copyout(out, &old.encode())?;
        }
        Ok(0)
    }

    pub(super) fn sigqueue_x86(
        &mut self,
        group: Option<i32>,
        pid: i32,
        number: usize,
        addr: usize,
    ) -> Result<usize, i32> {
        // LP64 kernel_siginfo has a 16-byte preamble and a 32-byte union.
        let mut bytes = [0; 48];
        self.copyin(addr, &mut bytes)?;
        if group.is_some_and(|group| group <= 0 || pid <= 0) {
            return Err(EINVAL);
        }
        let s = sig(number, true)?;
        let code = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
        if (code >= 0 || code == SI_TKILL) && self.process().pid != pid {
            return Err(EPERM);
        }
        if pid <= 0 {
            return Err(ESRCH);
        }
        let mut info = SignalInfo::new(s, code);
        info.errno = i32::from_le_bytes(bytes[4..8].try_into().unwrap());
        info.payload[..32].copy_from_slice(&bytes[16..]);
        if group.is_some() {
            self.send_thread(group, pid, info)?;
        } else {
            self.send(pid, info)?;
        }
        Ok(0)
    }

    pub(super) fn sigreturn_x86(&mut self) -> Result<usize, i32> {
        match self.read_signal_context_x86() {
            Ok((saved, sp)) => {
                let task = self.task_mut();
                task.signals.set_mask(signal::SIG_SETMASK, saved.mask)?;
                // Linux ignores the invalid-value errors from restoring the
                // saved alternate stack. The reads themselves must succeed.
                let _ = task.signals.set_alternate_stack(saved.alt, sp);
                restore(&mut task.ctx_mut().regs, &saved.state);
            }
            Err(_) => {
                self.task_mut().ctx_mut().regs.x[0] = 0;
                self.bad_frame_x86(None);
            }
        }
        Err(RESUME)
    }

    fn read_signal_context_x86(&self) -> Result<(x86::SavedContext, usize), i32> {
        let regs = &self.task().ctx().regs;
        let sp = regs.sp;
        // The handler's `ret` has already popped the restorer word.
        let base = sp.checked_sub(8).ok_or(EFAULT)?;
        let mut frame = [0; x86::CONTEXT_BYTES];
        self.copyin(base, &mut frame)?;
        let mut saved = x86::decode_context(&frame)?;
        let mxcsr_mask = x86::mxcsr_mask(&regs.simd);
        saved.state.fpu = if saved.fp == 0 {
            x86::initial_fpu(mxcsr_mask)
        } else {
            if saved.fp & 15 != 0 {
                return Err(EFAULT);
            }
            let mut bytes = [0; x86::FP_BYTES];
            self.copyin(saved.fp, &mut bytes)?;
            x86::decode_fpu(bytes, mxcsr_mask)?
        };
        Ok((saved, sp))
    }

    pub(super) fn bad_frame_x86(&mut self, delivering: Option<u8>) -> bool {
        if delivering != Some(SIGSEGV)
            && self.process().dispositions.action(SIGSEGV).unwrap().handler > signal::SIG_IGN
            && self.task().signals.mask() & (1 << (SIGSEGV - 1)) == 0
            && self
                .queue_local(self.current, SignalInfo::new(SIGSEGV, SI_KERNEL))
                .is_ok()
        {
            true
        } else {
            self.exit_current(SIGSEGV as u32);
            false
        }
    }

    pub(super) fn deliver_x86(&mut self, info: SignalInfo, action: Action) -> Result<(), i32> {
        self.interrupt_pending_x86(action)?;
        let task = self.task();
        let mask = task.saved_mask.unwrap_or_else(|| task.signals.mask());
        let regs = &task.ctx().regs;
        let state = state_of(regs);
        let alt = task.signals.alternate_stack();
        let addresses = x86::FrameAddresses::new(state.sp, alt, action)?;
        let next = x86::handler_state(&state, addresses.base, action, info)?;
        let saved = x86::SavedContext {
            state,
            alt,
            mask,
            fp: addresses.fp,
        };
        let mut frame = [0; x86::FRAME_BYTES];
        x86::encode_frame(&mut frame, action, info, &saved, fault_context(regs, info))?;
        let frame_len = if action.flags & signal::SA_SIGINFO != 0 {
            x86::FRAME_BYTES
        } else {
            x86::CONTEXT_BYTES
        };
        let fp = x86::encode_fpu(&state.fpu);
        self.check_write(addresses.base, frame_len)?;
        self.check_write(addresses.fp, fp.len())?;
        self.copyout(addresses.base, &frame[..frame_len])?;
        self.copyout(addresses.fp, &fp)?;
        self.begin_handler(info.signal, action)?;
        let task = self.task_mut();
        task.saved_mask = None;
        restore(&mut task.ctx_mut().regs, &next);
        Ok(())
    }

    fn interrupt_pending_x86(&mut self, action: Action) -> Result<(), i32> {
        let Some(call) = self.task_mut().pending.take() else {
            return Ok(());
        };
        let restart_futex = self.cancel_futex();
        if x86::restart_after_handler(call.num, action)
            || (restart_futex && action.flags & signal::SA_RESTART != 0)
        {
            let regs = &mut self.task_mut().ctx_mut().regs;
            regs.pc = regs.pc.checked_sub(2).ok_or(EFAULT)?;
            regs.x[0] = call.num;
            regs.x[1..7].copy_from_slice(&call.args);
        } else {
            let errno = self
                .sleep_remainder_x86(call.num, call.args)
                .err()
                .unwrap_or(EINTR);
            self.task_mut().ctx_mut().regs.x[0] = (-(errno as isize)) as usize;
        }
        self.task_mut().deadline = None;
        if call.num == 128
            && let Some(old) = self.task_mut().saved_mask.take()
        {
            // A timed signal wait restores its mask before interrupt delivery.
            self.task_mut().signals.set_mask(signal::SIG_SETMASK, old)?;
        }
        Ok(())
    }
}
