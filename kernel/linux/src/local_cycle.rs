//! CPU 0's half of a paired user interval. The worker can already have
//! answered. Its right to the shared translations remains reserved until
//! the local ticket is withdrawn here and its own reply is accepted.

macro_rules! local_cycle_source {
    ($methods:ident) => {
        $methods! {
            impl<C> Outstanding<C> {
                pub(super) fn run_local(
                    &mut self, here: Ticket, table: u64, idle: u64,
                    regs: &mut Registers, engine: &mut LocalEngine<'_>,
                ) -> (out: Option<Slice>)
                [
                    requires valid(old(self)), fresh_local(*old(engine)),
                    ensures
                        valid(final(self)), step(old(self), final(self), None),
                        local_result(old(self).local, here, table, idle,
                            *old(regs), *final(regs), *old(engine), *final(engine), out),
                        out.is_none() ==> *final(self) == *old(self),
                        out.is_some() ==> final(self).local.is_none() && final(self).waiting > 0,
                        final(self).active@ == old(self).active@,
                        final(self).epoch == old(self).epoch, final(self).waiting == old(self).waiting,
                ]
                {
                    if !self.holds_local(here) || table == idle {
                        return None;
                    }
                    let (slot, root) = engine.current();
                    if slot != Some(here.slot) || root != table {
                        return None;
                    }
                    engine.arm();
                    let start = engine.now();
                    let irq = engine.enter(regs);
                    let end = engine.now();
                    if irq {
                        engine.acknowledge();
                    }
                    engine.stop();

                    // Check both the selected slot and the installed table
                    // on either side of the local invalidation.
                    let (prior, user) = engine.current();
                    if prior != Some(here.slot) || user != table {
                        return None;
                    }
                    engine.detach();
                    let (after, installed) = engine.current();
                    if after.is_some() || installed != idle {
                        return None;
                    }
                    let released = engine.now();
                    if !self.withdraw_local(here) {
                        return None;
                    }
                    Some(Slice { start, end, released, irq })
                }
            }
        }
    };
}
