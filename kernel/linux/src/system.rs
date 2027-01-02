//! Time, credentials and global system queries for the Linux personality.

use crate::{Kernel, RETRY, State, memory};
use keruba_linux::{fd, signal::SignalInfo, vfs::Timespec};

const EPERM: i32 = 1;
const ESRCH: i32 = 3;
const EINVAL: i32 = 22;
const ENOSYS: i32 = 38;
const EOPNOTSUPP: i32 = 95;

// ABI target shared by uname and procfs on both architectures. This is
// an advertised compatibility level, independent of the crate version.
pub(crate) const UTS_SYSNAME: &str = "Linux";
pub(crate) const UTS_RELEASE: &str = "6.12.121-keruba";
pub(crate) const UTS_VERSION: &str = "Keruba Linux personality";

pub(crate) const INITIAL_HOSTNAME: [u8; 64] = {
    let mut bytes = [0; 64];
    bytes
        .first_chunk_mut::<6>()
        .unwrap()
        .copy_from_slice(b"keruba");
    bytes
};

pub(crate) mod caps;
#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
mod clock_tests;
mod cpu_clock;
mod itimer;
pub(crate) use itimer::CpuTimers;
mod limits;
mod policy;
pub(crate) use limits::StackLimit;
mod local;

const NS_PER_SEC: u64 = 1_000_000_000;
const NS_PER_USEC: u64 = 1_000;
const CLOCK_REALTIME: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;
const CLOCK_PROCESS_CPUTIME_ID: i32 = 2;
const CLOCK_THREAD_CPUTIME_ID: i32 = 3;
const CLOCK_MONOTONIC_RAW: i32 = 4;
const CLOCK_REALTIME_COARSE: i32 = 5;
const CLOCK_MONOTONIC_COARSE: i32 = 6;
const CLOCK_BOOTTIME: i32 = 7;
const CLOCK_REALTIME_ALARM: i32 = 8;
const CLOCK_BOOTTIME_ALARM: i32 = 9;
// Match the nominal scheduler timer quantum on both platforms.
const COARSE_QUANTUM_NS: u64 = 2_000_000;
const TIMER_ABSTIME: u32 = 1;
const ITIMER_REAL: i32 = 0;
const SIGALRM: u8 = 14;

const REBOOT_MAGIC: u32 = 0xfee1_dead;
const REBOOT_POWER_OFF: u32 = 0x4321_fedc;

#[derive(Clone, Copy)]
pub(crate) enum RelativeTimeout {
    Timespec(usize),
    #[cfg(keruba_x86)]
    Timeval(usize),
    Milliseconds(i32),
}

// Query clocks do not determine which clocks can create timers or sleeps.
enum ClockQuery {
    Counter { realtime: bool, coarse: bool },
    Cpu(cpu_clock::CpuClock),
}

impl ClockQuery {
    fn parse(clock: i32) -> Result<Self, i32> {
        let (realtime, coarse) = match clock {
            CLOCK_REALTIME | CLOCK_REALTIME_ALARM => (true, false),
            CLOCK_REALTIME_COARSE => (true, true),
            // No frequency correction or suspend. Alarm clocks expose
            // their time bases without offering wakeup timers.
            CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_BOOTTIME | CLOCK_BOOTTIME_ALARM => {
                (false, false)
            }
            CLOCK_MONOTONIC_COARSE => (false, true),
            _ => return cpu_clock::CpuClock::decode(clock).map(Self::Cpu),
        };
        Ok(Self::Counter { realtime, coarse })
    }

    fn resolution(&self) -> u64 {
        if let Self::Cpu(cpu) = self {
            return cpu.resolution();
        }
        let tick = NS_PER_SEC.div_ceil(memory::counter_hz());
        if matches!(self, Self::Counter { coarse: true, .. }) {
            tick.max(COARSE_QUANTUM_NS)
        } else {
            tick
        }
    }
}

