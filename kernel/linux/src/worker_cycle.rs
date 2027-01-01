//! Worker-side half of the dispatch protocol. The same function runs
//! on both secondary CPU implementations and on the hosted mailboxes.
//! No unsuccessful path returns the right to reuse the worker's root.

macro_rules! worker_cycle_source {
    ($data:ident, $step:ident) => {
        $data! {
            struct Packet {
                ticket: Ticket,
                table: u64,
                regs: Registers,
                slice: Slice,
            }
        }

        $step! {
            fn serve_packet(
                cpu: usize, idle: u64, engine: &mut Engine<'_>, mut work: Work<'_, Packet>,
            ) -> (done: bool)
            [
                requires
                    work.ready(), work.permit.claimed@ == Some(work.value),
                    fresh(*old(engine)),
                ensures
                    outcome(*old(engine), *final(engine), cpu, idle,
                        work.permit.slot.cell.id(), work.value, done),
            ]
            {
                let p = &mut work.value;
                if cpu == 0 || cpu >= CPUS || p.ticket.cpu != cpu
                    || p.table == idle || engine.current() != idle
                {
                    return false;
                }

                engine.switch(p.table);
                if engine.current() != p.table {
                    return false;
                }
                engine.arm();
                let start = engine.now();
                let irq = engine.enter(&mut p.regs);
                let end = engine.now();
                if irq {
                    engine.acknowledge();
                }
                engine.stop();

                // Switching back must drain user accesses and complete
                // the local invalidation. Check the installed idle root
                // before allowing a single release of the saved frame.
                engine.switch(idle);
                if engine.current() != idle {
                    return false;
                }
                let released = engine.now();
                p.slice = Slice { start, end, released, irq };
                engine.reply(work);
                true
            }
        }
    };
}

macro_rules! worker_data {
    ($($item:item)*) => { $($item)* };
}
macro_rules! worker_step {
    (fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        #[inline]
        fn $name($($args)*) -> $ret $body
    };
}
