//! Execution reservations owned by the sole dispatcher. The linked methods
//! and their Verus expansion share these bodies, including the array updates.
macro_rules! handoff_source {
    ($data:ident, $methods:ident, $scan:ident) => {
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

            #[derive(Debug, PartialEq, Eq)]
            pub(super) struct Outstanding {
                epoch: u64,
                active: [Option<Ticket>; CPUS],
            }
        }

        $scan! {
            pub fn idle(&self, slot: usize) -> (out: bool)
            [ensures out == unreserved(self, slot),]
            { let mut i = 0usize; }
            while [i < CPUS]
            [invariant i <= CPUS, clear_prefix(self, slot, i as int), decreases CPUS - i,]
            {
                if let Some(t) = self.active[i] {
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
            [ensures out == compatible(self, ticket, CPUS as int),]
            { let mut i = 0usize; }
            while [i < CPUS]
            [invariant i <= CPUS, compatible(self, ticket, i as int), decreases CPUS - i,]
            {
                if let Some(t) = self.active[i] {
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
            impl Outstanding {
                pub fn new() -> (out: Self)
                [
                    ensures valid(&out), out.epoch == 0,
                        forall |i:int| 0 <= i < CPUS ==> #[trigger] out.active@[i] == None::<Ticket>,
                ]
                {
                    Self { epoch: 0, active: [None; CPUS] }
                }

                pub fn task(&self, cpu: usize) -> (out: Option<usize>)
                [
                    ensures out == if cpu < CPUS {
                        match self.active@[cpu as int] {
                            Some(t) => Some(t.task),
                            None => None,
                        }
                    } else { None },
                ]
                {
                    if cpu >= CPUS {
                        return None;
                    }
                    match self.active[cpu] {
                        Some(t) => Some(t.task),
                        None => None,
                    }
                }

                pub fn issue(&mut self, ticket: Ticket, count: usize) -> (out: Option<Ticket>)
                [
                    requires valid(old(self)),
                    ensures
                        valid(final(self)),
                        step(old(self), final(self), None),
                        out.is_some() == admissible(old(self), ticket, count),
                        match out {
                            None => *final(self) == *old(self),
                            Some(signed) => {
                                &&& signed == stamped(ticket, final(self).epoch)
                                &&& final(self).epoch as int == old(self).epoch as int + 1
                                &&& final(self).active@ == old(self).active@.update(ticket.cpu as int, Some(signed))
                                &&& final(self).active@[ticket.cpu as int] == Some(signed)
                                &&& !unreserved(final(self), ticket.slot)
                            },
                        },
                ]
                {
                    if count > CPUS || ticket.cpu == 0 || ticket.cpu >= count
                        || ticket.generation == 0 || ticket.principal == 0
                        || !self.available(ticket)
                    {
                        return None;
                    }
                    let epoch = self.epoch.checked_add(1)?;
                    let signed = Ticket { epoch, ..ticket };
                    self.epoch = epoch;
                    self.active[ticket.cpu] = Some(signed);
                    Some(signed)
                }

                pub fn accept(&mut self, source: usize, receipt: Ticket) -> (out: bool)
                [
                    requires valid(old(self)),
                    ensures
                        valid(final(self)),
                        step(old(self), final(self), if out { Some(receipt) } else { None }),
                        out == exact(old(self), source, receipt),
                        final(self).epoch == old(self).epoch,
                        !out ==> *final(self) == *old(self),
                        out ==> final(self).active@ == old(self).active@.update(source as int, None::<Ticket>),
                        out ==> unreserved(final(self), receipt.slot),
                ]
                {
                    if source == 0 || source >= CPUS {
                        return false;
                    }
                    let Some(t) = self.active[source] else { return false; };
                    if t.cpu != receipt.cpu || t.task != receipt.task
                        || t.principal != receipt.principal || t.slot != receipt.slot
                        || t.generation != receipt.generation || t.epoch != receipt.epoch
                    {
                        return false;
                    }
                    self.active[source] = None;
                    true
                }
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! methods {
    (impl $ty:ident {
        $($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block)*
    }) => {
        impl $ty {
            $($vis fn $name($($args)*) -> $ret $body)*
        }
    };
}

macro_rules! scan {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] { $($start:tt)* }
        while [$($condition:tt)*] [$($invariants:tt)*] $body:block { $($end:tt)* }) => {
        impl Outstanding {
            $vis fn $name($($args)*) -> $ret {
                $($start)*
                while $($condition)* $body
                $($end)*
            }
        }
    };
}

handoff_source!(data, methods, scan);

#[cfg(test)]
mod tests {
    use super::*;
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
        let one = runs.issue(T, 4).unwrap();
        for bad in [
            Ticket { cpu: 1, ..U },
            Ticket { task: 2, ..U },
            Ticket { principal: 3, ..U },
            Ticket { slot: 4, ..U },
            Ticket { cpu: 0, ..U },
            Ticket { cpu: 4, ..U },
        ] {
            let before = (runs.epoch, runs.active);
            assert_eq!(runs.issue(bad, 4), None);
            assert_eq!((runs.epoch, runs.active), before);
        }
        let two = runs.issue(U, 4).unwrap();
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
            assert!(!runs.accept(1, bad));
            assert!(!runs.accept(2, one));
            assert_eq!((runs.epoch, runs.active), before);
        }
        assert!(runs.accept(1, one));
        assert!(runs.idle(4) && !runs.idle(5));
        let later = runs.issue(T, 4).unwrap();
        assert!(!runs.accept(1, one));
        assert!(!runs.idle(4));
        assert!(runs.accept(1, later));
        assert!(!runs.accept(1, later));
        assert!(runs.accept(2, two));
        assert!(runs.idle(4) && runs.idle(5));
    }

    #[test]
    fn no_wrap_or_offline_issue() {
        let mut runs = Outstanding::new();
        assert!(runs.issue(U, 2).is_none());
        runs.epoch = u64::MAX - 1;
        let one = runs.issue(T, 3).unwrap();
        let before = (runs.epoch, runs.active);
        assert!(runs.issue(U, 3).is_none());
        assert_eq!((runs.epoch, runs.active), before);
        assert!(runs.accept(1, one));
        assert!(runs.issue(T, 3).is_none());
    }
}