impl Kernel<'_> {
    pub(crate) fn system_call(&mut self, num: usize, a: [usize; 6]) -> Result<usize, i32> {
        match num {
            30 | 31 => self.io_priority_call(num == 30, a),
            90 | 91 => self.capability_call(num, a),
            97 => self.unshare(a[0]),
            98 => self.futex(a),
            454..=456 => self.typed_futex(num, a),
            99 => self.set_robust_list(a[0], a[1]),
            100 => self.get_robust_list(a[0] as i32, a[1], a[2]),
            101 => self.nanosleep(CLOCK_MONOTONIC, 0, a[0]),
            102 => self.getitimer(a[0] as i32, a[1]),
            103 => self.setitimer(a[0] as i32, a[1], a[2]),
            112 => {
                if a[0] as i32 != CLOCK_REALTIME {
                    return Err(EINVAL);
                }
                self.set_realtime(self.read_timespec(a[1])?)
            }
            113 => self.clock_gettime(a[0] as i32, a[1]),
            114 => self.clock_getres(a[0] as i32, a[1]),
            115 => self.nanosleep(a[0] as i32, a[1] as u32, a[2]),
            118..=121 | 125 | 126 => self.scheduling(num, a),
            122 | 123 => self.affinity(num == 122, a[0] as i32, a[1] as u32 as usize, a[2]),
            // Every syscall returns through the round-robin dispatcher.
            124 => Ok(0),
            140 | 141 => self.priority_call(num == 140, a),
            142 => self.reboot(a[0] as u32, a[1] as u32, a[2] as u32),
            143 | 145 => keep_ids(&a[..2], true),
            144 | 146 => keep_ids(&a[..1], false),
            147 | 149 => keep_ids(&a[..3], true),
            148 | 150 => self.getresid(a[0], a[1], a[2]),
            // setfsuid and setfsgid always return the prior ID, including
            // when the requested change cannot be applied.
            151 | 152 => Ok(0),
            158 => self.getgroups(a[0] as i32, a[1]),
            159 => self.setgroups(a[0] as i32, a[1]),
            160 => self.uname(a[0]),
            161 => self.set_hostname(a[0], a[1] as i32),
            163 => self.getrlimit(a[0] as u32, a[1]),
            164 => self.setrlimit(a[0] as u32, a[1]),
            167 if matches!(a[0] as i32, 23 | 24 | 27 | 28 | 38 | 39 | 47) => {
                self.capability_call(num, a)
            }
            167 => self.prctl(a[0] as i32, a[1]),
            168 => self.getcpu(a[0], a[1]),
            169 => self.gettimeofday(a[0], a[1]),
            170 => self.settimeofday(a[0], a[1]),
            174..=177 => Ok(0),
            179 => self.sysinfo(a[0]),
            261 => self.prlimit(a[0] as i32, a[1] as u32, a[2], a[3]),
            272 if a[2] as i32 == 0 => self.kcmp_file(a),
            436 => self.close_range(a[0] as u32, a[1] as u32, a[2] as u32),
            _ => Err(ENOSYS),
        }
    }

    fn kcmp_file(&self, a: [usize; 6]) -> Result<usize, i32> {
        // Linux takes task IDs. Even two threads in this process can unshare files.
        let own_table = |tid| {
            let task = &self.tasks[self.find_tid(tid).ok_or(ESRCH)?];
            if task.group != self.task().group {
                return Err(EPERM);
            }
            self.tables.get(task.fd_table).ok_or(9) // EBADF after leader exit
        };
        let left = own_table(a[0] as i32)?;
        let right = own_table(a[1] as i32)?;
        fd::Files::kcmp_file(left, a[3] as i32, right, a[4] as i32)
    }

    fn getcpu(&mut self, cpu: usize, node: usize) -> Result<usize, i32> {
        if cpu != 0 {
            self.check_write(cpu, 4)?;
        }
        if node != 0 {
            self.check_write(node, 4)?;
        }
        if cpu != 0 {
            self.copyout(cpu, &(self.task().last_cpu as u32).to_le_bytes())?;
        }
        if node != 0 {
            self.copyout(node, &0u32.to_le_bytes())?;
        }
        Ok(0)
    }

    fn affinity(&mut self, set: bool, pid: i32, len: usize, addr: usize) -> Result<usize, i32> {
        // The raw AArch64 ABI returns the number of bytes in the kernel
        // mask. The pinned topology fits in one unsigned long.
        const WORD: usize = size_of::<usize>();
        if !set && (len < WORD || !len.is_multiple_of(WORD)) {
            return Err(EINVAL);
        }
        let mut bytes = [0; WORD];
        if set {
            self.copyin(addr, &mut bytes[..len.min(WORD)])?;
        }
        let i = if pid == 0 {
            self.current
        } else {
            self.find_tid(pid).ok_or(ESRCH)?
        };
        if !set {
            self.copyout(addr, &self.tasks[i].affinity.to_le_bytes())?;
            return Ok(WORD);
        }
        let mask = usize::from_le_bytes(bytes) & ((1 << self.cpus) - 1);
        if mask == 0 {
            return Err(EINVAL);
        }
        let task = &mut self.tasks[i];
        // A peer may still be executing under its old mask. The worker
        // never calls back into the dispatcher. Its timer bounds this wait.
        if task.state == State::Live && task.context.is_none() && mask & (1 << task.last_cpu) == 0 {
            self.memory.await_trap(task.last_cpu, i);
        }
        task.affinity = mask;
        Ok(0)
    }

    fn prctl(&mut self, option: i32, arg: usize) -> Result<usize, i32> {
        const PR_SET_PDEATHSIG: i32 = 1;
        const PR_GET_PDEATHSIG: i32 = 2;
        const PR_SET_NAME: i32 = 15;
        const PR_GET_NAME: i32 = 16;
        match (option, arg) {
            (PR_SET_PDEATHSIG, 0..=64) => {
                self.task_mut().parent_death_signal = arg as u8;
                Ok(0)
            }
            (PR_GET_PDEATHSIG, _) => {
                self.copyout(
                    arg,
                    &u32::from(self.task().parent_death_signal).to_le_bytes(),
                )?;
                Ok(0)
            }
            (3, _) | (4, 0) => Ok(0), // PR_GET_DUMPABLE / PR_SET_DUMPABLE
            (4, 1) => Err(EOPNOTSUPP),
            (PR_SET_NAME, _) => {
                let mut name = [0; keruba_linux::TASK_COMM_LEN - 1];
                let n = self.memory.string_prefix(self.space(), arg, &mut name)?;
                self.task_mut().command.set_name(&name[..n]);
                Ok(0)
            }
            (PR_GET_NAME, _) => {
                let name = self.task().command.comm();
                self.copyout(arg, &name)?;
                Ok(0)
            }
            _ => Err(EINVAL),
        }
    }

    pub(crate) fn now(&self) -> Timespec {
        split_time(memory::nanos().saturating_add(self.realtime_offset))
    }

    /// Keruba's initial user namespace has only UID 0. Move the guest
    /// wall clock independently of uptime, the host and the hardware RTC.
    fn set_realtime(&mut self, time: u64) -> Result<usize, i32> {
        self.task().caps.require(caps::SYS_TIME)?;
        let offset = realtime_adjustment(time, memory::nanos())?;
        // Record ticks due under the old offset before canceling or
        // expiring absolute realtime timerfds against the new sample.
        self.advance_event_timers();
        self.realtime_offset = offset;
        self.advance_event_timers();
        Ok(0)
    }

    fn settimeofday(&mut self, tv: usize, tz: usize) -> Result<usize, i32> {
        let mut time = [0; 16];
        if tv != 0 {
            self.copyin(tv, &mut time)?;
        }
        if tz != 0 {
            // The virtual RTC is UTC. Do not silently accept a local RTC
            // offset or change the clock if the timezone is unsupported.
            let mut zone = [0; 8];
            self.copyin(tz, &mut zone)?;
            if zone != [0; 8] {
                return Err(EOPNOTSUPP);
            }
        }
        if tv == 0 {
            return Ok(0);
        }
        self.set_realtime(decode_time(&time, NS_PER_USEC)?)
    }

    fn clock_gettime(&mut self, clock: i32, out: usize) -> Result<usize, i32> {
        let query = ClockQuery::parse(clock)?;
        let time = match query {
            ClockQuery::Cpu(cpu) => cpu.sample(self)?,
            ClockQuery::Counter { realtime, coarse } => {
                let offset = if realtime { self.realtime_offset } else { 0 };
                let now = memory::nanos().saturating_add(offset);
                if coarse {
                    now - now % query.resolution()
                } else {
                    now
                }
            }
        };
        self.copyout(out, &time_bytes(time, 1))?;
        Ok(0)
    }

    fn clock_offset(&self, clock: i32) -> Result<u64, i32> {
        match clock {
            CLOCK_REALTIME => Ok(self.realtime_offset),
            // No frequency correction and no suspend are available in this
            // profile, so all three use the shared physical counter.
            CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_BOOTTIME => Ok(0),
            _ => Err(EINVAL),
        }
    }

    fn clock_getres(&mut self, clock: i32, out: usize) -> Result<usize, i32> {
        let query = ClockQuery::parse(clock)?;
        if let ClockQuery::Cpu(cpu) = query {
            // The null-output form is used by clock_getcpuclockid.
            cpu.target(self, cpu_clock::Query::Resolution)?;
        }
        if out != 0 {
            self.copyout(out, &time_bytes(query.resolution(), 1))?;
        }
        Ok(0)
    }

    fn gettimeofday(&mut self, out: usize, tz: usize) -> Result<usize, i32> {
        if out != 0 {
            self.check_write(out, 16)?;
        }
        if tz != 0 {
            self.check_write(tz, 8)?;
        }
        if out != 0 {
            let time = memory::nanos().saturating_add(self.realtime_offset);
            self.copyout(out, &time_bytes(time, NS_PER_USEC))?;
        }
        if tz != 0 {
            // The RTC and the Linux wall clock are UTC.
            self.copyout(tz, &[0; 8])?;
        }
        Ok(0)
    }

    fn nanosleep(&mut self, clock: i32, flags: u32, request: usize) -> Result<usize, i32> {
        if !matches!(clock, CLOCK_REALTIME | CLOCK_MONOTONIC | CLOCK_BOOTTIME)
            || flags & !TIMER_ABSTIME != 0
        {
            return Err(EINVAL);
        }
        // Keep absolute deadlines in their original clock domain across
        // retries. Relative sleeps must survive a wall-clock adjustment.
        let now = if flags == TIMER_ABSTIME {
            memory::nanos().saturating_add(self.clock_offset(clock)?)
        } else {
            memory::nanos()
        };
        let deadline = match self.task().pending.deadline {
            Some(deadline) => deadline,
            None => {
                let duration = self.read_timespec(request)?;
                let deadline = if flags == TIMER_ABSTIME {
                    duration
                } else {
                    now.saturating_add(duration)
                };
                self.task_mut().pending.deadline = Some(deadline);
                deadline
            }
        };
        if now >= deadline { Ok(0) } else { Err(RETRY) }
    }

    /// Start one relative timeout and keep it across retries.
    pub(crate) fn sleep_deadline(&mut self, timeout: RelativeTimeout) -> Result<bool, i32> {
        let now = memory::nanos();
        let deadline = match self.task().pending.deadline {
            Some(deadline) => deadline,
            None => {
                let duration = match timeout {
                    RelativeTimeout::Timespec(0) => return Ok(false),
                    RelativeTimeout::Timespec(ptr) => self.read_timespec(ptr)?,
                    #[cfg(keruba_x86)]
                    RelativeTimeout::Timeval(0) => return Ok(false),
                    #[cfg(keruba_x86)]
                    RelativeTimeout::Timeval(ptr) => {
                        let mut bytes = [0; 16];
                        self.copyin(ptr, &mut bytes)?;
                        select_timeval(&bytes)?
                    }
                    RelativeTimeout::Milliseconds(ms) if ms < 0 => return Ok(false),
                    RelativeTimeout::Milliseconds(ms) => ms as u64 * 1_000_000,
                };
                // A zero-duration poll has no deadline or timeout writeback.
                if duration == 0 {
                    return Ok(true);
                }
                let deadline = now.saturating_add(duration);
                self.task_mut().pending.deadline = Some(deadline);
                deadline
            }
        };
        Ok(now >= deadline)
    }

    /// Write the remaining relative sleep when a signal interrupts it.
    pub(crate) fn sleep_remainder(&mut self, num: usize, a: [usize; 6]) -> Result<(), i32> {
        let out = match num {
            72 | 73 => {
                let out = if num == 72 { a[4] } else { a[2] };
                // Linux preserves EINTR if this optional copy fails.
                let _ = self.timeout_remainder(out);
                return Ok(());
            }
            101 => a[1],
            115 if a[1] as u32 & TIMER_ABSTIME == 0 => a[3],
            _ => 0,
        };
        self.timeout_remainder(out)
    }

    /// Return the remaining relative timeout through the original syscall
    /// pointer. Linux applies this to raw ppoll and pselect6 as well.
    pub(crate) fn timeout_remainder(&mut self, out: usize) -> Result<(), i32> {
        self.write_timeout_remainder(out, 1)
    }

    #[cfg(keruba_x86)]
    pub(crate) fn select_remainder(&mut self, out: usize) -> Result<(), i32> {
        self.write_timeout_remainder(out, NS_PER_USEC)
    }

    fn write_timeout_remainder(&mut self, out: usize, unit: u64) -> Result<(), i32> {
        if let Some(deadline) = self.task().pending.deadline
            && out != 0
        {
            let remaining = deadline.saturating_sub(memory::nanos());
            self.copyout(out, &time_bytes(remaining, unit))?;
        }
        Ok(())
    }

    pub(crate) fn read_timespec(&self, addr: usize) -> Result<u64, i32> {
        let mut bytes = [0; 16];
        self.copyin(addr, &mut bytes)?;
        decode_time(&bytes, 1)
    }

    fn getitimer(&mut self, which: i32, out: usize) -> Result<usize, i32> {
        if which != ITIMER_REAL {
            let value = self.cpu_itimer(which, None)?;
            self.copyout(out, &value)?;
            return Ok(0);
        }
        let now = memory::nanos();
        let alarm = self.process().alarm;
        let interval = self.process().alarm_interval;
        self.copyout(out, &timer_bytes(alarm, interval, now))?;
        Ok(0)
    }

    fn setitimer(&mut self, which: i32, value: usize, old: usize) -> Result<usize, i32> {
        // Linux reads the input before checking the selector.
        let (duration, interval) = if value == 0 {
            (0, 0)
        } else {
            let mut bytes = [0; 32];
            self.copyin(value, &mut bytes)?;
            let interval = decode_time(&bytes[..16], NS_PER_USEC)?;
            let duration = decode_time(&bytes[16..], NS_PER_USEC)?;
            (duration, interval)
        };
        let previous = if which == ITIMER_REAL {
            let now = memory::nanos();
            let task = self.process_mut();
            let old = timer_bytes(task.alarm, task.alarm_interval, now);
            task.alarm = (duration != 0).then(|| now.saturating_add(duration));
            task.alarm_interval = if duration == 0 { 0 } else { interval };
            old
        } else {
            self.cpu_itimer(which, Some((duration, interval)))?
        };
        // An inaccessible old value does not roll back the update.
        if old != 0 {
            self.copyout(old, &previous)?;
        }
        Ok(0)
    }

    pub(crate) fn expire_alarm(&mut self, index: usize, now: u64) {
        let task = &mut self.processes[self.tasks[index].group];
        if let Some(deadline) = task.alarm
            && deadline <= now
        {
            task.alarm = next_alarm(deadline, task.alarm_interval, now);
            let _ = self.queue_group(self.tasks[index].group, SignalInfo::new(SIGALRM, 128));
        }
    }

    fn getresid(&mut self, real: usize, effective: usize, saved: usize) -> Result<usize, i32> {
        for ptr in [real, effective, saved] {
            self.check_write(ptr, 4)?;
        }
        for ptr in [real, effective, saved] {
            self.copyout(ptr, &0u32.to_le_bytes())?;
        }
        Ok(0)
    }

    fn set_hostname(&mut self, name: usize, len: i32) -> Result<usize, i32> {
        self.task().caps.require(caps::SYS_ADMIN)?;
        // The current personality has a single UTS namespace and runs as
        // root. Publish the new name only after copying the full input.
        self.hostname = hostname_bytes(len, |dst| self.copyin(name, dst))?;
        #[cfg(feature = "disk")]
        {
            // Successful sethostname calls notify even when the name is unchanged.
            self.hostname_epoch = self.hostname_epoch.wrapping_add(1);
        }
        Ok(0)
    }

    fn uname(&mut self, out: usize) -> Result<usize, i32> {
        let bytes = utsname(&self.hostname);
        self.copyout(out, &bytes)?;
        Ok(0)
    }

    #[cfg(keruba_x86)]
    pub(crate) fn time_x86(&mut self, out: usize) -> Result<usize, i32> {
        let sec = self.now().sec;
        if out != 0 {
            self.copyout(out, &sec.to_le_bytes())?;
        }
        Ok(sec as usize)
    }

    #[cfg(keruba_x86)]
    pub(crate) fn alarm_x86(&mut self, sec: u32) -> usize {
        let now = memory::nanos();
        let task = self.process_mut();
        let old = task.alarm.unwrap_or(now).saturating_sub(now);
        task.alarm = (sec != 0).then(|| now.saturating_add(u64::from(sec) * NS_PER_SEC));
        task.alarm_interval = 0;
        let rounded = old / NS_PER_SEC + u64::from(old % NS_PER_SEC >= NS_PER_SEC / 2);
        if old != 0 { rounded.max(1) as usize } else { 0 }
    }

    pub(crate) fn sample_load(&mut self, now: u64) {
        let runnable = self
            .tasks
            .iter()
            .filter(|task| task.state == State::Live && task.pending.is_none())
            .count() as u64;
        self.load.update(now, runnable);
    }

    fn sysinfo(&mut self, out: usize) -> Result<usize, i32> {
        let (total, free) = self.memory.user_pool_bytes();
        let procs = self
            .tasks
            .iter()
            .filter(|task| task.state != State::Free)
            .count() as u16;
        let bytes = sysinfo_bytes(
            memory::nanos().div_ceil(NS_PER_SEC),
            self.load.linux(),
            total,
            free,
            procs,
        );
        self.copyout(out, &bytes)?;
        Ok(0)
    }

    fn reboot(&mut self, magic1: u32, magic2: u32, command: u32) -> Result<usize, i32> {
        self.task().caps.require(caps::SYS_BOOT)?;
        if magic1 != REBOOT_MAGIC
            || !matches!(magic2, 672274793 | 85072278 | 369367448 | 537993216)
            || command != REBOOT_POWER_OFF
        {
            return Err(EINVAL);
        }
        self.shutdown()
    }
}

