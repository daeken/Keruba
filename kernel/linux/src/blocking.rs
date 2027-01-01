//! Retry state belongs to one thread. We keep native registers for
//! re-entry and use the decoded operation for signal and timeout semantics.
//! RETRY is only legal before any externally visible progress. In
//! particular a short transfer is a completed call, never a saved prefix.
use crate::{Call, Kernel, Task, futex};
use keruba_linux::signal::{self, Action};

const EINTR: i32 = 4;

/// Decode v2 once for both the transfer backend and the restart policy.
/// Both LP64 ABIs pass the full position in argument 3.
pub(crate) fn transfer_number(num: usize, offset: usize) -> usize {
    match (num, offset) {
        (286, usize::MAX) => 65,
        (287, usize::MAX) => 66,
        (286, _) => 69,
        (287, _) => 70,
        _ => num,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Linux(usize),
    #[cfg(keruba_x86)]
    Select,
    #[cfg(keruba_x86)]
    Poll,
    #[cfg(keruba_x86)]
    Pause,
    #[cfg(keruba_x86)]
    Other,
}

impl Call {
    pub(crate) fn operation(self) -> Operation {
        #[cfg(not(keruba_x86))]
        let number = self.num;
        #[cfg(keruba_x86)]
        let number = match self.num {
            7 => return Operation::Poll,
            23 => return Operation::Select,
            34 => return Operation::Pause,
            72 => 25,  // fcntl
            232 => 22, // epoll_wait
            n => match crate::x86_abi::common_number(n) {
                Some(num) => num,
                None => return Operation::Other,
            },
        };
        Operation::Linux(transfer_number(number, self.args[3]))
    }

    fn rewind(self, task: &mut Task) -> Result<(), i32> {
        let regs = &mut task.ctx_mut().regs;
        #[cfg(keruba_x86)]
        {
            regs.pc = regs.pc.checked_sub(2).ok_or(14)?;
            regs.x[0] = self.num;
            regs.x[1..7].copy_from_slice(&self.args);
        }
        #[cfg(not(keruba_x86))]
        {
            regs.pc = regs.pc.checked_sub(4).ok_or(14)?;
            regs.x[8] = self.num;
            regs.x[..6].copy_from_slice(&self.args);
        }
        Ok(())
    }
}

impl Operation {
    fn restart(self, action: Action, untimed_futex: bool) -> bool {
        if action.flags & signal::SA_RESTART == 0 {
            return false;
        }
        match self {
            // File locks, transfers, child waits, socket operations without
            // timeouts. Multiplexers, sleeps and signal waits return EINTR.
            Self::Linux(25 | 32 | 63..=71 | 95 | 202 | 203 | 206 | 207 | 211 | 212 | 242 | 260) => {
                true
            }
            // futex_wait takes an absolute deadline. Linux restarts the
            // single-word syscall even with a timeout, unlike futex(2).
            Self::Linux(455) => true,
            Self::Linux(98) => untimed_futex,
            _ => false,
        }
    }

    pub(crate) fn remainder(self, kernel: &mut Kernel<'_>, args: [usize; 6]) -> Result<(), i32> {
        match self {
            Self::Linux(num) => kernel.sleep_remainder(num, args),
            #[cfg(keruba_x86)]
            Self::Select => {
                let _ = kernel.select_remainder(args[4]);
                Ok(())
            }
            #[cfg(keruba_x86)]
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy)]
struct Blocked {
    native: Call,
    operation: Operation,
}

/// The syscall handlers set up the deadline, mask and futex before parking.
/// Taking the call for a retry retains all three until final completion.
pub(crate) struct Pending {
    blocked: Option<Blocked>,
    pub deadline: Option<u64>,
    pub saved_mask: Option<u64>,
    pub futex: Option<futex::Wait>,
}

impl Pending {
    pub const EMPTY: Self = Self {
        blocked: None,
        deadline: None,
        saved_mask: None,
        futex: None,
    };

    pub fn is_some(&self) -> bool {
        self.blocked.is_some()
    }

    pub fn is_none(&self) -> bool {
        self.blocked.is_none()
    }

    pub fn park(&mut self, call: Call) {
        debug_assert!(self.is_none());
        self.blocked = Some(Blocked {
            native: call,
            operation: call.operation(),
        });
    }

    pub fn take(&mut self) -> Option<Call> {
        self.blocked.take().map(|b| b.native)
    }
}

impl Task {
    pub(crate) fn restore_wait_mask(&mut self) {
        if let Some(mask) = self.pending.saved_mask.take() {
            self.signals
                .set_mask(signal::SIG_SETMASK, mask)
                .expect("saved signal mask");
        }
    }

    pub(crate) fn finish_wait(&mut self) {
        self.restore_wait_mask();
        self.pending = Pending::EMPTY;
    }
}

impl Kernel<'_> {
    pub(crate) fn signal_wait_ready(&self) -> bool {
        let Some(Blocked {
            native,
            operation: Operation::Linux(137),
        }) = self.task().pending.blocked
        else {
            return false;
        };
        let mut bytes = [0; 8];
        // Complete a synchronous wait before choosing a handler if another
        // signal arrives at the same time. Recheck the pointer on retry.
        self.copyin(native.args[0], &mut bytes).is_ok()
            && self.pending_signals() & signal::signalfd_mask(u64::from_le_bytes(bytes)) != 0
    }

    pub(crate) fn interrupt_pending(&mut self, action: Action) -> Result<(), i32> {
        let Some(Blocked { native, operation }) = self.task_mut().pending.blocked.take() else {
            return Ok(());
        };
        let restart = operation.restart(action, self.cancel_futex());
        let errno = if restart {
            None
        } else {
            Some(
                operation
                    .remainder(self, native.args)
                    .err()
                    .unwrap_or(EINTR),
            )
        };
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::signal(self.current, errno);
        let task = self.task_mut();
        task.pending.deadline = None;
        if operation == Operation::Linux(137) {
            // Timed signal waits restore immediately. For suspend and poll,
            // the old mask must instead be restored by the signal frame.
            task.restore_wait_mask();
        }
        if let Some(errno) = errno {
            task.ctx_mut().regs.x[0] = (-(errno as isize)) as usize;
            Ok(())
        } else {
            native.rewind(task)
        }
    }
}

#[cfg(test)]
mod tests;
