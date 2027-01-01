//! CPU 0 owns the worker reservation from publication until both
//! processors have left user space. Even a reply already available at
//! post must stay in the mailbox if the local check fails.
macro_rules! pair_bridge_source {
    ($method:ident) => {
        $method! {
            impl Outstanding<(Recipient, Context)> {
                pub(super) fn transfer_pair(
                    &mut self, remote: Ticket, here: Ticket, table: u64, idle: u64,
                    regs: &mut Registers, engine: &mut LocalEngine<'_>,
                ) -> (out: Option<(Recipient, Context, Slice, Slice)>)
                [
                    requires
                        bridge_ready(old(self), remote, here),
                        fresh_local(*old(engine)), unused(old(engine).mail),
                    ensures
                        valid(final(self)),
                        bridge_result(*old(self), *final(self), remote, here,
                            table, idle, *old(regs), *final(regs),
                            *old(engine), *final(engine), out),
                ]
                {
                    let cpu = remote.cpu;
                    let Some(run) = &self.active[cpu] else { return None; };
                    engine.post(remote, table, run.context.1.regs);
                    let local = self.run_local(here, table, idle, regs, engine)?;
                    if self.task(cpu) != Some(remote.task) {
                        return None;
                    }
                    engine.await_worker(cpu, local.released);
                    let (receipt, frame, worker) = engine.complete(cpu)?;
                    let (owner, context) = self.recover(cpu, receipt, frame)?;
                    Some((owner, context, worker, local))
                }
            }
        }
    };
}