pub(crate) fn split_time(nanos: u64) -> Timespec {
    Timespec {
        sec: (nanos / NS_PER_SEC) as i64,
        nsec: (nanos % NS_PER_SEC) as u32,
    }
}

// unit is 1 for timespec and 1000 for timeval.
fn time_bytes(nanos: u64, unit: u64) -> [u8; 16] {
    let mut bytes = [0; 16];
    let time = split_time(nanos);
    bytes[..8].copy_from_slice(&time.sec.to_le_bytes());
    bytes[8..].copy_from_slice(&(u64::from(time.nsec) / unit).to_le_bytes());
    bytes
}

fn realtime_adjustment(time: u64, monotonic: u64) -> Result<u64, i32> {
    // The wall clock cannot be set before uptime. Leave a full second
    // of headroom in the signed nanosecond domain as Linux does.
    if time / NS_PER_SEC >= i64::MAX as u64 / NS_PER_SEC {
        return Err(EINVAL);
    }
    time.checked_sub(monotonic).ok_or(EINVAL)
}

fn decode_time(bytes: &[u8], unit: u64) -> Result<u64, i32> {
    let sec = read_u64(&bytes[..8]) as i64;
    let subsec = read_u64(&bytes[8..]);
    if sec < 0 || subsec >= NS_PER_SEC / unit {
        return Err(EINVAL);
    }
    Ok((sec as u64)
        .saturating_mul(NS_PER_SEC)
        .saturating_add(subsec * unit))
}

