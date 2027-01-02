//! CPU 0 is the sole scheduler and syscall dispatcher. Each dispatch
//! consumes one thread context and ends in an IRQ or synchronous exception.
//! Worker completions are collected before selecting more runnable tasks.
use crate::recipient::{Choice, Recipient};
use crate::{
    Call, Kernel, RESUME, RETRY, State, TASKS, Task,
    memory::{self, FileFault, MAX_CPUS, Slice},
};
use keruba_linux::signal::SignalInfo;

#[path = "selection.rs"]
mod selection;

#[cfg(any(test, feature = "pair-stats"))]
#[path = "scheduler/pair_stats.rs"]
mod pair_stats;

#[cfg(any(test, feature = "paired"))]
#[path = "scheduler/paired.rs"]
mod paired;

#[cfg(keruba_x86)]
fn is_syscall(r: &memory::Registers) -> bool {
    r.esr == 256
}

#[cfg(not(keruba_x86))]
fn is_syscall(r: &memory::Registers) -> bool {
    r.esr >> 26 == 0x15
}

#[derive(Default, Clone, Copy)]
struct Core {
    runs: u64,
    timer: u64,
    tid: i32,
    last: Slice,
    user_ns: u64,
    idle_ns: u64,
    dispatched: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CpuTimes {
    pub user: u64,
    pub system: u64,
    pub idle: u64,
}

#[derive(Default)]
pub(super) struct Stats {
    cores: [Core; MAX_CPUS],
    workers_online: u64,
    migrations: u64,
    overlap_ns: u64,
    #[cfg(any(test, feature = "pair-stats"))]
    pairs: pair_stats::Measurements,
}

impl Stats {
    pub(super) fn new(workers_online: u64) -> Self {
        Self {
            workers_online,
            ..Self::default()
        }
    }

    // A running worker can have already trapped. Freeze the observation
    // at dispatch until we have its actual entry, trap and release times.
    // This avoids speculatively charging idle or user time and later
    // having to subtract it. CPU 0 is always in EL1 during a proc read.
    pub(super) fn times(&self, cpu: usize, now: u64) -> CpuTimes {
        let core = &self.cores[cpu];
        let user = core.user_ns;
        let (elapsed, idle) = if cpu == 0 {
            (now, core.idle_ns)
        } else {
            let until = core.dispatched.unwrap_or(now);
            let since = core.last.released.max(self.workers_online);
            (
                until.saturating_sub(self.workers_online),
                core.idle_ns.saturating_add(until.saturating_sub(since)),
            )
        };
        CpuTimes {
            user,
            system: elapsed.saturating_sub(user).saturating_sub(idle),
            idle,
        }
    }

    pub(super) fn total(&self, cpus: usize, now: u64) -> CpuTimes {
        let mut total = CpuTimes::default();
        for cpu in 0..cpus {
            let time = self.times(cpu, now);
            total.user = total.user.saturating_add(time.user);
            total.system = total.system.saturating_add(time.system);
            total.idle = total.idle.saturating_add(time.idle);
        }
        total
    }

    fn enter(&mut self, task: &mut Task, cpu: usize) {
        assert_ne!(task.affinity & (1 << cpu), 0);
        if task.has_run && task.last_cpu != cpu {
            self.migrations += 1;
        }
        task.has_run = true;
        task.last_cpu = cpu;
    }

    fn returned(&mut self, cpu: usize, tid: i32, slice: Slice) {
        for (other, previous) in self.cores.iter().enumerate() {
            if cpu != other && previous.tid != tid {
                let ns = slice
                    .end
                    .min(previous.last.end)
                    .saturating_sub(slice.start.max(previous.last.start));
                self.overlap_ns = self.overlap_ns.max(ns);
            }
        }
        let core = &mut self.cores[cpu];
        if cpu != 0 {
            let dispatch = core.dispatched.take().expect("worker dispatch");
            let since = core.last.released.max(self.workers_online);
            core.idle_ns = core.idle_ns.saturating_add(dispatch.saturating_sub(since));
        }
        core.user_ns = core
            .user_ns
            .saturating_add(slice.end.saturating_sub(slice.start));
        core.runs += 1;
        core.timer += u64::from(slice.irq);
        core.tid = tid;
        core.last = slice;
    }
}

impl Task {
    pub(crate) fn choice(&self, slot: usize) -> Option<Choice> {
        let owner = self.recipient(slot)?;
        Some(self.context.as_ref()?.choice(owner))
    }

