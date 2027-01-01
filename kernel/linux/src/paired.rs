//! Synchronous shared-root user entry. Only this module owns the two
//! register files and the bank while both CPUs may execute user code.
//! The worker reservation holds the unique Space, including edit rights.
use super::handoff::Ticket;
use super::{Choice, Context, Memory, Slice, Space, ThreadContext, nanos, platform};

#[derive(Clone, Copy)]
pub(crate) struct Pair {
    pub worker: Choice,
    pub local: Choice,
}

pub(crate) struct ReturnedPair {
    pub context: Context,
    pub sent: u64,
    #[cfg(any(test, feature = "pair-stats"))]
    pub epoch: u64,
    pub worker: Slice,
    pub local: Slice,
}

pub(super) struct LocalEngine<'a> {
    pub(super) mmu: &'a mut super::Mmu,
    pub(super) tick: &'a mut crate::Tick,
}

impl LocalEngine<'_> {
    pub(super) fn post(&mut self, remote: Ticket, table: u64, regs: super::Registers) {
        platform::post(remote, table, regs);
    }

    pub(super) fn await_worker(&mut self, cpu: usize, _local_release: u64) {
        platform::await_trap(cpu);
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::waited(_local_release);
    }

    pub(super) fn complete(&mut self, cpu: usize) -> Option<(Ticket, super::Registers, Slice)> {
        platform::healthy();
        platform::complete(cpu)
    }

    pub(super) fn current(&self) -> (Option<usize>, u64) {
        self.mmu.observed_root()
    }

    pub(super) fn arm(&mut self) {
        self.tick.arm_quantum();
    }

    pub(super) fn now(&self) -> u64 {
        nanos()
    }

    pub(super) fn enter(&mut self, regs: &mut super::Registers) -> bool {
        self.mmu.enter(regs)
    }

    pub(super) fn acknowledge(&mut self) {
        self.tick.acknowledge();
    }

    pub(super) fn stop(&mut self) {
        self.tick.stop();
    }

    pub(super) fn detach(&mut self) {
        self.mmu.switch(None);
    }
}

impl Memory {
    pub(crate) fn can_pair(&self, pair: Pair, space: &Space, owners: usize) -> bool {
        self.resident(pair.worker, space)
            && self.resident(pair.local, space)
            && self
                .runs
                .can_pair(pair.worker, pair.local, self.cpus, space.sharing(owners))
    }

    // Between post and collect, do not call back into the dispatcher,
    // translate a user address, edit shared leaves or borrow any user data.
    // The local context is exclusively borrowed until both CPUs are idle.
    #[must_use]
    pub(crate) fn run_pair(
        &mut self,
        pair: Pair,
        context: Context,
        local: &mut ThreadContext,
        owners: usize,
        tick: &mut crate::Tick,
    ) -> ReturnedPair {
        assert_eq!(pair.worker, context.choice(pair.worker.owner));
        assert_eq!(pair.local, local.choice(pair.local.owner));
        let slot = context.space.key.slot;
        assert_eq!(context.binding, context.space.key);
        assert_eq!(local.binding, context.space.key);
        assert!(self.can_pair(pair, &context.space, owners));
        let sharing = context.space.sharing(owners);

        // Prepare both attachments before publication. CPU 0 loads the
        // same immutable user subtree the worker will install. Neither CPU
        // can modify a user translation until both attachments are gone.
        self.mmu.switch(None);
        let idle = self.mmu.idle_table();
        let table = self.mmu.user_table(slot);
        self.mmu.switch(Some(slot));
        let sent = nanos();
        let Ok((remote, here)) = self.runs.issue_pair(
            pair.worker,
            pair.local,
            self.cpus,
            sent,
            sharing,
            (pair.worker.owner, context),
        ) else {
            panic!("cannot reserve both user entries")
        };
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::issued(
            remote.cpu,
            remote.task,
            remote.epoch,
            remote.principal,
            remote.generation,
            sent,
        );
        let mut engine = LocalEngine {
            mmu: &mut self.mmu,
            tick,
        };
        let (owner, context, worker, local) = self
            .runs
            .transfer_pair(remote, here, table, idle, &mut local.regs, &mut engine)
            .expect("invalid paired handoff");
        self.authorize(&context.space);
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::collected(remote.cpu, sent, worker.released);
        assert_eq!(owner, pair.worker.owner);
        ReturnedPair {
            context,
            sent,
            #[cfg(any(test, feature = "pair-stats"))]
            epoch: remote.epoch,
            worker,
            local,
        }
    }
}
