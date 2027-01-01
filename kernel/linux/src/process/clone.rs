//! Decode both Linux clone interfaces before reserving any task, PID
//! or file reference. Waitable children share the same publication path.
use super::*;

const PROCESS_FLAGS: usize =
    VM | CLONE_FILES | VFORK | PIDFD | SETTLS | PARENT_SETTID | CHILD_SETTID | CHILD_CLEARTID;

pub(super) struct Waitable {
    pub(super) flags: usize,
    pub(super) sp: usize,
    pub(super) ptid: usize,
    pub(super) pidfd: usize,
    pub(super) tls: usize,
    pub(super) ctid: usize,
}

impl Kernel<'_> {
    pub(super) fn clone_process(&mut self, args: [usize; 6]) -> Result<usize> {
        let [flags, sp, ptid, tls, ctid, _] = args;
        if flags & threads::THREAD != 0 {
            return self.clone_thread(args);
        }
        if flags & 0xff != SIGCHLD as usize
            || flags & !(0xff | PROCESS_FLAGS) != 0
            || flags & (PIDFD | PARENT_SETTID) == PIDFD | PARENT_SETTID
        {
            return Err(22);
        }
        self.clone_waitable(Waitable {
            flags: flags & !0xff,
            sp,
            ptid,
            pidfd: ptid,
            tls,
            ctid,
        })
    }

    /// Linux added set_tid and cgroup after the original eight words.
    /// Missing bytes are zero, and unknown extension bytes must be zero.
    pub(super) fn clone3(&mut self, address: usize, size: usize) -> Result<usize> {
        if size < 64 {
            return Err(22);
        }
        if size > 4096 {
            return Err(7);
        }
        let mut raw = [0; 88];
        let n = raw.len().min(size);
        self.copyin(address, &mut raw[..n])?;
        let mut rest = [0; 64];
        let mut cursor = raw.len();
        while cursor < size {
            let chunk = (size - cursor).min(rest.len());
            self.copyin(address.checked_add(cursor).ok_or(14)?, &mut rest[..chunk])?;
            if rest[..chunk].iter().any(|b| *b != 0) {
                return Err(7);
            }
            cursor += chunk;
        }
        let field = |i: usize| usize::from_le_bytes(raw[i * 8..i * 8 + 8].try_into().unwrap());
        let [
            flags,
            pidfd,
            ctid,
            ptid,
            signal,
            stack,
            len,
            tls,
            set_tid,
            count,
            cgroup,
        ] = core::array::from_fn(field);
        let thread = flags & threads::THREAD != 0;
        let extended = set_tid != 0 || count != 0 || cgroup != 0;
        if (stack == 0) != (len == 0) || signal > 64 {
            return Err(22);
        }
        let sp = stack.checked_add(len).ok_or(22)?;
        if thread {
            if signal != 0 || extended || flags & threads::DETACHED != 0 {
                return Err(22);
            }
            return self.clone_thread([flags, sp, ptid, tls, ctid, 0]);
        }
        if flags & 0xff != 0
            || flags & (PIDFD | PARENT_SETTID) == PIDFD | PARENT_SETTID && pidfd == ptid
            || flags & (CLEAR_SIGHAND | threads::SIGHAND) == CLEAR_SIGHAND | threads::SIGHAND
        {
            return Err(22);
        }
        // Keep the existing libc fallback for process features that the
        // kernel cannot yet supply, including namespace and cgroup requests.
        if signal != SIGCHLD as usize || extended || flags & !(PROCESS_FLAGS | CLEAR_SIGHAND) != 0 {
            return Err(38);
        }
        if sp != 0 {
            self.check_write(sp - 1, 1)?;
        }
        self.clone_waitable(Waitable {
            flags,
            sp,
            ptid,
            pidfd,
            tls,
            ctid,
        })
    }
}