    fn recipient(&self, slot: usize) -> Option<Recipient> {
        if self.state != State::Live {
            return None;
        }
        let (vm, generation) = self.mm.identity();
        Some(Recipient {
            cpu: self.last_cpu,
            task: slot,
            tid: self.tid,
            leader: self.group.slot,
            pid: self.group.pid,
            vm,
            generation,
        })
    }
}

impl Kernel<'_> {
    /// Service this winner once. No authority to enter userspace survives
    /// a retry, a change of identity, or an unavailable root or CPU.
    fn prepare_turn(
        &mut self,
        winner: Choice,
        cost: i32,
        now: u64,
        blocked: &mut [bool; TASKS],
    ) -> Option<Choice> {
        let i = winner.owner.task;
        let task = self.tasks.get(i)?;
        if task.choice(i) != Some(winner) {
            return None;
        }
        let space = self.spaces.get(task.mm)?.space.as_ref()?;
        if !self.memory.resident(winner, space) {
            return None;
        }
        self.memory.activate(space);
        crate::priority::charge(&mut self.tasks[i], cost);
        self.current = i;
        self.expire_alarm(i, now);
        self.deliver();
        // In particular, group exit can move current to the leader.
        if self.current != i || self.tasks[i].choice(i) != Some(winner) {
            blocked.fill(false);
            return None;
        }
        if let Some(call) = self.task_mut().pending.take() {
            self.serve(call, false, blocked);
            return None;
        }

        // A signal may have interrupted a blocked call. Its user handler
        // must obey the current affinity and free mask even on a retry.
        let placed = selection::place(&self.tasks, winner, self.memory.free_cpus())?;
        let mm = self.tasks[i].mm;
        let space = self.spaces.get(mm)?.space.as_ref()?;
        // The root is resident and placement just found a free CPU.
        // From here a refusal (for example, an exhausted ticket sequence)
        // is terminal. Retrying that same choice could never make progress.
        assert!(
            self.memory.can_enter(placed, space, self.spaces.refs(mm)),
            "cannot reserve the selected execution"
        );
        // The next winner may need this worker. Record migration only
        // once we know the final CPU assignment for the turn.
        Some(placed)
    }

    /// CPU 0 owns both slots until the selected thread and its root leave
    /// together. Keep the recipient with the context in the reservation.
    fn dispatch_worker(&mut self, placed: Choice) -> bool {
        let cpu = placed.owner.cpu;
        let i = placed.owner.task;
        let owners = self.spaces.users(&self.tasks, i);
        let task = &mut self.tasks[i];
        self.stats.enter(task, cpu);
        assert_eq!(task.choice(i), Some(placed));
        let mm = task.mm;
        let (_, thread, root) = Recipient::take(
            Some(placed.owner),
            &mut task.context,
            &mut self.spaces[mm].space,
        )
        .expect("worker requires a live context and its root");
        let ctx = thread.pair(root);
        task.remote_pages = ctx.space.pages();
        let (sent, serial) = self.memory.assign(placed, ctx, owners);
        assert!(self.stats.cores[cpu].dispatched.replace(sent).is_none());
        if serial {
            // The x86 local APIC can latch an interrupt while the
            // dispatcher waits with IRQs masked. Resetting the countdown
            // on entry does not clear it. Stop it here so a CPU-bound
            // sibling cannot repeatedly consume CPU 0's entire quantum.
            // Idle and local user entry each arm a fresh timer on SMP.
            #[cfg(keruba_x86)]
            self.tick.stop();
            self.memory.await_trap(cpu, i);
            #[cfg(feature = "diagnostics")]
            crate::diagnostics::waited(sent);
        }
        serial
    }

    fn collect(&mut self, cpu: usize) -> Option<(usize, Slice)> {
        let (owner, context, slice) = self.memory.collect(cpu)?;
        assert_eq!(owner.cpu, cpu);
        self.restore_worker(owner, context, slice);
        Some((owner.task, slice))
    }

    fn restore_worker(&mut self, owner: Recipient, context: memory::Context, slice: Slice) {
        let i = owner.task;
        let t = &mut self.tasks[i];
        assert!(
            owner
                .restore(
                    t.recipient(i),
                    &mut t.context,
                    &mut self.spaces[t.mm].space,
                    context.split(),
                )
                .is_ok(),
            "worker returned to a changed context or address space"
        );
        t.remote_pages = memory::PageStats::EMPTY;
        self.stats.returned(owner.cpu, t.tid, slice);
    }

