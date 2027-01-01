//! Retire a registered 64-bit robust list on the old thread and VM.
//! The same header reads, bounded loop and pending release run in Verus.

macro_rules! list_source {
    ($items:ident, $step:ident, $scan:ident, $facts:ident) => {
        $items! {
            const LIST_LIMIT: usize = 2048;

            #[derive(Clone, Copy)]
            struct List {
                slot: usize,
                tid: u32,
                head: usize,
                offset: isize,
                pending: usize,
            }
        }

        $step! {
            pub(super) fn retire_list<O: LockOps>(ops: &mut O, slot: usize, tid: u32, head: usize)
                -> (out: Result<(), i32>)
            [
                requires 1 <= tid < 0x4000_0000,
                ensures
                    (out, final(ops).lock_events()) ==
                        list_effect(old(ops).responses(), old(ops).lock_events(), slot, tid, head),
            ]
            {
                if head == 0 {
                    return Ok(());
                }
                let first = ops.read_link(slot, head)?;
                let raw = ops.read_link(slot, head.checked_add(8).ok_or(14)?)?;
                $facts! { signed_offset(raw); }
                let offset = raw as isize;
                let pending = ops.read_link(slot, head.checked_add(16).ok_or(14)?)?;
                walk(ops, List { slot, tid, head, offset, pending }, first)
            }
        }

        $scan! {
            fn walk<O: LockOps>(ops: &mut O, list: List, first: usize) -> (out: Result<(), i32>)
            [
                requires 1 <= list.tid < 0x4000_0000,
                ensures
                    (out, final(ops).lock_events()) ==
                        remaining(old(ops).responses(), old(ops).lock_events(), list, first, 2048),
            ]
            {
                let mut link = first;
                let mut left = LIST_LIMIT;
            }
            while [left != 0 && link & !PI != list.head]
            [
                invariant
                    1 <= list.tid < 0x4000_0000,
                    left <= 2048,
                    ops.responses() == old(ops).responses(),
                    remaining(ops.responses(), ops.lock_events(), list, link, left as int)
                        == remaining(old(ops).responses(), old(ops).lock_events(), list, first, 2048),
                decreases left,
            ] {
                $facts! {
                    link_parts(link);
                    link_parts(list.pending);
                    reveal_with_fuel(remaining, 1);
                }
                // Fetch even a pending link's successor before any store.
                // A failed fetch still leaves this lock to be released.
                let node = link & !PI;
                let next = ops.read_link(list.slot, node);
                if node != list.pending & !PI {
                    release_owner(ops, list.slot, list.tid, link, list.offset, false)?;
                }
                link = next?;
                left -= 1;
            }
            {
                $facts! {
                    link_parts(link);
                    link_parts(list.pending);
                    reveal_with_fuel(remaining, 1);
                }
                // A pending operation can already be on the list. Process
                // it once, last, even when we reached the traversal limit.
                if list.pending & !PI != 0 {
                    release_owner(ops, list.slot, list.tid, list.pending, list.offset, true)?;
                }
                Ok(())
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::super::{LockOps, OWNER_DIED, WAITERS, retire_list};
    use std::collections::VecDeque;

    const SLOT: usize = 6;
    const TID: u32 = 13;
    const HEAD: usize = 0x80;
    const A: usize = 0x100;
    const B: usize = 0x200;
    const C: usize = 0x300;
    const DELTA: usize = (-8isize) as usize;

    #[derive(Debug, PartialEq)]
    enum Action {
        Link(usize),
        Lock(usize),
        Store(usize, u32),
        Wake(usize),
    }

    use Action::*;
    type Response = Result<usize, i32>;
    struct Script(VecDeque<(Action, Response)>);

    impl Script {
        fn step(&mut self, slot: usize, action: Action) -> Response {
            assert_eq!(slot, SLOT);
            let (expected, result) = self.0.pop_front().expect("unexpected access");
            assert_eq!(action, expected);
            result
        }

        fn run(&mut self, head: usize, expected: Result<(), i32>) {
            assert_eq!(retire_list(self, SLOT, TID, head), expected);
            assert!(self.0.is_empty(), "missing access");
        }

        fn start(first: usize, pending: usize) -> Self {
            Self(VecDeque::from([
                (Link(HEAD), Ok(first)),
                (Link(HEAD + 8), Ok(DELTA)),
                (Link(HEAD + 16), Ok(pending)),
            ]))
        }
    }

    impl LockOps for Script {
        fn read_link(&mut self, slot: usize, address: usize) -> Response {
            self.step(slot, Link(address))
        }

        fn read_lock(&mut self, slot: usize, address: usize) -> Result<u32, i32> {
            self.step(slot, Lock(address))
                .map(|value| u32::try_from(value).unwrap())
        }

        fn write_lock(&mut self, slot: usize, address: usize, value: u32) -> Result<(), i32> {
            self.step(slot, Store(address, value)).map(|_| ())
        }

        fn wake_lock(
            &mut self,
            slot: usize,
            address: usize,
            private: bool,
            bits: u32,
            count: usize,
        ) {
            assert_eq!((private, bits, count), (false, u32::MAX, 1));
            self.step(slot, Wake(address)).unwrap();
        }
    }

    #[test]
    fn disabled_and_incomplete_headers_stop_before_the_first_lock() {
        Script(VecDeque::new()).run(0, Ok(()));
        for index in 0..3 {
            let mut script = Script::start(A, B);
            script.0.truncate(index + 1);
            script.0[index].1 = Err(14);
            script.run(HEAD, Err(14));
        }
        for head in [usize::MAX - 7, usize::MAX - 15] {
            let mut script = Script(VecDeque::from([(Link(head), Ok(A))]));
            if let Some(second) = head.checked_add(8) {
                script.0.push_back((Link(second), Ok(DELTA)));
            }
            script.run(head, Err(14));
        }
    }

    #[test]
    fn pending_node_is_skipped_by_address_and_uses_its_own_tag_last() {
        let mut script = Script::start(A | 1, A);
        script.0.extend([
            (Link(A), Ok(B)),
            (Link(B), Ok(HEAD | 1)),
            (Lock(B - 8), Ok(TID as usize)),
            (Store(B - 8, OWNER_DIED), Ok(0)),
            (Lock(A - 8), Ok(WAITERS as usize)),
            (Wake(A - 8), Ok(0)),
        ]);
        script.run(HEAD, Ok(()));
        Script::start(HEAD, 1).run(HEAD, Ok(()));
    }

    #[test]
    fn broken_successor_still_releases_current_and_skips_pending() {
        let mut script = Script::start(A, B);
        script.0.extend([
            (Link(A), Err(14)),
            (Lock(A - 8), Ok((TID | WAITERS) as usize)),
            (Store(A - 8, OWNER_DIED | WAITERS), Ok(0)),
            (Wake(A - 8), Ok(0)),
        ]);
        script.run(HEAD, Err(14));
        let mut script = Script::start(A, A);
        script.0.push_back((Link(A), Err(14)));
        script.run(HEAD, Err(14));
    }

    #[test]
    fn failed_store_stops_before_wake_successor_and_pending() {
        for next in [Ok(C), Err(14)] {
            let mut script = Script::start(A, B);
            script.0.extend([
                (Link(A), next),
                (Lock(A - 8), Ok((TID | WAITERS) as usize)),
                (Store(A - 8, OWNER_DIED | WAITERS), Err(13)),
            ]);
            script.run(HEAD, Err(13));
        }
    }

    #[test]
    fn every_link_counts_toward_the_limit_even_if_it_is_pending() {
        let mut script = Script::start(A, A | 1);
        for _ in 0..2048 {
            script.0.push_back((Link(A), Ok(A)));
        }
        script.0.extend([
            (Lock(A - 8), Ok((TID | WAITERS) as usize)),
            (Store(A - 8, OWNER_DIED | WAITERS), Ok(0)),
        ]);
        script.run(HEAD, Ok(()));
    }
}