#[cfg(keruba_x86)]
fn select_timeval(bytes: &[u8; 16]) -> Result<u64, i32> {
    let sec = i64::from_le_bytes(bytes[..8].try_into().unwrap());
    let usec = i64::from_le_bytes(bytes[8..].try_into().unwrap());
    if sec < 0 || usec < 0 {
        return Err(EINVAL);
    }
    Ok((sec as u64)
        .saturating_mul(NS_PER_SEC)
        .saturating_add((usec as u64).saturating_mul(NS_PER_USEC)))
}

fn read_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes(bytes.try_into().expect("64-bit ABI field"))
}

fn timer_bytes(alarm: Option<u64>, interval: u64, now: u64) -> [u8; 32] {
    let mut bytes = [0; 32];
    let remaining = alarm.map_or(0, |at| at.saturating_sub(now));
    let rounded = remaining.div_ceil(NS_PER_USEC).saturating_mul(NS_PER_USEC);
    bytes[..16].copy_from_slice(&time_bytes(interval, NS_PER_USEC));
    bytes[16..].copy_from_slice(&time_bytes(rounded, NS_PER_USEC));
    bytes
}

fn next_alarm(deadline: u64, interval: u64, now: u64) -> Option<u64> {
    let skipped = (now - deadline).checked_div(interval)?.checked_add(1)?;
    deadline.checked_add(interval.checked_mul(skipped)?)
}

