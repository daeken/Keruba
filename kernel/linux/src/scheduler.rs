//! CPU 0 is the sole scheduler and syscall dispatcher. Each dispatch
//! consumes one process context and ends in an IRQ or synchronous exception.
//! Worker completions are collected before selecting more runnable tasks.
use crate::{
    Call, Kernel, RESUME, RETRY, State, TASKS, Task,
    memory::{self, MAX_CPUS, Slice},
};
use keruba_linux::signal::SignalInfo;

#[derive(Default, Clone, Copy)]
struct Core {
    runs: u64,
    timer: u64,
    pid: i32,
    last: Slice,
}

#[derive(Default)]
pub(super) struct Stats {
    cores: [Core; MAX_CPUS],
    migrations: u64,
    overlap_ns: u64,
}

impl Stats {
    fn enter(&mut self, task: &mut Task, cpu: usize) {
        assert_ne!(task.affinity & (1 << cpu), 0);
        if task.has_run && task.last_cpu != cpu {
            self.migrations += 1;
        }
        task.has_run = true;
        task.last_cpu = cpu;
    }

    fn returned(&mut self, cpu: usize, pid: i32, slice: Slice) {
        for (other, previous) in self.cores.iter().enumerate() {
            if cpu != other && previous.pid != pid {
                let ns = slice
                    .end
                    .min(previous.last.end)
                    .saturating_sub(slice.start.max(previous.last.start));
                self.overlap_ns = self.overlap_ns.max(ns);
            }
        }
        let core = &mut self.cores[cpu];
        core.runs += 1;
        core.timer += u64::from(slice.irq);
        core.pid = pid;
        core.last = slice;
    }
}

