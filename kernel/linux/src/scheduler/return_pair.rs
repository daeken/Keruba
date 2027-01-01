//! CPU 0 has recovered both register frames and activated the shared map.
//! The first trap can replace the image or remove the entire thread group.
macro_rules! returned_pair_source {
    ($step:ident) => {
        $step! {
            fn serve_pair(
                turns: &mut PairedService,
                first: usize,
                local: (Choice, Slice),
                worker: (Choice, Slice),
            ) -> (out: ())
            [
                requires ready_pair(old(turns), first, local, worker),
                ensures served_pair(old(turns), final(turns), first, local, worker),
            ]
            {
                // Both intervals belong to the old process, even on exit.
                turns.charge(local.0.owner.task, local.1);
                turns.charge(worker.0.owner.task, worker.1);
                let (a, b) = if first == local.0.owner.task {
                    (local, worker)
                } else {
                    (worker, local)
                };
                // Classify a synchronous fault before a sibling syscall
                // can change the mapping on which the fault was taken.
                let (a, b) = if !b.1.irq && !turns.syscall(b.0.owner.task) {
                    (b, a)
                } else {
                    (a, b)
                };
                turns.finish(a.0.owner.task, a.1, false);
                if pending_return(&turns.kernel.tasks, b.0) {
                    turns.finish(b.0.owner.task, b.1, true);
                }
            }
        }
    };
}
