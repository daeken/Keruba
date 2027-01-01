// The producer may have returned before the local entry, return while
// CPU 0 waits, or fail to supply a reply. The ticket, saved frame and
// time samples in a reply are arbitrary. "ready" is a response visible
// immediately upon posting, "later" becomes visible only at wait.
pair_bridge_source!(checked_recovery);

verus! {

type Reply = (Ticket, Registers, Slice);

#[derive(Clone, Copy)]
struct Mailbox {
    ready: Option<Reply>,
    later: Option<Reply>,
    posted: Option<(Ticket, u64, Registers)>,
    waited: Option<(usize, u64)>,
    collected: Option<usize>,
}

spec fn unused(m: Mailbox) -> bool {
    &&& m.ready.is_none() || m.later.is_none()
    &&& m.posted.is_none() && m.waited.is_none() && m.collected.is_none()
}

spec fn answer(m: Mailbox) -> Option<Reply> {
    if m.ready.is_some() { m.ready } else { m.later }
}

impl<'a> LocalEngine<'a> {
    fn post(&mut self, ticket: Ticket, table: u64, regs: Registers)
        requires unused(old(self).mail), old(self).phase == Phase::Ready,
        ensures *final(self) == (LocalEngine {
            mail: Mailbox { posted: Some((ticket, table, regs)), ..old(self).mail },
            ..*old(self)
        }),
    {
        self.mail.posted = Some((ticket, table, regs));
    }

    fn await_worker(&mut self, cpu: usize, released: u64)
        requires
            old(self).phase == Phase::Released,
            released == old(self).samples.released,
            old(self).mail.posted.is_some(),
            old(self).mail.posted.unwrap().0.cpu == cpu,
            old(self).mail.waited.is_none(),
            old(self).mail.collected.is_none(),
        ensures *final(self) == (LocalEngine {
            mail: Mailbox {
                ready: answer(old(self).mail), later: None,
                waited: Some((cpu, released)), ..old(self).mail
            }, ..*old(self)
        }),
    {
        if self.mail.ready.is_none() {
            self.mail.ready = self.mail.later;
        }
        self.mail.later = None;
        self.mail.waited = Some((cpu, released));
    }

    fn complete(&mut self, cpu: usize) -> (out: Option<Reply>)
        requires
            old(self).phase == Phase::Released,
            old(self).mail.waited == Some((cpu, old(self).samples.released)),
            old(self).mail.collected.is_none(),
        ensures
            out == old(self).mail.ready,
            *final(self) == (LocalEngine {
                mail: Mailbox { ready: None, collected: Some(cpu), ..old(self).mail },
                ..*old(self)
            }),
    {
        self.mail.collected = Some(cpu);
        self.mail.ready.take()
    }
}

type Reservations = Outstanding<(Recipient, Context)>;

spec fn bridge_ready(s: &Reservations, remote: Ticket, here: Ticket) -> bool {
    &&& valid(s)
    &&& s.local == Some(here)
    &&& s.waiting == remote.cpu
    &&& exact(s, remote.cpu, remote)
    &&& bound(s.active@[remote.cpu as int].unwrap().context, remote)
}

spec fn bridge_result(
    a: Reservations, b: Reservations, remote: Ticket, here: Ticket, table: u64, idle: u64,
    before: Registers, after: Registers, first: LocalEngine, last: LocalEngine,
    out: Option<(Recipient, Context, Slice, Slice)>,
) -> bool {
    let reply = answer(first.mail);
    let saved = a.active@[remote.cpu as int].unwrap().context;
    let request = (Some(here.slot), table);
    let reads = first.samples;
    let ok = table != idle && reads.before == request && reads.trapped == request
        && reads.detached == (None, idle);
    let local = Slice {
        start: reads.start, end: reads.end, released: reads.released, irq: reads.irq,
    };
    let posted = Mailbox {
        posted: Some((remote, table, saved.1.regs)), ..first.mail
    };
    // Do not infer an older pending reply from the CPU number alone.
    let matched = ok && reply.is_some() && reply.unwrap().0 == remote;
    &&& local_result(Some(here), here, table, idle, before, after,
            first, LocalEngine { mail: first.mail, ..last }, if ok { Some(local) } else { None })
    &&& last.mail == (if ok {
        Mailbox { ready: None, later: None, waited: Some((remote.cpu, reads.released)),
            collected: Some(remote.cpu), ..posted }
    } else { posted })
    &&& b.epoch == a.epoch
    &&& b.local == (if ok { None } else { a.local })
    &&& if matched {
        &&& b.waiting == 0
        &&& b.active@ == a.active@.update(remote.cpu as int, None::<Run<(Recipient, Context)>>)
        &&& unreserved(&b, remote.slot)
        &&& out == Some((saved.0, Context { regs: reply.unwrap().1, ..saved.1 },
                         reply.unwrap().2, local))
    } else {
        &&& out.is_none()
        &&& b.active@ == a.active@
        &&& b.waiting == a.waiting
        &&& !unreserved(&b, remote.slot)
    }
}


// Compose the two linked bodies. The caller still supplies the selected
// threads and the hardware table lookup. No ticket, epoch, or registers
// are supplied to the transfer independently of this issue step.
fn issued_transfer(
    s: &mut Reservations, worker: Choice, local: Choice, count: usize,
    sharing: Sharing, sent: u64, context: Context, table: u64, idle: u64,
    regs: &mut Registers, engine: &mut LocalEngine<'_>,
) -> (out: Option<(Recipient, Context, Slice, Slice)>)
    requires
        valid(old(s)), pairable(old(s), worker, local, count, sharing),
        bound((worker.owner, context), requested(worker, worker.owner.cpu)),
        fresh_local(*old(engine)), unused(old(engine).mail),
    ensures
        valid(final(s)),
        final(s).epoch as int == old(s).epoch as int + 1,
        ({
            let remote = stamped(requested(worker, worker.owner.cpu), final(s).epoch);
            let obs = old(engine).samples;
            let user = (Some(local.root), table);
            let ok = table != idle && obs.before == user && obs.trapped == user
                && obs.detached == (None, idle);
            let response = answer(old(engine).mail);
            let success = ok && response.is_some() && response.unwrap().0 == remote;
            &&& final(engine).mail.posted == Some((remote, table, context.regs))
            &&& final(engine).mail.collected.is_some() == ok
            &&& final(engine).mail.waited.is_some() == ok
            &&& (!ok ==> final(engine).mail.ready == old(engine).mail.ready)
            &&& final(s).local.is_none() == ok
            &&& unreserved(final(s), worker.root) == success
            &&& (final(s).waiting == 0) == success
            &&& out.is_some() == success
            &&& (success ==> {
                &&& *final(regs) == obs.saved
                &&& out == Some((worker.owner, Context { regs: response.unwrap().1, ..context },
                    response.unwrap().2, Slice { start: obs.start, end: obs.end,
                        released: obs.released, irq: obs.irq }))
            })
        }),
{
    let Ok((remote, here)) = s.issue_pair(
        worker, local, count, sent, sharing, (worker.owner, context),
    ) else { return None; };
    s.transfer_pair(remote, here, table, idle, regs, engine)
}

}
