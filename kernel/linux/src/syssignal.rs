//! Syscall integration for the bounded single-thread signal model.
use crate::{Kernel, RESUME, RETRY, State};
#[cfg(not(keruba_x86))]
use keruba_linux::signal::UserState;
use keruba_linux::signal::{self, Action, SignalInfo};

#[cfg(keruba_x86)]
mod x86;

const ESRCH: i32 = 3;
const EINTR: i32 = 4;
const EAGAIN: i32 = 11;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOSYS: i32 = 38;
fn word(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}
fn put(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes())
}
fn sig(n: usize, allow_zero: bool) -> Result<u8, i32> {
    #[cfg(keruba_x86)]
    let n = n as u32 as usize;
    if n <= 64 && (n != 0 || allow_zero) {
        Ok(n as u8)
    } else {
        Err(EINVAL)
    }
}
fn signed(n: usize) -> i32 {
    n as u32 as i32
}
#[cfg(not(keruba_x86))]
fn state_of(r: &crate::memory::Registers) -> UserState {
    UserState {
        x: r.x,
        sp: r.sp,
        pc: r.pc,
        pstate: r.pstate,
        fpcr: r.fpcr,
        fpsr: r.fpsr,
        simd: r.simd,
    }
}
#[cfg(not(keruba_x86))]
fn restore(r: &mut crate::memory::Registers, s: &UserState) {
    r.x = s.x;
    r.sp = s.sp;
    r.pc = s.pc;
    r.pstate = s.pstate;
    r.fpcr = s.fpcr;
    r.fpsr = s.fpsr;
    r.simd = s.simd;
}
fn default_stopped(sig: u8) -> bool {
    matches!(sig, 19..=22)
}