    pub(super) fn drain_workers(&mut self) {
        // A guest may power off with an entry still outstanding. Record
        // which thread actually returned during the drain, separately from
        // the last task to run on each already idle CPU.
        let mut drained = [0; MAX_CPUS];
        let mut outstanding = 0;
        for (cpu, tid) in drained.iter_mut().enumerate().take(self.cpus).skip(1) {
            // No further syscalls or EL0 entries during shutdown.
            if self.memory.busy(cpu) {
                outstanding += 1;
                *tid = loop {
                    if let Some((slot, _)) = self.collect(cpu) {
                        break self.tasks[slot].tid;
                    }
                    core::hint::spin_loop();
                };
            }
        }
        self.memory.park();
        if self.cpus > 1 {
            self.uart.write_args(format_args!(
                "Keruba SMP outstanding_at_stop={outstanding}\n"
            ));
            for (cpu, tid) in drained.iter().enumerate().take(self.cpus) {
                let core = &self.stats.cores[cpu];
                self.uart.write_args(format_args!(
                    "Keruba SMP cpu={cpu} runs={} timer={}",
                    core.runs, core.timer
                ));
                if *tid != 0 {
                    self.uart.write_args(format_args!(" drained_tid={tid}"));
                }
                self.uart.write_args(format_args!("\n"));
            }
            self.uart.write_args(format_args!(
                "Keruba SMP parked={} migrations={} overlap_ns={}\n",
                self.cpus - 1,
                self.stats.migrations,
                self.stats.overlap_ns
            ));
        }
        #[cfg(any(test, feature = "pair-stats"))]
        self.stats.pairs.write(&mut self.uart);
    }

    pub(super) fn run(&mut self) -> ! {
        let mut cursor = 0;
        let mut blocked = [false; TASKS];
        loop {
            #[cfg(keruba_gv11b_gr)]
            self.service_render();
            self.poll_input();
            let now = memory::nanos();
            self.sample_load(now);
            self.advance_event_timers();
            #[cfg(feature = "xavier-kms")]
            if let Some(card) = self.files.drm.as_mut() {
                card.service(now);
            }
            #[cfg(keruba_network)]
            self.net.poll(now);
            #[cfg(feature = "xavier-capture")]
            if let Some(video) = self.video.as_mut() {
                video.poll(now);
            }
            for cpu in 1..self.cpus {
                if let Some((i, slice)) = self.collect(cpu) {
                    self.current = i;
                    self.memory.activate(self.spaces[self.tasks[i].mm].space());
                    self.trap(slice, &mut blocked);
                }
            }
            let free = self.memory.free_cpus();
            let (weighted_blocked, cost) =
                crate::priority::candidates(&mut self.tasks, &blocked, free);
            let (next, selected) = selection::pick(&self.tasks, &weighted_blocked, cursor, free);
            cursor = next;
            let Some(winner) = selected else {
                self.flush_serial();
                let start = memory::nanos();
                if free != (1 << self.cpus) - 1 {
                    // The response precedes SEV. The event is a hint,
                    // so collect again on every wake, including timer wakes.
                    self.tick.wait_for_worker();
                    #[cfg(feature = "diagnostics")]
                    crate::diagnostics::idle_wait(start);
                } else {
                    self.tick.idle();
                }
                let idle = &mut self.stats.cores[0].idle_ns;
                *idle = idle.saturating_add(memory::nanos().saturating_sub(start));
                blocked.fill(false);
                continue;
            };
            let Some(placed) = self.prepare_turn(winner, cost, now, &mut blocked) else {
                continue;
            };
            #[cfg(any(test, feature = "paired"))]
            if self.try_pair(winner, &mut cursor, &mut blocked, cost) {
                continue;
            }
            let i = placed.owner.task;
            let cpu = placed.owner.cpu;
            if cpu != 0 {
                let mm = self.tasks[i].mm;
                // Outside a pair, shared user slices still run one at a time.
                // A remote slice must return its entire root before CPU 0
                // can touch it or a mutable file alias through another task.
                if self.dispatch_worker(placed) {
                    let (owner, slice) = self.collect(cpu).expect("returned worker");
                    assert_eq!(owner, i);
                    self.memory.activate(self.spaces[mm].space());
                    self.trap(slice, &mut blocked);
                }
                continue;
            }
            self.stats.enter(&mut self.tasks[i], cpu);
            if self.cpus > 1 {
                self.tick.arm_quantum()
            }
            let start = memory::nanos();
            let task = &mut self.tasks[i];
            let space = self.spaces[task.mm].space();
            let irq = self.memory.enter(placed, task.ctx_mut(), space);
            let end = memory::nanos();
            if irq {
                self.tick.acknowledge();
            }
            let slice = Slice {
                start,
                end,
                released: end,
                irq,
            };
            self.stats.returned(cpu, task.tid, slice);
            self.trap(slice, &mut blocked);
        }
    }