fn keep_ids(ids: &[usize], allow_unchanged: bool) -> Result<usize, i32> {
    if ids.iter().any(|&id| {
        let id = id as u32;
        id != 0 && !(allow_unchanged && id == u32::MAX)
    }) {
        return Err(EPERM);
    }
    Ok(0)
}

fn hostname_bytes(
    len: i32,
    copy: impl FnOnce(&mut [u8]) -> Result<(), i32>,
) -> Result<[u8; 64], i32> {
    let mut name = [0; 64];
    let prefix = name.get_mut(..len as usize).ok_or(EINVAL)?;
    if !prefix.is_empty() {
        copy(prefix)?;
    }
    Ok(name)
}

fn utsname(hostname: &[u8; 64]) -> [u8; 390] {
    uname_bytes([
        UTS_SYSNAME.as_bytes(),
        hostname,
        UTS_RELEASE.as_bytes(),
        UTS_VERSION.as_bytes(),
        if cfg!(keruba_x86) {
            b"x86_64"
        } else {
            b"aarch64"
        },
        b"",
    ])
}

fn uname_bytes(fields: [&[u8]; 6]) -> [u8; 390] {
    let mut bytes = [0; 390];
    for (slot, field) in bytes.as_chunks_mut::<65>().0.iter_mut().zip(fields) {
        let len = field.len().min(64);
        slot[..len].copy_from_slice(&field[..len]);
    }
    bytes
}