impl Kernel<'_> {
    pub(crate) fn signal_call(&mut self, n: usize, a: [usize; 6]) -> Result<usize, i32> {
        match n {
            129 => {
                let s = sig(a[1], true)?;
                let info = SignalInfo::user(s, 0, self.process().pid, 0);
                self.send(signed(a[0]), info)?;
                Ok(0)
            }
            130 => {
                let tid = signed(a[0]);
                if tid <= 0 {
                    return Err(EINVAL);
                }
                let s = sig(a[1], true)?;
                let info = SignalInfo::user(s, -6, self.process().pid, 0);
                self.send(tid, info)?;
                Ok(0)
            }
            131 => {
                let group = signed(a[0]);
                let tid = signed(a[1]);
                if group <= 0 || tid <= 0 {
                    return Err(EINVAL);
                }
                if group != tid {
                    return Err(ESRCH);
                }
                let s = sig(a[2], true)?;
                let info = SignalInfo::user(s, -6, self.process().pid, 0);
                self.send(tid, info)?;
                Ok(0)
            }
            #[cfg(keruba_x86)]
            132 => self.sigaltstack_x86(a[0], a[1]),
            #[cfg(not(keruba_x86))]
            132 => {
                // No alternate signal stacks are implemented.
                if a[0] != 0 {
                    let mut b = [0u8; 24];
                    self.copyin(a[0], &mut b)?;
                    let flags = u32::from_le_bytes(b[8..12].try_into().unwrap());
                    if flags != 2 {
                        return Err(ENOSYS);
                    }
                }
                if a[1] != 0 {
                    let mut b = [0u8; 24];
                    b[8..12].copy_from_slice(&2u32.to_le_bytes());
                    self.copyout(a[1], &b)?;
                }
                Ok(0)
            }
            133 => {
                // sigsuspend's previous mask is restored by rt_sigreturn.
                if a[1] != 8 {
                    return Err(EINVAL);
                }
                if self.task().saved_mask.is_none() {
                    let mut b = [0u8; 8];
                    self.copyin(a[0], &mut b)?;
                    let mask = word(&b, 0);
                    let old = self
                        .task_mut()
                        .signals
                        .set_mask(signal::SIG_SETMASK, mask)?;
                    self.task_mut().saved_mask = Some(old);
                }
                Err(RETRY)
            }
            134 => {
                if a[3] != 8 {
                    return Err(EINVAL);
                }
                let s = sig(a[0], false)?;
                let new = if a[1] != 0 {
                    let mut b = [0u8; 32];
                    self.copyin(a[1], &mut b)?;
                    Some(Action {
                        handler: word(&b, 0) as usize,
                        flags: word(&b, 8),
                        restorer: word(&b, 16) as usize,
                        mask: word(&b, 24),
                    })
                } else {
                    None
                };
                let old = self.task().signals.action(s)?;
                if new.is_some() && (s == signal::SIGKILL || s == signal::SIGSTOP) {
                    return Err(EINVAL);
                }
                #[cfg(keruba_x86)]
                if let Some(new) = new {
                    self.task_mut().signals.set_action(s, new)?;
                }
                if a[2] != 0 {
                    let mut b = [0u8; 32];
                    put(&mut b, 0, old.handler as u64);
                    put(&mut b, 8, old.flags);
                    put(&mut b, 16, old.restorer as u64);
                    put(&mut b, 24, old.mask);
                    self.copyout(a[2], &b)?;
                }
                #[cfg(not(keruba_x86))]
                if let Some(new) = new {
                    self.task_mut().signals.set_action(s, new)?;
                }
                Ok(0)
            }
            135 => {
                if a[3] != 8 {
                    return Err(EINVAL);
                }
                let new = if a[1] != 0 {
                    let mut b = [0u8; 8];
                    self.copyin(a[1], &mut b)?;
                    let how = if cfg!(keruba_x86) {
                        signed(a[0]) as usize
                    } else {
                        a[0]
                    };
                    if how > 2 {
                        return Err(EINVAL);
                    }
                    Some(word(&b, 0))
                } else {
                    None
                };
                let old = self.task().signals.mask();
                #[cfg(keruba_x86)]
                if let Some(new) = new {
                    self.task_mut().signals.set_mask(signed(a[0]), new)?;
                }
                if a[2] != 0 {
                    self.copyout(a[2], &old.to_le_bytes())?;
                }
                #[cfg(not(keruba_x86))]
                if let Some(new) = new {
                    self.task_mut().signals.set_mask(a[0] as i32, new)?;
                }
                Ok(0)
            }
            136 => {
                if a[1] > 8 || (!cfg!(keruba_x86) && a[1] != 8) {
                    return Err(EINVAL);
                }
                let pending = self.task().signals.pending() & self.task().signals.mask();
                if a[1] != 0 {
                    self.copyout(a[0], &pending.to_le_bytes()[..a[1]])?;
                }
                Ok(0)
            }
            137 => {
                if a[3] != 8 {
                    return Err(EINVAL);
                }
                let mut set = [0u8; 8];
                self.copyin(a[0], &mut set)?;
                let wanted = word(&set, 0);
                let duration = if a[2] != 0 {
                    let mut b = [0u8; 16];
                    self.copyin(a[2], &mut b)?;
                    let seconds = word(&b, 0) as i64;
                    let nanos = word(&b, 8) as i64;
                    if seconds < 0 || !(0..1_000_000_000).contains(&nanos) {
                        return Err(EINVAL);
                    }
                    let duration = (seconds as u64)
                        .checked_mul(1_000_000_000)
                        .and_then(|x| x.checked_add(nanos as u64))
                        .ok_or(EINVAL)?;
                    Some(duration)
                } else {
                    None
                };
                if let Some(info) = self.task_mut().signals.take_matching(wanted) {
                    if let Some(old) = self.task_mut().saved_mask.take() {
                        self.task_mut().signals.set_mask(signal::SIG_SETMASK, old)?;
                    }
                    self.task_mut().deadline = None;
                    if a[1] != 0 {
                        self.copyout(a[1], &info.encode())?;
                    }
                    return Ok(info.signal as usize);
                }
                if self.task().saved_mask.is_none() {
                    if duration == Some(0) {
                        return Err(EAGAIN);
                    }
                    let deadline = match duration {
                        Some(d) => Some(crate::memory::nanos().checked_add(d).ok_or(EINVAL)?),
                        None => None,
                    };
                    let old = self
                        .task_mut()
                        .signals
                        .set_mask(signal::SIG_BLOCK, wanted)?;
                    self.task_mut().saved_mask = Some(old);
                    self.task_mut().deadline = deadline;
                }
                if self
                    .task()
                    .deadline
                    .is_some_and(|d| crate::memory::nanos() >= d)
                {
                    let old = self.task_mut().saved_mask.take().unwrap();
                    self.task_mut().signals.set_mask(signal::SIG_SETMASK, old)?;
                    self.task_mut().deadline = None;
                    return Err(EAGAIN);
                }
                Err(RETRY)
            }
            #[cfg(keruba_x86)]
            138 => self.sigqueue_x86(None, signed(a[0]), a[1], a[2]),
            #[cfg(keruba_x86)]
            240 => self.sigqueue_x86(Some(signed(a[0])), signed(a[1]), a[2], a[3]),
            #[cfg(keruba_x86)]
            1001 => Err(RETRY), // x86-64 pause
            #[cfg(keruba_x86)]
            139 => self.sigreturn_x86(),
            #[cfg(not(keruba_x86))]
            139 => {
                let base = self.task().ctx().regs.sp;
                let mut bytes = [0u8; signal::FRAME_BYTES];
                let decoded = self
                    .copyin(base, &mut bytes)
                    .and_then(|_| signal::decode_frame(&bytes, base));
                match decoded {
                    Ok((state, mask)) => {
                        self.task_mut()
                            .signals
                            .set_mask(signal::SIG_SETMASK, mask)?;
                        restore(&mut self.task_mut().ctx_mut().regs, &state);
                    }
                    Err(_) => self.exit_current(11),
                }
                Err(RESUME)
            }
            _ => Err(ENOSYS),
        }
    }
    /// Queue to a PID, caller's process group (0), all permitted (-1), or a
    /// negative process-group ID. Only CPU 0 updates signal queues. For a
    /// running worker, delivery waits until it returns the task's context.
    pub(crate) fn send(&mut self, pid: i32, info: SignalInfo) -> Result<(), i32> {
        sig(info.signal as usize, true)?;
        let caller = self.process().pid;
        let pgid = self.process().pgid;
        let mut found = false;
        let mut accepted = false;
        let mut failure = None;
        for i in 0..self.tasks.len() {
            let t = &self.tasks[i];
            if matches!(t.state, State::Free) || !t.leader() {
                continue;
            }
            let selected = if pid > 0 {
                t.tid == pid
            } else if pid == 0 {
                self.processes[t.group].pgid == pgid
            } else if pid == -1 {
                t.tid != 1 && t.tid != caller
            } else {
                pid.checked_neg()
                    .is_some_and(|p| self.processes[t.group].pgid == p)
            };
            if !selected {
                continue;
            }
            found = true;
            if info.signal == 0 || matches!(t.state, State::Zombie(_)) {
                accepted = true;
                continue;
            }
            // SIGCONT cancels queued job-control stops and a stop cancels
            // queued SIGCONT, including when one disposition is ignored.
            if info.signal == 18 {
                for s in 19..=22 {
                    let _ = self.tasks[i].signals.discard(s);
                }
            } else if matches!(info.signal, 19..=22) {
                let _ = self.tasks[i].signals.discard(18);
            }
            let stopped = matches!(self.tasks[i].state, State::Stopped);
            if stopped && matches!(info.signal, 9 | 18) {
                self.tasks[i].state = State::Live;
            }
            if stopped && info.signal == 18 {
                self.processes[self.tasks[i].group].stop_event = Some(0xffff);
                let parent = self.processes[self.tasks[i].group].ppid;
                let child = self.tasks[i].group.pid;
                self.child_event(parent, child, 6, 18);
            }
            match self.tasks[i].signals.queue(info) {
                Ok(()) => accepted = true,
                Err(e) => failure = Some(e),
            }
        }
        if !found {
            Err(ESRCH)
        } else if accepted {
            Ok(())
        } else {
            Err(failure.unwrap_or(EAGAIN))
        }
    }
    fn child_event(&mut self, parent: i32, child: i32, code: i32, status: i32) {
        if let Some(i) = self
            .tasks
            .iter()
            .position(|t| t.tid == parent && !matches!(t.state, State::Free | State::Zombie(_)))
        {
            let action = self.tasks[i].signals.action(17).unwrap_or_default();
            if action.flags & signal::SA_NOCLDSTOP == 0 {
                let _ = self.tasks[i]
                    .signals
                    .queue(SignalInfo::child(code, child, 0, status));
            }
        }
    }
    /// Deliver pending signals before executing the current task or retrying a
    /// blocked syscall. The caller handles task selection after a stop/exit.
    pub(crate) fn deliver(&mut self) {
        #[cfg(keruba_x86)]
        if self.signal_wait_ready_x86() {
            return;
        }
        loop {
            let Some((info, action)) = self.task_mut().signals.take() else {
                return;
            };
            if action.handler == signal::SIG_IGN
                || (action.handler == signal::SIG_DFL && signal::default_ignored(info.signal))
            {
                continue;
            }
            if action.handler == signal::SIG_DFL {
                if default_stopped(info.signal) {
                    let parent = self.process().ppid;
                    let child = self.process().pid;
                    self.task_mut().state = State::Stopped;
                    self.process_mut().stop_event = Some(((info.signal as u32) << 8) | 0x7f);
                    self.child_event(parent, child, 5, info.signal as i32);
                    return;
                }
                self.exit_current(info.signal as u32);
                return;
            }
            #[cfg(keruba_x86)]
            {
                if self.deliver_x86(info, action).is_ok() || !self.bad_frame_x86(Some(info.signal))
                {
                    return;
                }
            }
            #[cfg(not(keruba_x86))]
            {
                self.deliver_aarch64(info, action);
                return;
            }
        }
    }

    #[cfg(not(keruba_x86))]
    fn deliver_aarch64(&mut self, info: SignalInfo, action: Action) {
        let pending = self.task_mut().pending.take();
        if let Some(call) = pending {
            let restart = action.flags & signal::SA_RESTART != 0
                && matches!(call.num, 32 | 63 | 64 | 95 | 260);
            let errno = self
                .sleep_remainder(call.num, call.args)
                .err()
                .unwrap_or(EINTR);
            let regs = &mut self.task_mut().ctx_mut().regs;
            if restart && regs.pc >= 4 {
                regs.pc -= 4;
                regs.x[..6].copy_from_slice(&call.args);
                regs.x[8] = call.num;
            } else {
                regs.x[0] = (-errno as isize) as usize;
            }
            self.task_mut().deadline = None;
        }
        // Return from the handler restores the saved sigsuspend/poll mask.
        let oldmask = self
            .task_mut()
            .saved_mask
            .take()
            .unwrap_or_else(|| self.task().signals.mask());
        let old = state_of(&self.task().ctx().regs);
        let result = (|| {
            if !self.executable(action.handler) {
                return Err(EFAULT);
            }
            let restorer = if action.flags & signal::SA_RESTORER != 0 {
                action.restorer
            } else {
                crate::exec::TRAMPOLINE
            };
            if !self.executable(restorer) {
                return Err(EFAULT);
            }
            let base = signal::frame_address(old.sp)?;
            let mut bytes = [0u8; signal::FRAME_BYTES];
            signal::encode_frame(&mut bytes, base, info, oldmask, &old)?;
            let next = signal::handler_state(&old, base, info, action, crate::exec::TRAMPOLINE)?;
            self.check_write(base, bytes.len())?;
            self.copyout(base, &bytes)?;
            Ok(next)
        })();
        if let Ok(next) = result
            && self
                .task_mut()
                .signals
                .begin_handler(info.signal, action)
                .is_ok()
        {
            restore(&mut self.task_mut().ctx_mut().regs, &next);
        } else {
            self.exit_current(11);
        }
    }
}
