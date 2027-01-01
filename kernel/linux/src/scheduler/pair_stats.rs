use crate::memory::{Pair, Slice};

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
    pub(super) fn record(&mut self, pair: Pair, epoch: u64, local: Slice, worker: Slice) {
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