// Linux's load ABI is unsigned 16.16. Keep the scheduler average in
// 11 fractional bits, sampling runnable processes every five seconds.
const LOAD_STEP: u64 = 5 * NS_PER_SEC;
const LOAD_ONE: u64 = 1 << 11;
const DECAY: [u64; 3] = [1884, 2014, 2037];

pub(crate) struct LoadAverage {
    next: u64,
    mean: [u64; 3],
}

impl LoadAverage {
    pub(crate) fn new(now: u64) -> Self {
        Self {
            next: now.saturating_add(LOAD_STEP),
            mean: [0; 3],
        }
    }

    fn update(&mut self, now: u64, runnable: u64) {
        if now < self.next {
            return;
        }
        let samples = (now - self.next) / LOAD_STEP + 1;
        self.next = self.next.saturating_add(samples.saturating_mul(LOAD_STEP));
        let active = runnable * LOAD_ONE;
        // A jump of over five hours leaves less than one output unit of any
        // prior sample at the longest averaging period.
        if samples > 4096 {
            self.mean = [active; 3];
            return;
        }
        for _ in 0..samples {
            for (average, decay) in self.mean.iter_mut().zip(DECAY) {
                let adjusted = *average * decay + active * (LOAD_ONE - decay);
                let rounding = if active >= *average { LOAD_ONE - 1 } else { 0 };
                *average = (adjusted + rounding) / LOAD_ONE;
            }
        }
    }

