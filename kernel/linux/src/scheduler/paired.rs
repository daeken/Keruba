//! The dispatcher may admit just the next two round-robin winners.
//! It regains both contexts before processing either trap.
use super::*;
use memory::Pair;

impl Kernel<'_> {
    // A retry needs the syscall service loop. Any deliverable signal
    // needs normal delivery before entry. The first winner has already
    // checked the process alarm for this tick, including a group signal
    // that might have been directed to the other thread.
    fn partner(
        &self,
        first: Choice,
        cursor: usize,
        blocked: &[bool; TASKS],
        cost: i32,
    ) -> Option<(usize, Pair)> {
        // Keep weighted scheduling unchanged. In the ordinary case we
        // advance by two only if the immediate next choice can enter.
        if cost != 0 || self.cpus < 2 || self.spaces.refs(self.task().mm) < 2 {
            return None;
        }
        let free = self.memory.free_cpus();
        if free != (1 << self.cpus) - 1 {
            return None;
        }
        let (next, winner) = selection::pick(&self.tasks, blocked, cursor, free);
        let winner = winner?;
        let j = winner.owner.task;
        let t = &self.tasks[j];
        if j == first.owner.task
            || t.group != self.task().group
            || t.mm != self.task().mm
            || t.pending.is_some()
            || self.process().killed
            || (t.signals.pending() | self.process().dispositions.shared.pending())
                & !t.signals.mask()
                != 0
        {
            return None;
        }
        let pair = if first.owner.cpu == 0 {
            let worker = selection::place(&self.tasks, winner, free & !1)?;
            Pair {
                local: first,
                worker,
            }
        } else {
            let local = selection::place(&self.tasks, winner, 1)?;
            Pair {
                local,
                worker: first,
            }
        };
        let owners = self.spaces.users(&self.tasks, first.owner.task);
        self.memory
            .can_pair(pair, self.space(), owners)
            .then_some((next, pair))
    }

    pub(super) fn try_pair(
        &mut self,
        first: Choice,
        cursor: &mut usize,
        blocked: &mut [bool; TASKS],
        cost: i32,
    ) -> bool {
        let Some((next, pair)) = self.partner(first, *cursor, blocked, cost) else {
            return false;
        };
        let cpu = pair.worker.owner.cpu;
        let w = pair.worker.owner.task;
        let l = pair.local.owner.task;
        let second = if w == first.owner.task {
            pair.local
        } else {
            pair.worker
        };
        let mm = self.tasks[w].mm;
        let owners = self.spaces.users(&self.tasks, w);
        self.stats
            .enter(&mut self.tasks[second.owner.task], second.owner.cpu);
        assert_eq!(self.tasks[w].choice(w), Some(pair.worker));
        assert_eq!(self.tasks[l].choice(l), Some(pair.local));
        assert_eq!(self.current, first.owner.task);
        *cursor = next;
        let (_, remote, space) = Recipient::take(
            Some(pair.worker.owner),
            &mut self.tasks[w].context,
            &mut self.spaces[mm].space,
        )
        .expect("paired worker requires context and root");
        let returned = self.memory.run_pair(
            pair,
            remote.pair(space),
            self.tasks[l].ctx_mut(),
            owners,
            &mut self.tick,
        );
        assert!(
            self.stats.cores[cpu]
                .dispatched
                .replace(returned.sent)
                .is_none()
        );
        let worker = returned.worker;
        let local = returned.local;
        self.restore_worker(pair.worker.owner, returned.context, worker);
        assert_eq!(self.tasks[l].choice(l), Some(pair.local));
        self.stats.returned(0, pair.local.owner.tid, local);
        self.stats.pairs.record(pair, returned.epoch, local, worker);

        // A syscall can retire the entire group or replace the leader's
        // registers on exec. Both intervals belong to the old identities.
        self.memory.activate(self.spaces[mm].space());
        self.account_slice(l, local);
        self.account_slice(w, worker);
        let (a, b) = if first == pair.local {
            ((pair.local, local), (pair.worker, worker))
        } else {
            ((pair.worker, worker), (pair.local, local))
        };
        // Classify synchronous faults against the mapping that faulted,
        // before a sibling syscall can change it.
        let (a, b) = if !b.1.irq && !is_syscall(&self.tasks[b.0.owner.task].ctx().regs) {
            (b, a)
        } else {
            (a, b)
        };
        self.current = a.0.owner.task;
        self.finish_trap(a.1, blocked);
        let j = b.0.owner.task;
        if self.tasks[j].choice(j) == Some(b.0) {
            self.current = j;
            self.memory.activate(self.spaces[mm].space());
            self.finish_trap(b.1, blocked);
        }
        true
    }
}

// Preserve the largest measured overlap for each of the first 32
// unordered TID pairs. TIDs aren't recycled. Counters distinguish
// untracked intervals from a run that never formed any pair.
#[derive(Clone, Copy)]
struct Peak {
    pair: Pair,
    epoch: u64,
    runs: u64,
    local: Slice,
    worker: Slice,
    overlap: u64,
}

#[derive(Default)]
pub(super) struct Measurements {
    runs: u64,
    omitted: u64,
    peaks: [Option<Peak>; 32],
}

impl Measurements {
    fn record(&mut self, pair: Pair, epoch: u64, local: Slice, worker: Slice) {
        self.runs += 1;
        let overlap = local
            .end
            .min(worker.end)
            .saturating_sub(local.start.max(worker.start));
        let sample = Peak {
            pair,
            epoch,
            runs: 1,
            local,
            worker,
            overlap,
        };
        let tid = |p: Pair| {
            let a = p.local.owner.tid;
            let b = p.worker.owner.tid;
            (a.min(b), a.max(b))
        };
        for slot in &mut self.peaks {
            let Some(peak) = slot else {
                *slot = Some(sample);
                return;
            };
            if tid(peak.pair) == tid(pair) {
                peak.runs += 1;
                if overlap > peak.overlap {
                    *peak = Peak {
                        runs: peak.runs,
                        ..sample
                    };
                }
                return;
            }
        }
        self.omitted += 1;
    }

    pub(super) fn write(&self, uart: &mut crate::Uart) {
        let peaks = self.peaks.iter().flatten();
        uart.write_args(format_args!(
            "Keruba pairs runs={} tracked={} omitted={}\n",
            self.runs,
            peaks.clone().count(),
            self.omitted,
        ));
        for peak in peaks {
            let primary = peak.pair.local;
            let other = peak.pair.worker.owner;
            let a = peak.local;
            let b = peak.worker;
            uart.write_args(format_args!(
                concat!(
                    "Keruba pair cpu={} local={} worker={} pid={} epoch={} vm={} root={} runs={}",
                    " start0={} end0={} idle0={} start1={} end1={} idle1={} overlap_ns={}\n"
                ),
                other.cpu,
                primary.owner.tid,
                other.tid,
                other.pid,
                peak.epoch,
                other.generation,
                primary.root_generation,
                peak.runs,
                a.start,
                a.end,
                a.released,
                b.start,
                b.end,
                b.released,
                peak.overlap,
            ));
        }
    }
}
