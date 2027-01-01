//! Legacy process CPU timers. Like the CPU clocks, both timers see the
//! sum of completed task intervals, including work done before a join.
use super::{EINVAL, Kernel, NS_PER_SEC, NS_PER_USEC, time_bytes};
use crate::{GroupId, procfs::Usage};
use keruba_linux::signal::SignalInfo;

// The two Linux references report a 250 Hz virtual/profiling clock.
pub(super) const CPU_TICK: u64 = NS_PER_SEC / 250;
const SIGVTALRM: u8 = 26;
const SIGPROF: u8 = 27;
const SI_KERNEL: i32 = 128;

#[derive(Clone, Copy)]
pub(super) enum CpuClock {
    Virtual,
    Profile,
}

impl CpuClock {
    pub(super) fn parse(which: i32) -> Result<Self, i32> {
        match which {
            1 => Ok(Self::Virtual),
            2 => Ok(Self::Profile),
            _ => Err(EINVAL),
        }
    }

    fn sample(self, usage: Usage) -> u64 {
        match self {
            Self::Virtual => usage.user_time_ns(),
            Self::Profile => usage.cpu_time_ns(),
        }
    }
}

#[derive(Clone, Copy)]
struct Timer {
    // Absolute process CPU time. A nonzero duration always adds at
    // least one tick, leaving zero available to mean disarmed.
    expires: u64,
    interval: u64,
}

impl Timer {
    const EMPTY: Self = Self {
        expires: 0,
        interval: 0,
    };

    fn read(self, now: u64) -> [u8; 32] {
        let left = if self.expires == 0 {
            0
        } else if self.expires <= now {
            // Due at the next accounting sample, still armed.
            CPU_TICK
        } else {
            self.expires - now
        };
        let mut out = [0; 32];
        out[..16].copy_from_slice(&time_bytes(self.interval, NS_PER_USEC));
        out[16..].copy_from_slice(&time_bytes(left, NS_PER_USEC));
        out
    }

    fn set(&mut self, now: u64, duration: u64, interval: u64) {
        // set_cpu_itimer adds a tick to the initial delay only.
        // Retain a supplied interval even when the timer is disabled.
        self.interval = interval.min(i64::MAX as u64);
        self.expires = if duration == 0 {
            0
        } else {
            now.saturating_add(duration.min(i64::MAX as u64))
                .saturating_add(CPU_TICK)
        };
    }

    fn expire(&mut self, now: u64) -> bool {
        if self.expires == 0 || self.expires > now {
            return false;
        }
        // Like Linux, advance one period per sample. Standard signals
        // coalesce. Never wrap the deadline or loop over missed ticks.
        self.expires = if self.interval == 0 {
            0
        } else {
            self.expires.checked_add(self.interval).unwrap_or(0)
        };
        true
    }
}

pub(crate) struct CpuTimers {
    user: Timer,
    profile: Timer,
}

impl CpuTimers {
    pub(crate) const EMPTY: Self = Self {
        user: Timer::EMPTY,
        profile: Timer::EMPTY,
    };

    fn timer(&mut self, clock: CpuClock) -> &mut Timer {
        match clock {
            CpuClock::Virtual => &mut self.user,
            CpuClock::Profile => &mut self.profile,
        }
    }
}

