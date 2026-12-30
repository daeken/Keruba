//! Decisions for the single dispatcher. Hardware events may only release
//! the matching outstanding execution, even when a CPU or slot is reused.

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Outstanding {
    pub epoch: u64,
    pub active: [Option<Ticket>; CPUS],
}

impl Outstanding {
    pub const EMPTY: Self = Self {
        epoch: 0,
        active: [None; CPUS],
    };

    pub fn idle(&self, slot: usize) -> bool {
        self.active.iter().flatten().all(|t| t.slot != slot)
    }

    pub fn issue(&mut self, mut ticket: Ticket, count: usize) -> Option<Ticket> {
        if count > CPUS
            || ticket.cpu == 0
            || ticket.cpu >= count
            || ticket.generation == 0
            || ticket.principal == 0
            || self.active.iter().flatten().any(|t| {
                ticket.cpu == t.cpu
                    || ticket.task == t.task
                    || ticket.slot == t.slot
                    || ticket.principal == t.principal
            })
        {
            return None;
        }
        self.epoch = self.epoch.checked_add(1)?;
        ticket.epoch = self.epoch;
        self.active[ticket.cpu] = Some(ticket);
        Some(ticket)
    }

    pub fn accept(&mut self, source: usize, receipt: Ticket) -> bool {
        if source == 0 || source >= CPUS || self.active[source] != Some(receipt) {
            return false;
        }
        self.active[source] = None;
        true
    }
}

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
        let mut runs = Outstanding::EMPTY;
        let one = runs.issue(T, 4).unwrap();
        for bad in [
            Ticket { cpu: 1, ..U },
            Ticket { task: 2, ..U },
            Ticket { principal: 3, ..U },
            Ticket { slot: 4, ..U },
            Ticket { cpu: 0, ..U },
            Ticket { cpu: 4, ..U },
        ] {
            let before = runs;
            assert_eq!(runs.issue(bad, 4), None);
            assert_eq!(runs, before);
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
            let before = runs;
            assert!(!runs.accept(1, bad));
            assert!(!runs.accept(2, one));
            assert_eq!(runs, before);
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
        let mut runs = Outstanding::EMPTY;
        assert!(runs.issue(U, 2).is_none());
        runs.epoch = u64::MAX - 1;
        let one = runs.issue(T, 3).unwrap();
        let before = runs;
        assert!(runs.issue(U, 3).is_none());
        assert_eq!(runs, before);
        assert!(runs.accept(1, one));
        assert!(runs.issue(T, 3).is_none());
    }
}
