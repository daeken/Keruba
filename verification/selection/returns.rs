// Project elapsed time and other hardware data to an opaque payload.
// A first trap handler is free to replace the entire task array.
returned_pair_source!(checked_step);

verus! {

#[derive(Copy, Clone)]
struct Slice {
    irq: bool,
    payload: u64,
}

type Turn = (Choice, Slice);
type Record = (usize, Slice);

struct Kernel {
    tasks: [Task; TASKS],
}

struct PairedService {
    kernel: Kernel,
    syscalls: [bool; TASKS],
    after_first: Option<[Task; TASKS]>,
    account_a: Option<Record>,
    account_b: Option<Record>,
    handled: Option<Record>,
    reactivated: Option<Record>,
}

spec fn record(turn: Turn) -> Record {
    (turn.0.owner.task, turn.1)
}

spec fn ready_pair(s: &PairedService, first: usize, local: Turn, worker: Turn) -> bool {
    &&& present(&s.kernel.tasks, local.0)
    &&& present(&s.kernel.tasks, worker.0)
    &&& local.0.owner.task != worker.0.owner.task
    &&& first == local.0.owner.task || first == worker.0.owner.task
    &&& s.account_a.is_none() && s.account_b.is_none()
    &&& s.handled.is_none() && s.reactivated.is_none()
    &&& s.after_first.is_some()
}

spec fn fault(s: &PairedService, turn: Turn) -> bool {
    !turn.1.irq && !s.syscalls@[turn.0.owner.task as int]
}

spec fn served_pair(s: &PairedService, end: &PairedService,
                    first: usize, local: Turn, worker: Turn) -> bool {
    // If just the other thread faulted it goes first. With two faults
    // the second winner goes first as well. IRQs never count as faults.
    let local_first = if first == local.0.owner.task {
        !fault(s, worker)
    } else {
        fault(s, local)
    };
    let a = if local_first { local } else { worker };
    let b = if local_first { worker } else { local };
    &&& end.account_a == Some(record(local))
    &&& end.account_b == Some(record(worker))
    &&& end.handled == Some(record(a))
    &&& end.kernel.tasks == s.after_first.unwrap()
    &&& end.after_first.is_none()
    &&& end.reactivated == if present(&s.after_first.unwrap(), b.0) {
        Some(record(b))
    } else {
        None
    }
}

impl PairedService {
    fn charge(&mut self, i: usize, slice: Slice)
        requires
            i < TASKS, old(self).account_b.is_none(),
            old(self).handled.is_none(), old(self).reactivated.is_none(),
        ensures
            *final(self) == if old(self).account_a.is_none() {
                PairedService { account_a: Some((i, slice)), ..*old(self) }
            } else {
                PairedService { account_b: Some((i, slice)), ..*old(self) }
            },
    {
        if self.account_a.is_none() {
            self.account_a = Some((i, slice));
        } else {
            self.account_b = Some((i, slice));
        }
    }

    fn syscall(&self, i: usize) -> (out: bool)
        requires i < TASKS, self.handled.is_none(),
        ensures out == self.syscalls@[i as int],
    {
        self.syscalls[i]
    }

    fn finish(&mut self, i: usize, slice: Slice, reactivate: bool)
        requires
            i < TASKS,
            old(self).account_a.is_some(), old(self).account_b.is_some(),
            old(self).handled.is_some() == reactivate,
            old(self).reactivated.is_none(),
            old(self).after_first.is_some() == !reactivate,
        ensures
            *final(self) == if reactivate {
                PairedService { reactivated: Some((i, slice)), ..*old(self) }
            } else {
                PairedService {
                    handled: Some((i, slice)), after_first: None,
                    kernel: Kernel { tasks: old(self).after_first.unwrap() },
                    ..*old(self)
                }
            },
    {
        if reactivate {
            self.reactivated = Some((i, slice));
        } else {
            self.handled = Some((i, slice));
            self.kernel.tasks = self.after_first.take().unwrap();
        }
    }
}

}