impl Kernel<'_> {
    pub(super) fn cpu_itimer(
        &mut self,
        which: i32,
        update: Option<(u64, u64)>,
    ) -> Result<[u8; 32], i32> {
        let clock = CpuClock::parse(which)?;
        let now = clock.sample(self.process_usage(self.task().group));
        let timer = self.process_mut().cpu_timers.timer(clock);
        let old = timer.read(now);
        if let Some((duration, interval)) = update {
            timer.set(now, duration, interval);
        }
        Ok(old)
    }

    /// CPU 0 calls this after charging a user slice or a syscall. The
    /// normal path avoids a usage scan unless the process has a timer.
    pub(crate) fn expire_cpu_timers(&mut self, group: GroupId, user: bool) {
        let timers = &self.processes[group].cpu_timers;
        if timers.profile.expires == 0 && (!user || timers.user.expires == 0) {
            return;
        }
        if self.processes[group].members.is_empty() {
            return;
        }
        let usage = self.process_usage(group);
        let timers = &mut self.processes[group].cpu_timers;
        let prof = timers.profile.expire(usage.cpu_time_ns());
        let virt = user && timers.user.expire(usage.user_time_ns());
        if prof {
            let _ = self.queue_group(group, SignalInfo::new(SIGPROF, SI_KERNEL));
        }
        if virt {
            let _ = self.queue_group(group, SignalInfo::new(SIGVTALRM, SI_KERNEL));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn itimer_deadline_uses_the_first_tick_once_and_keeps_the_phase() {
        let mut timer = Timer::EMPTY;
        timer.set(17, 30_000, 10_000);
        let first = 17 + 30_000 + CPU_TICK;
        assert!(!timer.expire(first - 1));
        assert!(timer.expire(first));
        assert_eq!(timer.expires, first + 10_000);
        let late = first + 25_000;
        assert_eq!(timer.read(late)[16..], time_bytes(CPU_TICK, NS_PER_USEC));
        assert!(timer.expire(late));
        assert_eq!(timer.expires, first + 20_000);
        assert!(timer.expire(late));
        assert!(!timer.expire(late));
        assert_eq!(timer.expires, first + 30_000);
        timer.set(late, 0, 5_000);
        assert_eq!(timer.read(late)[..16], time_bytes(5_000, NS_PER_USEC));
        assert!(!timer.expire(u64::MAX));
    }

    #[test]
    fn itimer_overflow_never_aliases_an_early_expiration() {
        let mut timer = Timer::EMPTY;
        timer.set(u64::MAX - 1, u64::MAX, u64::MAX);
        assert_eq!(timer.expires, u64::MAX);
        assert_eq!(timer.interval, i64::MAX as u64);
        assert!(!timer.expire(u64::MAX - 1));
        assert!(timer.expire(u64::MAX));
        assert!(!timer.expire(u64::MAX));
    }
}

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod abi {
    use super::*;
    use crate::test_support::{USER, kernel, syscall};
    use keruba_linux::layout::PAGE;

    const GET: (usize, usize) = (102, 36);
    const SET: (usize, usize) = (103, 38);

    fn value(interval: u64, duration: u64) -> [u8; 32] {
        let mut bytes = [0; 32];
        bytes[..16].copy_from_slice(&time_bytes(interval, NS_PER_USEC));
        bytes[16..].copy_from_slice(&time_bytes(duration, NS_PER_USEC));
        bytes
    }

    fn current(k: &mut Kernel<'_>, which: usize) -> [u8; 32] {
        assert_eq!(syscall(k, GET, [which, USER, 0, 0, 0, 0]), Ok(0));
        let mut out = [0xaa; 32];
        k.copyin(USER, &mut out).unwrap();
        out
    }

    #[test]
    fn itimer_old_value_fault_happens_after_the_update_and_input_fault_before_it() {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        let bad = USER + PAGE;
        assert_eq!(syscall(&mut k, GET, [3, bad, 0, 0, 0, 0]), Err(EINVAL));
        assert_eq!(syscall(&mut k, SET, [3, bad, 0, 0, 0, 0]), Err(14));
        for which in [1, 2] {
            assert_eq!(current(&mut k, which), [0; 32]);
            k.copyout(USER, &value(5_000, 8_000)).unwrap();
            assert_eq!(syscall(&mut k, SET, [which, USER, bad, 0, 0, 0]), Err(14));
            assert_eq!(syscall(&mut k, SET, [which, bad, 0, 0, 0, 0]), Err(14));
            for offset in [0, 8, 16, 24] {
                let mut invalid = value(0, 0);
                let bad = if offset % 16 == 0 { -1i64 } else { 1_000_000 };
                invalid[offset..offset + 8].copy_from_slice(&bad.to_le_bytes());
                k.copyout(USER, &invalid).unwrap();
                assert_eq!(syscall(&mut k, SET, [which, USER, 0, 0, 0, 0]), Err(EINVAL));
            }
            let expected = value(5_000, 8_000 + CPU_TICK);
            assert_eq!(current(&mut k, which), expected);
            k.copyout(USER, &value(3_000, 0)).unwrap();
            assert_eq!(syscall(&mut k, SET, [which, USER, USER, 0, 0, 0]), Ok(0));
            let mut old = [0; 32];
            k.copyin(USER, &mut old).unwrap();
            assert_eq!(old, expected);
            assert_eq!(current(&mut k, which), value(3_000, 0));
            assert_eq!(syscall(&mut k, SET, [which, 0, 0, 0, 0, 0]), Ok(0));
            assert_eq!(current(&mut k, which), [0; 32]);
        }
    }

    #[test]
    fn itimer_only_profiling_includes_kernel_time_and_both_include_retired_threads() {
        let mut arena = [0; PAGE];
        let mut k = kernel(&mut arena);
        let group = k.task().group;
        let sig = |n: u8| 1u64 << (n - 1);
        for which in [1, 2] {
            k.copyout(USER, &value(0, 1_000)).unwrap();
            assert_eq!(syscall(&mut k, SET, [which, USER, 0, 0, 0, 0]), Ok(0));
        }
        k.process_mut().children.charge_user(0, 9_000_000);
        k.task_mut().usage.charge_user(0, CPU_TICK);
        k.expire_cpu_timers(group, true);
        assert_eq!(k.pending_signals(), 0);
        k.process_mut()
            .departed
            .charge_kernel(crate::memory::nanos() - 1_000);
        k.expire_cpu_timers(group, false);
        assert_eq!(current(&mut k, 2), [0; 32]);
        assert_eq!(current(&mut k, 1), value(0, 1_000));
        assert_eq!(k.pending_signals(), sig(SIGPROF));
        k.process_mut().departed.charge_user(0, 1_000);
        k.expire_cpu_timers(group, true);
        assert_eq!(k.pending_signals(), sig(SIGPROF) | sig(SIGVTALRM));
        for n in [SIGPROF, SIGVTALRM] {
            let info = k.take_matching_signal(sig(n)).unwrap();
            assert_eq!((info.signal, info.code), (n, SI_KERNEL));
        }
        k.expire_cpu_timers(group, true);
        assert_eq!(k.pending_signals(), 0);
    }
}
