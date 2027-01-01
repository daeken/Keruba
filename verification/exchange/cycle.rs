// Model the device-facing primitives as a sequence of explicit observations.
// The worker step and exchange publication use their production bodies.
macro_rules! cycle_step {
    (fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        verus! { fn $name($($args)*) -> ($out: $ret) $($contract)* $body }
    };
}

worker_cycle_source!(checked_data, cycle_step);

verus! {
const CPUS: usize = 4;

// Preserve ticket identity as a whole. Only the CPU field is inspected
// during this interval. Registers are abstract values, with no ABI layout.
struct Ticket {
    cpu: usize,
    task: usize,
    principal: u64,
    slot: usize,
    generation: u64,
    epoch: u64,
}

#[derive(Clone, Copy)]
struct Registers {
    image: u64,
}

struct Slice {
    start: u64,
    end: u64,
    released: u64,
    irq: bool,
}

struct Samples {
    attached: u64,
    withdrawn: u64,
    start: u64,
    end: u64,
    released: u64,
    irq: bool,
    saved: Registers,
}

enum Phase {
    Ready, Attached, Armed, Running, Trapped, Timed, Acked, Stopped,
    Withdrawn, Released, Sent,
}

struct Engine<'a> {
    samples: &'a Samples,
    phase: Phase,
    active: u64,
    attached: Ghost<Option<u64>>,
    entered: Ghost<Option<Registers>>,
    withdrawn: Ghost<Option<u64>>,
    response: Ghost<Option<Delivery<Packet>>>,
}

spec fn fresh(e: Engine) -> bool {
    &&& e.phase == Phase::Ready
    &&& e.attached@ == None
    &&& e.entered@ == None
    &&& e.withdrawn@ == None
    &&& e.response@ == None
}

spec fn outcome(a: Engine, b: Engine, cpu: usize, idle: u64,
                cell: CellId, p: Packet, ok: bool) -> bool {
    let s = a.samples;
    let directed = 0 < cpu < CPUS && cpu == p.ticket.cpu && p.table != idle && a.active == idle;
    let ran = directed && s.attached == p.table;
    &&& b.samples == a.samples
    &&& ok == (ran && s.withdrawn == idle)
    &&& b.attached@ == if directed { Some(p.table) } else { None }
    &&& b.entered@ == if ran { Some(p.regs) } else { None }
    &&& b.withdrawn@ == if ran { Some(idle) } else { None }
    &&& b.active == if ran { s.withdrawn } else if directed { s.attached } else { a.active }
    &&& b.phase == if ok { Phase::Sent } else if ran { Phase::Withdrawn }
        else if directed { Phase::Attached } else { Phase::Ready }
    &&& b.response@ == if ok {
        Some(Delivery {
            cell, phase: RESPONSE, value: Some(Packet {
                ticket: p.ticket, table: p.table, regs: s.saved,
                slice: Slice { start: s.start, end: s.end, released: s.released, irq: s.irq },
            }),
        })
    } else { None }
}

impl<'a> Engine<'a> {
    fn current(&self) -> (table: u64)
        ensures table == self.active,
    {
        self.active
    }

    fn switch(&mut self, table: u64)
        requires old(self).phase == Phase::Ready || old(self).phase == Phase::Stopped,
        ensures *final(self) == if old(self).phase == Phase::Ready {
            Engine { phase: Phase::Attached, active: old(self).samples.attached,
                attached: Ghost(Some(table)), ..*old(self) }
        } else {
            Engine { phase: Phase::Withdrawn, active: old(self).samples.withdrawn,
                withdrawn: Ghost(Some(table)), ..*old(self) }
        },
    {
        if matches!(self.phase, Phase::Ready) {
            self.phase = Phase::Attached;
            self.active = self.samples.attached;
            self.attached = Ghost(Some(table));
        } else {
            self.phase = Phase::Withdrawn;
            self.active = self.samples.withdrawn;
            self.withdrawn = Ghost(Some(table));
        }
    }

    fn arm(&mut self)
        requires old(self).phase == Phase::Attached, old(self).attached@ == Some(old(self).active),
        ensures *final(self) == (Engine { phase: Phase::Armed, ..*old(self) }),
    {
        self.phase = Phase::Armed;
    }

    fn now(&mut self) -> (value: u64)
        requires
            old(self).phase == Phase::Armed || old(self).phase == Phase::Trapped
                || old(self).phase == Phase::Withdrawn,
            old(self).phase == Phase::Withdrawn ==> old(self).withdrawn@ == Some(old(self).active),
        ensures
            (*final(self), value) == if old(self).phase == Phase::Armed {
                (Engine { phase: Phase::Running, ..*old(self) }, old(self).samples.start)
            } else if old(self).phase == Phase::Trapped {
                (Engine { phase: Phase::Timed, ..*old(self) }, old(self).samples.end)
            } else {
                (Engine { phase: Phase::Released, ..*old(self) }, old(self).samples.released)
            },
    {
        if matches!(self.phase, Phase::Armed) {
            self.phase = Phase::Running;
            self.samples.start
        } else if matches!(self.phase, Phase::Trapped) {
            self.phase = Phase::Timed;
            self.samples.end
        } else {
            self.phase = Phase::Released;
            self.samples.released
        }
    }

    fn enter(&mut self, regs: &mut Registers) -> (irq: bool)
        requires old(self).phase == Phase::Running,
        ensures
            *final(self) == (Engine { phase: Phase::Trapped, entered: Ghost(Some(*old(regs))), ..*old(self) }),
            *final(regs) == old(self).samples.saved,
            irq == old(self).samples.irq,
    {
        self.phase = Phase::Trapped;
        self.entered = Ghost(Some(*regs));
        *regs = self.samples.saved;
        self.samples.irq
    }

    fn acknowledge(&mut self)
        requires old(self).phase == Phase::Timed, old(self).samples.irq,
        ensures *final(self) == (Engine { phase: Phase::Acked, ..*old(self) }),
    {
        self.phase = Phase::Acked;
    }

    fn stop(&mut self)
        requires old(self).phase == if old(self).samples.irq { Phase::Acked } else { Phase::Timed },
        ensures *final(self) == (Engine { phase: Phase::Stopped, ..*old(self) }),
    {
        self.phase = Phase::Stopped;
    }

    fn reply(&mut self, work: Work<'_, Packet>)
        requires old(self).phase == Phase::Released, work.ready(),
        ensures *final(self) == (Engine {
            phase: Phase::Sent, response: Ghost(Some(Delivery {
                cell: work.permit.slot.cell.id(), phase: RESPONSE, value: Some(work.value),
            })), ..*old(self)
        }),
    {
        let publication = work.finish();
        self.phase = Phase::Sent;
        self.response = Ghost(Some(publication@));
    }
}

} // verus!