    fn linux(&self) -> [u64; 3] {
        self.mean.map(|average| average << (16 - 11))
    }
}

fn sysinfo_bytes(uptime: u64, load: [u64; 3], total: u64, free: u64, procs: u16) -> [u8; 112] {
    let mut bytes = [0; 112];
    for (index, value) in [uptime, load[0], load[1], load[2], total, free]
        .into_iter()
        .enumerate()
    {
        let at = index * 8;
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }
    bytes[80..82].copy_from_slice(&procs.to_le_bytes());
    bytes[104..108].copy_from_slice(&1u32.to_le_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_realtime_preserves_uptime_and_rejects_overflow() {
        assert_eq!(realtime_adjustment(42, 41), Ok(1));
        assert_eq!(realtime_adjustment(42, 42), Ok(0));
        assert_eq!(realtime_adjustment(41, 42), Err(EINVAL));
        let edge = i64::MAX as u64 / NS_PER_SEC * NS_PER_SEC;
        assert_eq!(realtime_adjustment(edge - 1, 0), Ok(edge - 1));
        assert_eq!(realtime_adjustment(edge, 0), Err(EINVAL));
        assert_eq!(realtime_adjustment(u64::MAX, 0), Err(EINVAL));
    }

    #[test]
    fn time_abi_checks_signed_seconds_and_distinct_subsecond_units() {
        let nanos = 42 * NS_PER_SEC + 987_654_321;
        let timespec = time_bytes(nanos, 1);
        let timeval = time_bytes(nanos, NS_PER_USEC);
        assert_eq!(&timespec[..8], &42i64.to_le_bytes());
        assert_eq!(&timespec[8..], &987_654_321i64.to_le_bytes());
        assert_eq!(&timeval[8..], &987_654i64.to_le_bytes());
        assert_eq!(decode_time(&timespec, 1), Ok(nanos));
        assert_eq!(decode_time(&timeval, NS_PER_USEC), Ok(nanos - 321));
        let mut outside = [0; 16];
        outside[..8].copy_from_slice(&(-1i64).to_le_bytes());
        assert_eq!(decode_time(&outside, 1), Err(EINVAL));
        outside[..8].fill(0);
        outside[8..].copy_from_slice(&NS_PER_SEC.to_le_bytes());
        assert_eq!(decode_time(&outside, 1), Err(EINVAL));
        outside[8..].copy_from_slice(&1_000_000u64.to_le_bytes());
        assert_eq!(decode_time(&outside, NS_PER_USEC), Err(EINVAL));
    }

    #[test]
    fn periodic_alarm_skips_missed_intervals_and_preserves_their_phase() {
        assert_eq!(next_alarm(100, 0, 100), None);
        assert_eq!(next_alarm(100, 10, 100), Some(110));
        assert_eq!(next_alarm(100, 10, 136), Some(140));
        assert_eq!(next_alarm(100, 10, 140), Some(150));
        assert_eq!(next_alarm(u64::MAX - 1, 4, u64::MAX), None);
        let bytes = timer_bytes(Some(4001), 7000, 1000);
        assert_eq!(decode_time(&bytes[..16], NS_PER_USEC), Ok(7000));
        assert_eq!(decode_time(&bytes[16..], NS_PER_USEC), Ok(4000));
        assert_eq!(timer_bytes(None, 0, 1000), [0; 32]);
    }

    #[test]
    fn root_identity_accepts_only_current_ids_or_the_unchanged_sentinel() {
        assert_eq!(keep_ids(&[0, 0, 0], true), Ok(0));
        assert_eq!(keep_ids(&[0, u32::MAX as usize], true), Ok(0));
        assert_eq!(keep_ids(&[u32::MAX as usize], false), Err(EPERM));
        assert_eq!(keep_ids(&[0, 1], true), Err(EPERM));
    }

    #[test]
    fn sysinfo_uses_linux_alignment_and_load_scale() {
        let mut load = LoadAverage::new(200);
        load.update(200 + LOAD_STEP - 1, 2);
        assert_eq!(load.linux(), [0; 3]);
        load.update(200 + LOAD_STEP, 2);
        let first = load.linux();
        assert_eq!(first, [10_496, 2_176, 704]);
        load.update(200 + 2 * LOAD_STEP, 0);
        let second = load.linux();
        assert!(first.into_iter().zip(second).all(|(prev, now)| now < prev));
        let bytes = sysinfo_bytes(7, first, 8192, 4096, 2);
        assert_eq!(&bytes[0..8], &7u64.to_le_bytes());
        assert_eq!(&bytes[8..16], &first[0].to_le_bytes());
        assert_eq!(&bytes[32..40], &8192u64.to_le_bytes());
        assert_eq!(&bytes[40..48], &4096u64.to_le_bytes());
        assert_eq!(&bytes[80..82], &2u16.to_le_bytes());
        assert_eq!(&bytes[84..104], &[0; 20]);
        assert_eq!(&bytes[104..108], &1u32.to_le_bytes());
    }

    #[test]
    fn hostname_copy_clears_the_tail_and_observes_linux_limits() {
        assert_eq!(hostname_bytes(-1, |_| unreachable!()), Err(EINVAL));
        assert_eq!(hostname_bytes(65, |_| unreachable!()), Err(EINVAL));
        assert_eq!(hostname_bytes(0, |_| unreachable!()), Ok([0; 64]));
        assert_eq!(
            hostname_bytes(6, |out| {
                out.copy_from_slice(b"keruba");
                Ok(())
            }),
            Ok(INITIAL_HOSTNAME)
        );
        assert_eq!(
            hostname_bytes(64, |out| {
                out.fill(0xff);
                Ok(())
            }),
            Ok([0xff; 64])
        );
        assert_eq!(
            hostname_bytes(4, |out| {
                out[0] = b'a';
                Err(14)
            }),
            Err(14)
        );
    }

    #[test]
    fn uname_advertises_linux_with_the_keruba_release_suffix() {
        let bytes = utsname(&INITIAL_HOSTNAME);
        let fields = bytes.as_chunks::<65>().0;
        let expected: [&[u8]; 6] = [
            b"Linux",
            b"keruba",
            b"6.12.121-keruba",
            b"Keruba Linux personality",
            if cfg!(keruba_x86) {
                b"x86_64"
            } else {
                b"aarch64"
            },
            b"",
        ];
        for (slot, value) in fields.iter().zip(expected) {
            assert_eq!(&slot[..value.len()], value);
            assert!(slot[value.len()..].iter().all(|&b| b == 0));
        }
        let other = utsname(&[b'x'; 64]);
        assert_eq!(&other[..65], &bytes[..65]);
        assert_eq!(&other[130..], &bytes[130..]);
    }

    #[test]
    fn uname_pads_and_terminates_fields_individually() {
        let bytes = uname_bytes([b"Keruba", b"host", b"0", &[b'x'; 65], b"aarch64", b""]);
        assert_eq!(&bytes[0..7], b"Keruba\0");
        assert_eq!(&bytes[65..70], b"host\0");
        assert_eq!(&bytes[195..259], &[b'x'; 64]);
        assert_eq!(bytes[259], 0);
        assert_eq!(&bytes[260..268], b"aarch64\0");
        assert_eq!(&bytes[325..], &[0; 65]);
    }
}

const MAX_GROUPS: usize = 32;

/// Supplementary group IDs survive both fork and exec. This profile retains
/// uid/euid/gid/egid zero. The root VFS authority is independent of this list.
#[derive(Clone, Copy)]
pub(crate) struct Groups {
    count: usize,
    ids: [u32; MAX_GROUPS],
}

impl Groups {
    pub(crate) fn ids(&self) -> &[u32] {
        &self.ids[..self.count]
    }
    pub(crate) const EMPTY: Self = Self {
        count: 0,
        ids: [0; MAX_GROUPS],
    };
}

impl Kernel<'_> {
    fn getgroups(&mut self, count: i32, ptr: usize) -> Result<usize, i32> {
        let groups = self.task().groups;
        if count < 0 || (count != 0 && (count as usize) < groups.count) {
            return Err(EINVAL);
        }
        if count != 0 {
            let mut buf = [0; MAX_GROUPS * 4];
            for (idx, id) in groups.ids[..groups.count].iter().enumerate() {
                buf[4 * idx..4 * idx + 4].copy_from_slice(&id.to_le_bytes());
            }
            self.copyout(ptr, &buf[..4 * groups.count])?;
        }
        Ok(groups.count)
    }
    fn setgroups(&mut self, count: i32, ptr: usize) -> Result<usize, i32> {
        self.task().caps.require(caps::SETGID)?;
        let count = usize::try_from(count).map_err(|_| EINVAL)?;
        if count > MAX_GROUPS {
            return Err(EINVAL);
        }
        let mut groups = Groups::EMPTY;
        let mut buf = [0; MAX_GROUPS * 4];
        self.copyin(ptr, &mut buf[..4 * count])?;
        for (idx, bytes) in buf[..4 * count].as_chunks::<4>().0.iter().enumerate() {
            let gid = u32::from_le_bytes(*bytes);
            if gid == u32::MAX {
                return Err(EINVAL);
            }
            groups.ids[idx] = gid;
        }
        groups.ids[..count].sort_unstable();
        groups.count = count;
        self.task_mut().groups = groups;
        Ok(0)
    }
}
