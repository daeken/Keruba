//! Retry state belongs to one thread. We keep native registers for
//! re-entry and use the decoded operation for signal and timeout semantics.
//! A retry joins the same enrolled operation. A short transfer is a
//! completed call, never a saved prefix.
use crate::{Call, Kernel, Task, futex};
use futex::{Wait, cancel};
use keruba_linux::signal::{self, Action, SA_RESTART};

mod restart;
const _: () = assert!(SA_RESTART == 0x1000_0000);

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
}

impl Operation {
    fn linux_number(self) -> Option<usize> {
        match self {
            Self::Linux(num) => Some(num),
            #[cfg(keruba_x86)]
            _ => None,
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
    // A blocked AF_UNIX stream receive snapshots even an unlimited timeout.
    #[cfg(keruba_network)]
    pub unix_receiving: bool,
    #[cfg(feature = "xavier-kms")]
    pub vblank: Option<keruba_linux::drm::vblank::Wait>,
    pub saved_mask: Option<u64>,
    pub futex: Option<futex::Wait>,
    pub pi: Option<futex::pi::Wait>,
    #[cfg(keruba_net_client)]
    pub connect: Option<crate::net::ConnectWait>,
}

impl Pending {
    pub const EMPTY: Self = Self {
        blocked: None,
        deadline: None,
        #[cfg(keruba_network)]
        unix_receiving: false,
        #[cfg(feature = "xavier-kms")]
        vblank: None,
        saved_mask: None,
        futex: None,
        pi: None,
        #[cfg(keruba_net_client)]
        connect: None,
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
        // LOCK_PI and LOCK_PI2 carry absolute deadlines, so retrying
        // the original operation never extends the timeout.
        let pi = self.task_mut().pending.pi.take().is_some();
        let restart = restart::interrupt(
            &mut self.task_mut().pending.futex,
            operation.linux_number(),
            action.flags,
        ) || (pi && action.flags & SA_RESTART != 0);
        // A caught signal interrupts a timed socket receive even with SA_RESTART.
        #[cfg(keruba_network)]
        let restart = restart
            && !(self.task().pending.unix_receiving && self.task().pending.deadline.is_some());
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
        #[cfg(keruba_network)]
        {
            task.pending.unix_receiving = false;
        }
        #[cfg(feature = "xavier-kms")]
        {
            task.pending.vblank = None;
        }
        #[cfg(keruba_net_client)]
        {
            // The socket owns the attempt across the handler. A restarted
            // connect reenters through the common socket state.
            task.pending.connect = None;
        }
        if operation == Operation::Linux(137) {
            // Timed signal waits restore immediately. For suspend and poll,
            // the old mask must instead be restored by the signal frame.
            task.restore_wait_mask();
        }
        let regs = &mut task.ctx_mut().regs;
        restart::restore_interrupted(
            &mut regs.pc,
            &mut regs.x,
            cfg!(keruba_x86),
            native.num,
            native.args,
            errno,
        )
    }
}

#[cfg(test)]
mod tests;