    fn trap(&mut self, slice: Slice, blocked: &mut [bool; TASKS]) {
        self.account_slice(self.current, slice);
        self.finish_trap(slice, blocked);
    }

    fn account_slice(&mut self, i: usize, slice: Slice) {
        let task = &mut self.tasks[i];
        task.usage.charge_user(slice.start, slice.end);
        task.sample_command(&self.memory, self.spaces[task.mm].space());
        let group = task.group;
        self.expire_cpu_timers(group, true);
    }

    fn finish_trap(&mut self, slice: Slice, blocked: &mut [bool; TASKS]) {
        blocked.fill(false);
        self.flush_serial();
        if slice.irq {
            return;
        }
        let r = &self.task().ctx().regs;
        if !is_syscall(r) {
            #[cfg(keruba_x86)]
            let info = {
                let space = self.space();
                let error = r.x[16];
                if r.esr == 14
                    && error & 1 == 0
                    && self
                        .memory
                        .file_fault(space, r.far, error & 2 != 0, error & 16 != 0)
                        == Some(FileFault::BeyondEof)
                {
                    SignalInfo::fault(7, 2, r.far)
                } else {
                    let Some(info) = keruba_linux::signal::x86::trap_info(
                        r.esr,
                        r.esr == 14 && self.memory.mapped(space, r.far),
                        r.pc,
                        r.far,
                        &r.simd,
                    ) else {
                        return;
                    };
                    info
                }
            };
            #[cfg(not(keruba_x86))]
            let info = match r.esr >> 26 {
                ec @ (0x20 | 0x24) => {
                    let space = self.space();
                    let write = ec == 0x24 && r.esr & (1 << 6) != 0;
                    let file_fault = if r.esr & 0x3c == 4 {
                        self.memory.file_fault(space, r.far, write, ec == 0x20)
                    } else {
                        None
                    };
                    match file_fault {
                        Some(FileFault::BeyondEof) => SignalInfo::fault(7, 2, r.far),
                        Some(FileFault::Permission) => SignalInfo::fault(11, 2, r.far),
                        // File reservations cover only part of the map.
                        // A fault on a resident read-only or PROT_NONE
                        // page is SEGV_ACCERR, just as on x86.
                        None => {
                            let code = if self.memory.mapped(space, r.far) {
                                2
                            } else {
                                1
                            };
                            SignalInfo::fault(11, code, r.far)
                        }
                    }
                }
                0x22 | 0x26 => SignalInfo::fault(7, 1, r.pc),
                0x3c => SignalInfo::fault(5, 1, r.pc),
                _ => SignalInfo::fault(4, 1, r.pc),
            };
            let signal = info.signal;
            #[cfg(keruba_gv11b_gr)]
            if self.files.has_gpu_control(self.fds()) {
                // Classify user faults during Tegra driver bring-up without
                // logging instruction contents or application addresses.
                self.uart.write_args(format_args!(
                    "Keruba nvgpu client signal={signal} code={} exception={} first_page={} write={}\n",
                    info.code, r.esr >> 26, r.far < 4096, r.esr & (1 << 6) != 0
                ));
            }
            #[cfg(feature = "trace")]
            self.uart.write_args(format_args!(
                "Keruba fault pid={} esr={:#x} pc={:#x} far={:#x}\n",
                self.task().tid,
                r.esr,
                r.pc,
                r.far
            ));
            if self.task().signals.mask() & (1 << (signal - 1)) != 0
                || self.process().dispositions.action(signal).unwrap().handler == 1
                || self.queue_local(self.current, info).is_err()
            {
                self.exit_current(signal as u32);
            }
            return;
        }
        #[cfg(keruba_x86)]
        let call = Call {
            num: r.x[0] as u32 as usize,
            args: r.x[1..7].try_into().unwrap(),
        };
        #[cfg(not(keruba_x86))]
        let call = Call {
            num: r.x[8] as u32 as usize,
            args: r.x[..6].try_into().unwrap(),
        };
        self.serve(call, true, blocked);
    }
    fn serve(&mut self, call: Call, _fresh: bool, blocked: &mut [bool; TASKS]) {
        let i = self.current;
        let group = self.tasks[i].group;
        #[cfg(feature = "trace")]
        if _fresh {
            self.uart.write_args(format_args!(
                "\n[{}] syscall {} ",
                self.task().tid,
                call.num
            ));
        }
        self.fs.set_now(self.now());
        self.fs.set_caller(self.current);
        #[cfg(feature = "diagnostics")]
        let diagnostic_start = crate::diagnostics::begin(self, call, _fresh);
        let start = memory::nanos();
        #[cfg(keruba_x86)]
        let result = self.dispatch_x86(call.num, call.args);
        #[cfg(not(keruba_x86))]
        let result = self.dispatch(call.num, call.args);
        #[cfg(keruba_gv11b_gr)]
        if _fresh {
            self.trace_control_progress(call.num, result);
        }
        #[cfg(keruba_gv11b_gr)]
        if _fresh
            && result.is_err()
            && matches!(
                call.num,
                56 | 72 | 73 | 98 | 101 | 113 | 115 | 220 | 222 | 226 | 435
            )
            && self.task().active()
            && self.files.has_gpu_control(self.fds())
        {
            self.trace_gpu_call(call, result);
        }
        if self.task().active() {
            self.task_mut().usage.charge_kernel(start);
            self.expire_cpu_timers(self.task().group, false);
        } else if self.processes.contains(group) {
            self.processes[group].departed.charge_kernel(start);
            self.expire_cpu_timers(group, false);
        }
        if result == Err(RETRY) {
            blocked[i] = true;
        } else {
            blocked.fill(false);
        }
        #[cfg(feature = "trace")]
        if _fresh || result != Err(RETRY) {
            self.uart.write_args(format_args!("{result:?}\n"));
        }
        match result {
            Err(RETRY) => self.task_mut().pending.park(call),
            Err(RESUME) => {}
            result => {
                let task = self.task_mut();
                task.finish_wait();
                let value = result.unwrap_or_else(|errno| (-(errno as isize)) as usize);
                task.ctx_mut().regs.x[0] = value
            }
        }
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::finish(self, i, result, diagnostic_start);
    }
}

