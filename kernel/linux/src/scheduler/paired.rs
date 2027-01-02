//! The dispatcher may admit just the next two scheduling winners.
//! It regains both contexts before processing either trap.
use super::*;
use crate::priority::{self, WeightedTurn};
use memory::Pair;
use selection::pending_return;

#[macro_use]
#[path = "return_pair.rs"]
mod returns;

macro_rules! serve_step {
    (fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        fn $name($($args)*) $body
    };
}

returned_pair_source!(serve_step);

struct PairedService<'a, 'k> {
    kernel: &'a mut Kernel<'k>,
    blocked: &'a mut [bool; TASKS],
    mm: crate::resources::Key<crate::vm::Vm>,
}

impl PairedService<'_, '_> {
    fn charge(&mut self, i: usize, slice: Slice) {
        self.kernel.account_slice(i, slice);
    }

    fn syscall(&self, i: usize) -> bool {
        is_syscall(&self.kernel.tasks[i].ctx().regs)
    }

    fn finish(&mut self, i: usize, slice: Slice, reactivate: bool) {
        let k = &mut self.kernel;
        k.current = i;
        if reactivate {
            k.memory.activate(k.spaces[self.mm].space());
        }
        k.finish_trap(slice, self.blocked);
    }
}

impl Kernel<'_> {
    // A retry needs the syscall service loop. Any deliverable signal
    // needs normal delivery before entry. The first winner has already
    // checked the process alarm for this tick, including a group signal
    // that might have been directed to the other thread.
    fn partner(
        &mut self,
        first: Choice,
        cursor: usize,
        blocked: &[bool; TASKS],
        cost: i32,
    ) -> Option<(usize, Pair, Option<WeightedTurn>)> {
        if self.cpus < 2 || self.spaces.refs(self.task().mm) < 2 {
            return None;
        }
        let free = self.memory.free_cpus();
        if free != (1 << self.cpus) - 1 || self.process().killed {
            return None;
        }
        // The first turn has already paid its cost. Plan the very next
        // turn using that balance, before either thread can run again.
        // A repeat winner, a service turn or an unrelated task can never
        // be skipped in order to find a sibling.
        let turn = (cost != 0).then(|| priority::propose(&mut self.tasks, blocked, free));
        let next_blocked = turn.as_ref().map_or(blocked, |t| &t.blocked);
        let (next, peer) = selection::pick_peer(
            &self.tasks,
            next_blocked,
            cursor,
            free,
            first,
            self.process().dispositions.shared.pending(),
        );
        let (first, peer) = peer?;
        let pair = if first.owner.cpu == 0 {
            Pair {
                local: first,
                worker: peer,
            }
        } else {
            Pair {
                local: peer,
                worker: first,
            }
        };
        let owners = self.spaces.users(&self.tasks, first.owner.task);
        self.memory
            .can_pair(pair, self.space(), owners)
            .then_some((next, pair, turn))
    }

    pub(super) fn try_pair(
        &mut self,
        first: Choice,
        cursor: &mut usize,
        blocked: &mut [bool; TASKS],
        cost: i32,
    ) -> bool {
        let Some((next, pair, turn)) = self.partner(first, *cursor, blocked, cost) else {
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
        if let Some(turn) = turn {
            assert!(priority::commit_winner(
                turn,
                &mut self.tasks,
                second.owner.task,
            ));
        }
        self.stats.enter(&mut self.tasks[l], 0);
        self.stats.enter(&mut self.tasks[w], cpu);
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
        #[cfg(any(test, feature = "pair-stats"))]
        self.stats.pairs.record(pair, returned.epoch, local, worker);

        // A syscall can retire the entire group or replace the leader's
        // registers on exec. Both intervals belong to the old identities.
        self.memory.activate(self.spaces[mm].space());
        serve_pair(
            &mut PairedService {
                kernel: self,
                blocked,
                mm,
            },
            first.owner.task,
            (pair.local, local),
            (pair.worker, worker),
        );
        true
    }
}
