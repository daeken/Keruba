//! Linux reserves the high two bits of a robust futex for its state.
//! Process creation and thread creation draw from the same cursor. The
//! caller commits the successor only after every admission check succeeds.
//! The same executable decisions are expanded by the futex proof.

/// The caller keeps the departing thread's VM resident for both operations.
pub(super) trait TidOps {
    fn store_tid(&mut self, address: usize, value: u32) -> bool;
    fn readable_shared_tid(&self, address: usize) -> bool;
    fn wake_tid(&mut self, address: usize, private: bool, bits: u32, count: usize);
}

macro_rules! owner_source {
    ($items:ident, $step:ident, $facts:ident) => {
        $items! {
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

macro_rules! native_facts {
    ($($body:tt)*) => {};
}

use super::AGAIN;
owner_source!(native_items, native_step, native_facts);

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
}
