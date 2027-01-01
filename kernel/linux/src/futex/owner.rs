//! Linux reserves the high two bits of a robust futex for its state.
//! Process creation and thread creation draw from the same cursor. The
//! caller commits the successor only after every admission check succeeds.
//! The same executable decisions are expanded by the futex proof.

#[macro_use]
#[path = "list.rs"]
mod list;

/// The caller keeps the departing thread's VM resident for both operations.
pub(super) trait TidOps {
    fn store_tid(&mut self, address: usize, value: u32) -> bool;
    fn readable_shared_tid(&self, address: usize) -> bool;
    fn wake_tid(&mut self, address: usize, private: bool, bits: u32, count: usize);
}

/// Resolve each word in the retiring slot's VM. During group exit that
/// slot can belong to a sibling of the thread running the syscall.
pub(super) trait LockOps {
    fn read_link(&mut self, slot: usize, address: usize) -> Result<usize, i32>;
    fn read_lock(&mut self, slot: usize, address: usize) -> Result<u32, i32>;
    fn write_lock(&mut self, slot: usize, address: usize, value: u32) -> Result<(), i32>;
    fn wake_lock(&mut self, slot: usize, address: usize, private: bool, bits: u32, count: usize);
}

macro_rules! owner_source {
    ($items:ident, $step:ident, $facts:ident) => {
        $items! {
            const PI: usize = 1;
            const TID_MASK: u32 = 0x3fff_ffff;
            const OWNER_DIED: u32 = 0x4000_0000;
            const WAITERS: u32 = 0x8000_0000;
        }

        $step! {
            pub(crate) fn reserve_tid(cursor: i32) -> (out: Result<(i32, i32), i32>)
            [
                ensures
                    out.is_ok() == (1 <= cursor && cursor < 0x4000_0000),
                    out.is_ok() ==> out.unwrap().0 == cursor
                        && out.unwrap().1 as int == cursor as int + 1,
                    out.is_err() ==> out == Err(11),
            ]
            {
                if cursor <= 0 || cursor as u32 > TID_MASK {
                    return Err(AGAIN);
                }
                Ok((cursor, cursor + 1))
            }
        }

        // mm_release looks at users of this address space, not the number
        // of aliases of a backing page or members of the thread group.
        $step! {
            pub(super) fn clear_tid<O: TidOps>(ops: &mut O, address: usize, owners: usize)
                -> (out: ())
            [
                ensures
                    final(ops).events() == exit_events(old(ops), address, owners),
            ]
            {
                if address == 0 || owners <= 1 {
                    return;
                }
                // Linux attempts FUTEX_WAKE even if the store fails. A shared
                // mapping may have a readable futex key but no write access.
                let stored = ops.store_tid(address, 0);
                $facts! { aligned_word(address); }
                if address & 3 == 0 && (stored || ops.readable_shared_tid(address)) {
                    ops.wake_tid(address, false, u32::MAX, 1);
                }
            }
        }

        // Return the optional replacement and whether to wake one waiter
        // after a successful write. A pending unlock may have dropped the
        // owner before the retiring thread got around to issuing its wake.
        $step! {
            pub(super) fn retire_word(word: u32, tid: u32, pending: bool, pi: bool)
                -> (out: (Option<u32>, bool))
            [
                requires 1 <= tid < 0x4000_0000,
                ensures
                    out.0.is_some() == (word % 0x4000_0000u32 == tid),
                    out.0.is_some() ==> out.0.unwrap() ==
                        if word >= 0x8000_0000 { 0xc000_0000u32 } else { 0x4000_0000u32 },
                    out.1 == (!pi && if word % 0x4000_0000u32 == tid {
                        word >= 0x8000_0000
                    } else {
                        pending && (word % 0x4000_0000u32 == 0 || word < 0x8000_0000)
                    }),
            ]
            {
                $facts! { word_parts(word); }
                let owner = word & TID_MASK;
                let waiting = word & WAITERS != 0;
                if owner == tid {
                    let abandoned = (word & WAITERS) | OWNER_DIED;
                    (Some(abandoned), waiting && !pi)
                } else {
                    (None, !pi && pending && (owner == 0 || !waiting))
                }
            }
        }

        // The link carries a PI tag. The native offset can place the word
        // on either side of the list node. No VM access on overflow.
        $step! {
            pub(super) fn release_owner<O: LockOps>(
                ops: &mut O, slot: usize, tid: u32, link: usize, offset: isize, pending: bool,
            ) -> (out: Result<(), i32>)
            [
                requires 1 <= tid < 0x4000_0000,
                ensures
                    final(ops).responses() == old(ops).responses(),
                    (out, final(ops).lock_events()) == release_effect(
                        old(ops).responses(), old(ops).lock_events(), slot, tid, link, offset, pending),
            ]
            {
                $facts! { link_parts(link); }
                let address = match (link & !PI).checked_add_signed(offset) {
                    Some(address) => address,
                    None => return Err(14),
                };
                $facts! { aligned_word(address); }
                if address & 3 != 0 {
                    return Err(22);
                }
                let word = ops.read_lock(slot, address)?;
                let (write, wake) = retire_word(word, tid, pending, link & PI != 0);
                // Robust glibc locks use the non-private key even within
                // one process. A failed store must never publish a wake.
                if let Some(abandoned) = write {
                    ops.write_lock(slot, address, abandoned)?;
                }
                if wake {
                    ops.wake_lock(slot, address, false, u32::MAX, 1);
                }
                Ok(())
            }
        }
    };
}

macro_rules! native_items {
    ($($items:item)*) => { $($items)* };
}