impl Kernel<'_> {
    fn available(&self) -> usize {
        let mut free = 1;
        for cpu in 1..self.cpus {
            if !self.memory.busy(cpu) {
                free |= 1 << cpu;
            }
        }
        free
    }

    fn select(&self, cursor: &mut usize, blocked: &[bool; TASKS], free: usize) -> Option<usize> {
        for _ in 0..TASKS {
            let i = *cursor;
            *cursor = (i + 1) % TASKS;
            let t = &self.tasks[i];
            if t.state == State::Live
                && t.context.is_some()
                && !blocked[i]
                && (t.pending.is_some() || t.affinity & free != 0)
            {
                return Some(i);
            }
        }
        None
    }

    // A single unpinned task can stay local. When there are several, fill
    // workers first so CPU 0 can also run an independent user continuation.
    fn choose_cpu(&self, i: usize, free: usize) -> Option<usize> {
        let candidates = self.tasks[i].affinity & free;
        if candidates == 0 {
            return None;
        }
        if candidates & 1 != 0
            && (candidates == 1
                || !self.tasks.iter().enumerate().any(|(j, t)| {
                    j != i
                        && t.state == State::Live
                        && t.context.is_some()
                        && t.pending.is_none()
                        && t.affinity & 1 != 0
                }))
        {
            return Some(0);
        }
        Some((candidates & !1).trailing_zeros() as usize)
    }

    fn collect(&mut self, cpu: usize) -> Option<(usize, Slice)> {
        let (i, context, slice) = self.memory.collect(cpu)?;
        let t = &mut self.tasks[i];
        assert_eq!(t.state, State::Live);
        assert_eq!(t.last_cpu, cpu);
        assert!(t.context.replace(context).is_none());
        t.remote_pages = 0;
        self.stats.returned(cpu, t.pid, slice);
        Some((i, slice))
    }

    pub(super) fn drain_workers(&mut self) {
        let mut outstanding = 0;
        for cpu in 1..self.cpus {
            // No further syscalls or EL0 entries during shutdown.
            outstanding += usize::from(self.memory.busy(cpu));
            while self.memory.busy(cpu) && self.collect(cpu).is_none() {
                core::hint::spin_loop();
            }
        }
        self.memory.park();
        if self.cpus > 1 {
            self.uart.write_args(format_args!(
                "Keruba SMP outstanding_at_stop={outstanding}\n"
            ));
            for cpu in 0..self.cpus {
                let core = &self.stats.cores[cpu];
                self.uart.write_args(format_args!(
                    "Keruba SMP cpu={cpu} runs={} timer={}\n",
                    core.runs, core.timer
                ));
            }
            self.uart.write_args(format_args!(
                "Keruba SMP parked={} migrations={} overlap_ns={}\n",
                self.cpus - 1,
                self.stats.migrations,
                self.stats.overlap_ns
            ));
        }
    }

    pub(super) fn run(&mut self) -> ! {
        let mut cursor = 0;
        let mut blocked = [false; TASKS];
        loop {
            self.poll_input();
            let now = memory::nanos();
            self.sample_load(now);
            #[cfg(keruba_network)]
            self.net.poll(now);
            for cpu in 1..self.cpus {
                if let Some((i, slice)) = self.collect(cpu) {
                    self.current = i;
                    self.memory.activate(&self.tasks[i].ctx().space);
                    self.trap(slice, &mut blocked);
                }
            }
            let free = self.available();
            let Some(i) = self.select(&mut cursor, &blocked, free) else {
                self.flush_serial();
                let start = memory::nanos();
                if free != (1 << self.cpus) - 1 {
                    // DONE is published before SEV. The event is a hint,
                    // so collect again on every wake, including timer wakes.
                    self.tick.wait_for_worker();
                } else {
                    self.tick.idle();
                }
                self.idle_ns = self
                    .idle_ns
                    .saturating_add(memory::nanos().saturating_sub(start));
                blocked.fill(false);
                continue;
            };
            self.current = i;
            self.expire_alarm(i, now);
            self.memory.activate(&self.tasks[i].ctx().space);
            self.deliver();
            if self.task().state != State::Live {
                blocked.fill(false);
                continue;
            }
            if let Some(call) = self.task_mut().pending.take() {
                self.serve(call, false, &mut blocked);
                continue;
            }
            // Signal delivery may have interrupted a blocked operation. A
            // retry needs no CPU, but the signal handler must obey affinity.
            let Some(cpu) = self.choose_cpu(i, free) else {
                continue;
            };
            let task = &mut self.tasks[i];
            self.stats.enter(task, cpu);
            if cpu != 0 {
                let ctx = task.context.take().unwrap();
                task.remote_pages = ctx.space.resident();
                self.memory.assign(cpu, i, ctx);
                continue;
            }
            if self.cpus > 1 {
                self.tick.arm_quantum()
            }
            let start = memory::nanos();
            let irq = self.memory.enter(i, task.ctx_mut());
            let end = memory::nanos();
            if irq {
                self.tick.acknowledge();
            }
            let slice = Slice { start, end, irq };
            self.stats.returned(cpu, task.pid, slice);
            self.trap(slice, &mut blocked);
        }
    }

    fn trap(&mut self, slice: Slice, blocked: &mut [bool; TASKS]) {
        blocked.fill(false);
        let task = &mut self.tasks[self.current];
        task.usage.charge_user(slice.start, slice.end);
        task.sample_command(&self.memory);
        self.flush_serial();
        if slice.irq {
            return;
        }
        let r = &self.task().ctx().regs;
        if r.esr >> 26 != 0x15 {
            let signal = match r.esr >> 26 {
                0x20 | 0x24 => 11,
                0x22 | 0x26 => 7,
                0x3c => 5,
                _ => 4,
            };
            let address = if signal == 11 { r.far } else { r.pc };
            #[cfg(feature = "trace")]
            self.uart.write_args(format_args!(
                "Keruba fault pid={} esr={:#x} pc={:#x} far={:#x}\n",
                self.task().pid,
                r.esr,
                r.pc,
                r.far
            ));
            let info = SignalInfo::fault(signal, 1, address);
            let task = self.task_mut();
            if task.signals.mask() & (1 << (signal - 1)) != 0
                || task.signals.action(signal).unwrap().handler == 1
                || task.signals.queue(info).is_err()
            {
                self.exit_current(signal as u32);
            }
            return;
        }
        let call = Call {
            num: r.x[8] as u32 as usize,
            args: r.x[..6].try_into().unwrap(),
        };
        self.serve(call, true, blocked);
    }
    fn serve(&mut self, call: Call, _fresh: bool, blocked: &mut [bool; TASKS]) {
        let i = self.current;
        #[cfg(feature = "trace")]
        if _fresh {
            self.uart.write_args(format_args!(
                "\n[{}] syscall {} ",
                self.task().pid,
                call.num
            ));
        }
        self.fs.set_now(self.now());
        self.fs.set_caller(i);
        let start = memory::nanos();
        let result = self.dispatch(call.num, call.args);
        self.tasks[i].usage.charge_kernel(start);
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
            Err(RETRY) => self.task_mut().pending = Some(call),
            Err(RESUME) => {}
            result => {
                let task = self.task_mut();
                task.deadline = None;
                let value = result.unwrap_or_else(|errno| (-(errno as isize)) as usize);
                if task.state == State::Vfork {
                    task.saved_regs.as_mut().unwrap().x[0] = value;
                } else {
                    task.ctx_mut().regs.x[0] = value
                }
            }
        }
    }
}