#[cfg(all(test, not(any(feature = "disk", keruba_network))))]
#[path = "scheduler/worker_tests.rs"]
mod worker_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn slice(start: u64, end: u64, released: u64) -> Slice {
        Slice {
            start,
            end,
            released,
            irq: true,
        }
    }

    fn time(user: u64, system: u64, idle: u64) -> CpuTimes {
        CpuTimes { user, system, idle }
    }

    #[test]
    fn a_worker_only_charges_an_interval_once_its_measurements_arrive() {
        let mut stats = Stats::new(10);
        assert_eq!(stats.times(1, 15), time(0, 0, 5));
        stats.cores[1].dispatched = Some(20);
        assert_eq!(stats.times(1, 25), time(0, 0, 10));
        assert_eq!(stats.times(1, 34), time(0, 0, 10));
        stats.returned(1, 42, slice(22, 29, 30));
        assert_eq!(stats.times(1, 35), time(7, 3, 15));
        stats.cores[1].dispatched = Some(36);
        assert_eq!(stats.times(1, 39), time(7, 3, 16));
        stats.returned(1, 6, slice(38, 43, 45));
        assert_eq!(stats.times(1, 50), time(12, 7, 21));
    }

    #[test]
    fn migrating_work_and_idle_time_belong_to_the_respective_cpus() {
        let mut stats = Stats::new(10);
        stats.cores[0].idle_ns = 11;
        stats.returned(0, 7, slice(12, 18, 18));
        stats.cores[1].dispatched = Some(21);
        stats.returned(1, 7, slice(23, 28, 29));
        assert_eq!(stats.times(0, 40), time(6, 23, 11));
        assert_eq!(stats.times(1, 40), time(5, 3, 22));
        assert_eq!(stats.total(1, 40), time(6, 23, 11));
        assert_eq!(stats.total(2, 40), time(11, 26, 33));
        assert_eq!(stats.total(4, 40), time(11, 26, 93));
    }
}
