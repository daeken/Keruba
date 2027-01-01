// The selected logical slot and the physical table can disagree. All
// three samples, the trap and the returned frame are independent inputs.
local_cycle_source!(checked_methods);

verus! {

#[derive(Clone, Copy)]
struct Slice { start: u64, end: u64, released: u64, irq: bool }

#[derive(Clone, Copy)]
struct Samples {
    before: (Option<usize>, u64),
    trapped: (Option<usize>, u64),
    detached: (Option<usize>, u64),
    saved: Registers,
    start: u64, end: u64, released: u64,
    irq: bool,
}

#[derive(Clone, Copy)]
enum Phase {
    Ready, Armed, Running, Trapped, Timed, Acknowledged, Stopped, Detached, Released,
}

struct LocalEngine<'a> {
    samples: Samples,
    mail: Mailbox,
    phase: Phase,
    entered: Ghost<Option<Registers>>,
    token: &'a u64,
}

spec fn fresh_local(e: LocalEngine) -> bool {
    e.phase == Phase::Ready && e.entered@ == None
}

spec fn local_result(ticket: Option<Ticket>, here: Ticket, table: u64, idle: u64,
                     initial: Registers, saved: Registers,
                     a: LocalEngine, b: LocalEngine, out: Option<Slice>) -> bool {
    let s = a.samples;
    let request = (Some(here.slot), table);
    let ran = ticket == Some(here) && table != idle && s.before == request;
    let stopped = ran && s.trapped == request;
    let withdrew = stopped && s.detached == (None, idle);
    &&& b.samples == s
    &&& b.mail == a.mail
    &&& b.entered@ == if ran { Some(initial) } else { None }
    &&& saved == if ran { s.saved } else { initial }
    &&& b.phase == if withdrew { Phase::Released } else if stopped { Phase::Detached }
        else if ran { Phase::Stopped } else { Phase::Ready }
    &&& out == if withdrew {
        Some(Slice { start: s.start, end: s.end, released: s.released, irq: s.irq })
    } else { None }
}

impl<'a> LocalEngine<'a> {
    fn current(&self) -> (observation: (Option<usize>, u64))
        requires self.phase == Phase::Ready || self.phase == Phase::Stopped
            || self.phase == Phase::Detached,
        ensures observation == if self.phase == Phase::Ready { self.samples.before }
            else if self.phase == Phase::Stopped { self.samples.trapped }
            else { self.samples.detached },
    {
        if matches!(self.phase, Phase::Ready) {
            self.samples.before
        } else if matches!(self.phase, Phase::Stopped) {
            self.samples.trapped
        } else {
            self.samples.detached
        }
    }

    fn arm(&mut self)
        requires old(self).phase == Phase::Ready,
        ensures *final(self) == (LocalEngine { phase: Phase::Armed, ..*old(self) }),
    {
        self.phase = Phase::Armed;
    }

    fn now(&mut self) -> (value: u64)
        requires old(self).phase == Phase::Armed || old(self).phase == Phase::Trapped
            || old(self).phase == Phase::Detached,
        ensures (*final(self), value) == if old(self).phase == Phase::Armed {
            (LocalEngine { phase: Phase::Running, ..*old(self) }, old(self).samples.start)
        } else if old(self).phase == Phase::Trapped {
            (LocalEngine { phase: Phase::Timed, ..*old(self) }, old(self).samples.end)
        } else {
            (LocalEngine { phase: Phase::Released, ..*old(self) }, old(self).samples.released)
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
        ensures *final(self) == (LocalEngine {
            phase: Phase::Trapped, entered: Ghost(Some(*old(regs))), ..*old(self)
        }), irq == old(self).samples.irq, *final(regs) == old(self).samples.saved,
    {
        self.phase = Phase::Trapped;
        self.entered = Ghost(Some(*regs));
        *regs = self.samples.saved;
        self.samples.irq
    }

    fn acknowledge(&mut self)
        requires old(self).phase == Phase::Timed, old(self).samples.irq,
        ensures *final(self) == (LocalEngine { phase: Phase::Acknowledged, ..*old(self) }),
    {
        self.phase = Phase::Acknowledged;
    }

    fn stop(&mut self)
        requires old(self).phase == (if old(self).samples.irq {
            Phase::Acknowledged
        } else { Phase::Timed }),
        ensures *final(self) == (LocalEngine { phase: Phase::Stopped, ..*old(self) }),
    {
        self.phase = Phase::Stopped;
    }

    fn detach(&mut self)
        requires old(self).phase == Phase::Stopped,
        ensures *final(self) == (LocalEngine { phase: Phase::Detached, ..*old(self) }),
    {
        self.phase = Phase::Detached;
    }
}


// Match the paired production calls across both response orderings.
// "early" can be an arbitrary frame, even the real worker frame. Neither
// its arrival nor a failed local readback releases the reservation.
fn checked_pair_cycle(
    s: &mut Outstanding<(Recipient, Context)>, worker: Choice, local: Choice,
    count: usize, sharing: Sharing, sent: u64, context: Context,
    early: Registers, fresh: Registers, table: u64, idle: u64,
    regs: &mut Registers, engine: &mut LocalEngine<'_>,
) -> (out: Option<(Recipient, Context)>)
    requires
        valid(old(s)), pairable(old(s), worker, local, count, sharing),
        bound((worker.owner, context), requested(worker, worker.owner.cpu)),
        fresh_local(*old(engine)),
    ensures
        valid(final(s)),
        final(s).epoch as int == old(s).epoch as int + 1,
        ({
            let obs = old(engine).samples;
            let user = (Some(local.root), table);
            let ran = table != idle && obs.before == user;
            let ok = ran && obs.trapped == user && obs.detached == (None, idle);
            let remote = stamped(requested(worker, worker.owner.cpu), final(s).epoch);
            &&& *final(regs) == if ran { obs.saved } else { *old(regs) }
            &&& final(engine).entered@ == if ran { Some(*old(regs)) } else { None }
            &&& ok == out.is_some()
            &&& if ok {
                &&& final(s).local.is_none() && final(s).waiting == 0
                &&& final(s).active@ == old(s).active@
                &&& out == Some((worker.owner, Context { regs: fresh, ..context }))
                &&& unreserved(final(s), worker.root)
            } else {
                &&& final(s).local == Some(stamped(requested(local, 0), final(s).epoch))
                &&& final(s).waiting == worker.owner.cpu
                &&& final(s).active@ == old(s).active@.update(remote.cpu as int, Some(Run {
                    ticket: remote, sent, context: (worker.owner, context),
                }))
                &&& !unreserved(final(s), worker.root)
            }
        }),
{
    let Ok((remote, here)) = s.issue_pair(
        worker, local, count, sent, sharing, (worker.owner, context),
    ) else { return None; };
    if s.recover(remote.cpu, remote, early).is_some() { return None; }
    let slice = s.run_local(here, table, idle, regs, engine);
    if s.may_access(remote.slot) { return None; }
    if slice.is_none() {
        let refused = s.recover(remote.cpu, remote, fresh);
        assert(refused.is_none());
        assert(s.active@[remote.cpu as int].unwrap().ticket.slot == worker.root);
        return None;
    }
    let got = s.recover(remote.cpu, remote, fresh)?;
    assert(s.active@ =~= old(s).active@);
    if s.recover(remote.cpu, remote, early).is_some() || !s.may_access(remote.slot) {
        return None;
    }
    Some(got)
}

}
