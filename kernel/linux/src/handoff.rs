//! Execution reservations owned by the sole dispatcher. The linked methods
//! and their Verus expansion share these bodies, including the array updates.
use super::Choice;

macro_rules! handoff_source {
    ($data:ident, $methods:ident, $scan:ident, $facts:ident) => {
        $data! {
            pub(super) const CPUS: usize = 4;

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Ticket {
                pub cpu: usize,
                pub task: usize,
                pub principal: u64,
                pub slot: usize,
                pub generation: u64,
                pub epoch: u64,
            }

            // A live reservation owns the suspended context. Keeping these
            // together rules out an occupied CPU with no context to return.
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            struct Run<C> {
                ticket: Ticket,
                sent: u64,
                context: C,
            }

            // The dispatcher samples these counters while it holds the
            // selected translation root and its live VM reference.
            #[derive(Clone, Copy, Debug)]
            pub(super) struct Sharing {
                pub owners: usize,
                pub aliases: usize,
                pub snapshots: usize,
            }

            pub(super) struct Outstanding<C> {
                // Zero allows independent entries. Otherwise this worker
                // must return before any new entry or mapping access.
                waiting: usize,
                epoch: u64,
                active: [Option<Run<C>>; CPUS],
            }
        }

        // Called on CPU 0 between user entries. A completed worker stays
        // occupied until its matching receipt has actually been collected.
        $scan! {
            pub fn free_mask(&self, count: usize) -> (out: usize)
            [
                requires 1 <= count <= CPUS,
                ensures free_prefix(self, count, out),
            ]
            {
                let mut free = 1usize;
                let mut i = 1usize;
                $facts! { initial_free(self); }
            }
            while [i < count]
            [
                invariant
                    1 <= i <= count <= CPUS,
                    free_prefix(self, i, free),
                decreases count - i,
            ]
            {
                $facts! { extend_free(self, i, free); }
                if self.active[i].is_none() {
                    free |= 1usize << i;
                }
                i += 1;
            }
            { free }
        }

        $scan! {
            pub fn idle(&self, slot: usize) -> (out: bool)
            [ensures out == unreserved(self, slot),]
            { let mut i = 0usize; }
            while [i < CPUS]
            [invariant i <= CPUS, clear_prefix(self, slot, i as int), decreases CPUS - i,]
            {
                if let Some(run) = &self.active[i] {
                    let t = run.ticket;
                    if t.slot == slot {
                        return false;
                    }
                }
                i += 1;
            }
            { true }
        }

        $scan! {
            pub fn available(&self, ticket: Ticket) -> (out: bool)
            [ensures out == (self.waiting == 0 && compatible(self, ticket, CPUS as int)),]
            {
                if self.waiting != 0 { return false; }
                let mut i = 0usize;
            }
            while [i < CPUS]
            [invariant i <= CPUS, compatible(self, ticket, i as int), decreases CPUS - i,]
            {
                if let Some(run) = &self.active[i] {
                    let t = run.ticket;
                    if ticket.cpu == t.cpu || ticket.task == t.task
                        || ticket.slot == t.slot || ticket.principal == t.principal
                    {
                        return false;
                    }
                }
                i += 1;
            }
            { true }
        }

        $methods! {
            impl<C> Outstanding<C> {
                pub fn new() -> (out: Self)
                [
                    ensures valid(&out), out.epoch == 0, out.waiting == 0,
                        forall |i:int| 0 <= i < CPUS ==> #[trigger] out.active@[i] == None::<Run<C>>,
                ]
                {
                    Self { waiting: 0, epoch: 0, active: [None, None, None, None] }
                }

                pub fn must_wait(&self) -> (out: bool)
                [ensures out == (self.waiting != 0),]
                {
                    self.waiting != 0
                }

                pub fn may_access(&self, slot: usize) -> (out: bool)
                [ensures out == (self.waiting == 0 && unreserved(self, slot)),]
                {
                    !self.must_wait() && self.idle(slot)
                }

                pub fn task(&self, cpu: usize) -> (out: Option<usize>)
                [
                    ensures out == if cpu < CPUS {
                        match self.active@[cpu as int] {
                            Some(run) => Some(run.ticket.task),
                            None => None,
                        }
                    } else { None },
                ]
                {
                    if cpu >= CPUS {
                        return None;
                    }
                    match &self.active[cpu] {
                        Some(run) => Some(run.ticket.task),
                        None => None,
                    }
                }

                pub fn sent(&self, cpu: usize) -> (out: Option<u64>)
                [
                    ensures out == if cpu < CPUS {
                        match self.active@[cpu as int] {
                            Some(run) => Some(run.sent),
                            None => None,
                        }
                    } else { None },
                ]
                {
                    if cpu >= CPUS {
                        return None;
                    }
                    match &self.active[cpu] {
                        Some(run) => Some(run.sent),
                        None => None,
                    }
                }

                pub fn request(choice: Choice) -> (ticket: Ticket)
                [
                    ensures
                        ticket.task == choice.owner.task, ticket.cpu == choice.owner.cpu,
                        ticket.principal == choice.principal,
                        ticket.slot == choice.root, ticket.generation == choice.root_generation,
                        ticket.epoch == 0,
                ]
                {
                    Ticket {
                        cpu: choice.owner.cpu,
                        task: choice.owner.task,
                        principal: choice.principal,
                        slot: choice.root,
                        generation: choice.root_generation,
                        epoch: 0,
                    }
                }

                // Inspect this before removing either local slot. Only
                // issue() can actually consume the epoch and install a run.
                pub fn issue_epoch(&self, ticket: Ticket, count: usize, sharing: Sharing) -> (out: Option<u64>)
                [
                    ensures
                        out.is_some() == (admissible(self, ticket, count) && observed(sharing)),
                        out.is_some() ==> out.unwrap() as int == self.epoch as int + 1,
                ]
                {
                    if count > CPUS || ticket.cpu == 0 || ticket.cpu >= count
                        || ticket.generation == 0 || ticket.principal == 0
                        || sharing.owners == 0 || sharing.snapshots > sharing.aliases
                        || !self.available(ticket)
                    {
                        return None;
                    }
                    self.epoch.checked_add(1)
                }

                pub fn issue(&mut self, ticket: Ticket, count: usize, sent: u64, sharing: Sharing, context: C)
                    -> (out: Result<Ticket, C>)
                [
                    requires valid(old(self)),
                    ensures
                        valid(final(self)),
                        step(old(self), final(self), None),
                        out.is_ok() == (admissible(old(self), ticket, count) && observed(sharing)),
                        match out {
                            Err(c) => *final(self) == *old(self) && c == context,
                            Ok(signed) => {
                                &&& final(self).waiting == (if serial(sharing) { ticket.cpu } else { 0usize })
                                &&& signed == stamped(ticket, final(self).epoch)
                                &&& final(self).epoch as int == old(self).epoch as int + 1
                                &&& old(self).active@[ticket.cpu as int].is_none()
                                &&& final(self).active@ == old(self).active@.update(ticket.cpu as int,
                                    Some(Run { ticket: signed, sent, context }))
                                &&& final(self).active@[ticket.cpu as int] == Some(Run { ticket: signed, sent, context })
                                &&& !unreserved(final(self), ticket.slot)
                            },
                        },
                ]
                {
                    let Some(epoch) = self.issue_epoch(ticket, count, sharing) else {
                        return Err(context);
                    };
                    let signed = Ticket { epoch, ..ticket };
                    if sharing.owners > 1 || sharing.aliases > sharing.snapshots {
                        self.waiting = ticket.cpu;
                    }
                    self.epoch = epoch;
                    self.active[ticket.cpu] = Some(Run { ticket: signed, sent, context });
                    Ok(signed)
                }

                pub fn accept(&mut self, source: usize, receipt: Ticket) -> (out: Option<C>)
                [
                    requires valid(old(self)),
                    ensures
                        valid(final(self)),
                        step(old(self), final(self), if out.is_some() { Some(receipt) } else { None }),
                        out.is_some() == exact(old(self), source, receipt),
                        final(self).epoch == old(self).epoch,
                        match out {
                            None => *final(self) == *old(self),
                            Some(context) => {
                                &&& final(self).waiting == (if source == old(self).waiting { 0usize } else { old(self).waiting })
                                &&& old(self).active@[source as int].unwrap().context == context
                                &&& final(self).active@ == old(self).active@.update(source as int, None::<Run<C>>)
                                &&& unreserved(final(self), receipt.slot)
                            },
                        },
                ]
                {
                    if source == 0 || source >= CPUS {
                        return None;
                    }
                    let Some(run) = &self.active[source] else { return None; };
                    let t = run.ticket;
                    if t.cpu != receipt.cpu || t.task != receipt.task
                        || t.principal != receipt.principal || t.slot != receipt.slot
                        || t.generation != receipt.generation || t.epoch != receipt.epoch
                    {
                        return None;
                    }
                    if self.waiting == source {
                        self.waiting = 0;
                    }
                    let run = self.active[source].take()?;
                    Some(run.context)
                }
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! methods {
    (impl<$param:ident> $ty:ident<$arg:ident> {
        $($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block)*
    }) => {
        impl<$param> $ty<$arg> {
            $($vis fn $name($($args)*) -> $ret $body)*
        }
    };
}

macro_rules! scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
        impl<C> Outstanding<C> {
            $vis fn $name($($args)*) -> $ret {
                $($start)*
                while $($condition)* $body
                $($end)*
            }
        }
    };
}

macro_rules! erase {
    ($($statement:tt)*) => {};
}

handoff_source!(data, methods, scan, erase);

#[cfg(test)]
impl<C> Outstanding<C> {
    pub(super) fn held_for_test(&self, cpu: usize) -> &C {
        &self.active[cpu].as_ref().unwrap().context
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PRIVATE: Sharing = Sharing {
        owners: 1,
        aliases: 0,
        snapshots: 0,
    };
    const T: Ticket = Ticket {
        cpu: 1,
        task: 2,
        principal: 3,
        slot: 4,
        generation: 5,
        epoch: 0,
    };
    const U: Ticket = Ticket {
        cpu: 2,
        task: 3,
        principal: 9,
        slot: 5,
        generation: 7,
        epoch: 0,
    };

    #[test]
    fn exclusivity_and_completion_are_bound_to_the_exact_dispatch() {
        let mut runs = Outstanding::new();
        let one = runs.issue(T, 4, 100, PRIVATE, 17).unwrap();
        for bad in [
            Ticket { cpu: 1, ..U },
            Ticket { task: 2, ..U },
            Ticket { principal: 3, ..U },
            Ticket { slot: 4, ..U },
            Ticket { cpu: 0, ..U },
            Ticket { cpu: 4, ..U },
        ] {
            let before = (runs.epoch, runs.active);
            assert_eq!(runs.issue(bad, 4, 101, PRIVATE, 19), Err(19));
            assert_eq!((runs.epoch, runs.active), before);
        }
        let two = runs.issue(U, 4, 102, PRIVATE, 29).unwrap();
        assert!(!runs.idle(4) && !runs.idle(5));
        for bad in [
            Ticket { cpu: 2, ..one },
            Ticket { task: 3, ..one },
            Ticket {
                principal: 9,
                ..one
            },
            Ticket { slot: 5, ..one },
            Ticket {
                generation: 7,
                ..one
            },
            Ticket { epoch: 2, ..one },
        ] {
            let before = (runs.epoch, runs.active);
            assert_eq!(runs.accept(1, bad), None);
            assert_eq!(runs.accept(2, one), None);
            assert_eq!((runs.epoch, runs.active), before);
        }
        assert_eq!(runs.accept(1, one), Some(17));
        assert!(runs.idle(4) && !runs.idle(5));
        let later = runs.issue(T, 4, 303, PRIVATE, 31).unwrap();
        assert_eq!(runs.accept(1, one), None);
        assert!(!runs.idle(4));
        assert_eq!(runs.accept(1, later), Some(31));
        assert_eq!(runs.accept(1, later), None);
        assert_eq!(runs.accept(2, two), Some(29));
        assert!(runs.idle(4) && runs.idle(5));
    }

    #[test]
    fn rejected_issue_and_out_of_order_returns_preserve_noncopy_contexts() {
        let mut runs = Outstanding::new();
        let one = runs
            .issue(T, 4, 101, PRIVATE, String::from("first"))
            .unwrap();
        let two = runs
            .issue(U, 4, 202, PRIVATE, String::from("second"))
            .unwrap();
        let refused = runs
            .issue(T, 4, 303, PRIVATE, String::from("refused"))
            .unwrap_err();
        assert_eq!(refused, "refused");
        assert_eq!(runs.sent(1), Some(101));
        assert_eq!(runs.sent(2), Some(202));
        assert_eq!(runs.sent(CPUS), None);
        assert_eq!(runs.accept(2, one), None);
        assert_eq!(runs.accept(2, two).as_deref(), Some("second"));
        assert_eq!(runs.sent(2), None);
        assert_eq!(runs.task(2), None);
        assert_eq!(runs.sent(1), Some(101));
        assert_eq!(runs.task(1), Some(T.task));
        assert_eq!(runs.accept(1, one).as_deref(), Some("first"));
        assert_eq!(runs.sent(1), None);
    }

    #[test]
    fn every_online_set_excludes_exactly_the_reserved_workers_until_return() {
        for count in 1..=CPUS {
            let online = (1usize << count) - 1;
            for reserved in (0..=online).step_by(2) {
                let mut runs = Outstanding::new();
                let mut issued = Vec::new();
                for cpu in 1..count {
                    if reserved & (1 << cpu) != 0 {
                        let req = Ticket {
                            cpu,
                            task: cpu,
                            slot: cpu,
                            principal: cpu as u64,
                            ..T
                        };
                        issued.push(runs.issue(req, count, 42, PRIVATE, cpu).unwrap());
                    }
                }
                let mut free = online ^ reserved;
                assert_eq!(runs.free_mask(count), free);
                for ticket in issued {
                    let stale = Ticket { epoch: 0, ..ticket };
                    assert_eq!(runs.accept(ticket.cpu, stale), None);
                    assert_eq!(runs.free_mask(count), free);
                    assert_eq!(runs.accept(ticket.cpu, ticket), Some(ticket.cpu));
                    free |= 1 << ticket.cpu;
                    assert_eq!(runs.free_mask(count), free);
                }
                assert_eq!(free, online);
            }
        }
    }

    #[test]
    fn shared_runs_block_new_admission_until_their_own_receipt() {
        let other = Ticket {
            cpu: 3,
            task: 4,
            slot: 9,
            principal: 17,
            ..T
        };
        for sharing in [
            Sharing {
                owners: 2,
                ..PRIVATE
            },
            Sharing {
                aliases: 1,
                ..PRIVATE
            },
            Sharing {
                aliases: 4,
                snapshots: 3,
                ..PRIVATE
            },
            Sharing {
                owners: 2,
                aliases: 3,
                snapshots: 3,
            },
        ] {
            let mut runs = Outstanding::new();
            let prior = runs.issue(T, 4, 42, PRIVATE, 5).unwrap();
            let held = runs.issue(U, 4, 43, sharing, 6).unwrap();
            assert!(runs.must_wait());
            assert!(runs.idle(other.slot));
            assert!(!runs.may_access(other.slot));
            assert_eq!(runs.accept(T.cpu, prior), Some(5));
            assert_eq!(
                runs.accept(
                    U.cpu,
                    Ticket {
                        epoch: prior.epoch,
                        ..held
                    }
                ),
                None
            );
            assert!(runs.must_wait());
            assert!(!runs.available(other));
            assert_eq!(runs.issue(other, 4, 44, PRIVATE, 7), Err(7));
            assert_eq!(runs.accept(U.cpu, held), Some(6));
            assert!(!runs.must_wait() && runs.may_access(other.slot));
            let next = runs.issue(other, 4, 45, PRIVATE, 8).unwrap();
            assert_eq!(next.epoch, held.epoch + 1);
            assert_eq!(runs.accept(other.cpu, next), Some(8));
        }
    }

    #[test]
    fn only_independent_spaces_with_no_mutable_alias_can_overlap() {
        let mut runs = Outstanding::new();
        for bad in [
            Sharing {
                owners: 0,
                ..PRIVATE
            },
            Sharing {
                snapshots: 1,
                ..PRIVATE
            },
        ] {
            assert_eq!(runs.issue(T, 4, 10, bad, 9), Err(9));
        }
        let text = Sharing {
            aliases: 7,
            snapshots: 7,
            ..PRIVATE
        };
        let first = runs.issue(T, 4, 11, text, 10).unwrap();
        assert_eq!(first.epoch, 1);
        assert!(!runs.must_wait());
        assert!(!runs.may_access(T.slot));
        assert!(runs.may_access(U.slot));
        let second = runs.issue(U, 4, 12, PRIVATE, 11).unwrap();
        assert_eq!(runs.accept(U.cpu, second), Some(11));
        assert_eq!(runs.accept(T.cpu, first), Some(10));
    }

    #[test]
    fn no_wrap_or_offline_issue() {
        let mut runs = Outstanding::new();
        assert!(runs.issue(U, 2, 103, PRIVATE, 23).is_err());
        runs.epoch = u64::MAX - 1;
        assert_eq!(runs.issue_epoch(T, 3, PRIVATE), Some(u64::MAX));
        let one = runs.issue(T, 3, 104, PRIVATE, 17).unwrap();
        let before = (runs.epoch, runs.active);
        assert_eq!(runs.issue_epoch(U, 3, PRIVATE), None);
        assert!(runs.issue(U, 3, 105, PRIVATE, 47).is_err());
        assert_eq!((runs.epoch, runs.active), before);
        assert_eq!(runs.accept(1, one), Some(17));
        assert_eq!(runs.issue(T, 3, 106, PRIVATE, 53), Err(53));
    }
}