macro_rules! native_step {
    ($vis:vis fn $name:ident $(<$t:ident : $bound:ident>)? ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name $(<$t: $bound>)? ($($args)*) -> $ret $body
    };
}

macro_rules! native_scan {
    (fn $name:ident<$t:ident : $bound:ident>($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* }
        while [$condition:expr] [$($invariants:tt)*] $body:block $finish:block) => {
        fn $name<$t: $bound>($($args)*) -> $ret {
            $($start)*
            while $condition $body
            $finish
        }
    };
}

macro_rules! native_facts {
    ($($body:tt)*) => {};
}

use super::AGAIN;
owner_source!(native_items, native_step, native_facts);
list_source!(native_items, native_step, native_scan, native_facts);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_tid_is_usable_but_the_next_cursor_is_exhausted() {
        assert_eq!(reserve_tid(1), Ok((1, 2)));
        assert_eq!(reserve_tid(0x3fff_ffff), Ok((0x3fff_ffff, 0x4000_0000)));
        for cursor in [i32::MIN, -1, 0, 0x4000_0000, i32::MAX] {
            assert_eq!(reserve_tid(cursor), Err(11));
        }
    }

    #[test]
    fn abandonment_preserves_waiters_and_never_steals_a_different_owner() {
        for tid in [1, 31, 0x3fff_ffff] {
            for flags in [0, 0x4000_0000, 0x8000_0000, 0xc000_0000] {
                for pi in [false, true] {
                    for pending in [false, true] {
                        let waiting = flags >= 0x8000_0000;
                        let value = if waiting { 0xc000_0000 } else { 0x4000_0000 };
                        assert_eq!(
                            retire_word(flags | tid, tid, pending, pi),
                            (Some(value), waiting && !pi)
                        );
                        assert_eq!(retire_word(flags, tid, pending, pi), (None, pending && !pi));
                        assert_eq!(
                            retire_word(flags | 2, tid, pending, pi),
                            (None, pending && !waiting && !pi)
                        );
                    }
                }
            }
        }
    }

    #[derive(Debug, PartialEq)]
    enum Event {
        Load(usize, usize),
        Store(usize, usize, u32),
        Wake(usize, usize, bool, u32, usize),
    }

    struct Locks {
        read: Result<u32, i32>,
        write: Result<(), i32>,
        log: Vec<Event>,
    }

    impl LockOps for Locks {
        fn read_link(&mut self, _slot: usize, _address: usize) -> Result<usize, i32> {
            panic!("a single lock operation should not read a list link")
        }

        fn read_lock(&mut self, slot: usize, address: usize) -> Result<u32, i32> {
            self.log.push(Event::Load(slot, address));
            self.read
        }

        fn write_lock(&mut self, slot: usize, address: usize, value: u32) -> Result<(), i32> {
            self.log.push(Event::Store(slot, address, value));
            self.write
        }

        fn wake_lock(
            &mut self,
            slot: usize,
            address: usize,
            private: bool,
            bits: u32,
            count: usize,
        ) {
            self.log
                .push(Event::Wake(slot, address, private, bits, count));
        }
    }

    #[test]
    fn abandoned_word_is_stored_in_the_retiring_slot_before_shared_wake() {
        use Event::*;
        for (link, offset) in [(8, 8), (24, -8)] {
            let mut ops = Locks {
                read: Ok(WAITERS | 3),
                write: Ok(()),
                log: vec![],
            };
            assert_eq!(release_owner(&mut ops, 7, 3, link, offset, false), Ok(()));
            assert_eq!(
                ops.log,
                [
                    Load(7, 16),
                    Store(7, 16, OWNER_DIED | WAITERS),
                    Wake(7, 16, false, u32::MAX, 1),
                ]
            );
            ops.log.clear();
            assert_eq!(
                release_owner(&mut ops, 7, 3, link | PI, offset, true),
                Ok(())
            );
            assert_eq!(ops.log, [Load(7, 16), Store(7, 16, OWNER_DIED | WAITERS)]);
        }
    }

    #[test]
    fn failed_access_has_no_following_effect_even_for_pending_unlock() {
        use Event::*;
        let mut ops = Locks {
            read: Err(14),
            write: Err(13),
            log: vec![],
        };
        for (link, offset, errno) in [
            (8, isize::MIN, 14),
            (usize::MAX, isize::MAX, 14),
            (9, -9, 14),
            (8, 2, 22),
        ] {
            assert_eq!(
                release_owner(&mut ops, 4, 2, link, offset, true),
                Err(errno)
            );
            assert!(ops.log.is_empty());
        }
        assert_eq!(release_owner(&mut ops, 4, 2, 8, -4, true), Err(14));
        assert_eq!(ops.log, [Load(4, 4)]);
        ops.log.clear();
        ops.read = Ok(2 | WAITERS);
        assert_eq!(release_owner(&mut ops, 4, 2, 8, -4, true), Err(13));
        assert_eq!(ops.log, [Load(4, 4), Store(4, 4, OWNER_DIED | WAITERS)]);
    }

    #[test]
    fn no_store_for_foreign_owner_or_completed_pending_unlock() {
        use Event::*;
        let mut ops = Locks {
            read: Ok(WAITERS | 2),
            write: Err(14),
            log: vec![],
        };
        assert_eq!(release_owner(&mut ops, 3, 1, 8, 0, true), Ok(()));
        assert_eq!(ops.log, [Load(3, 8)]);
        ops.log.clear();
        ops.read = Ok(WAITERS);
        assert_eq!(release_owner(&mut ops, 3, 1, 8, 0, true), Ok(()));
        assert_eq!(ops.log, [Load(3, 8), Wake(3, 8, false, u32::MAX, 1)]);
    }
}
