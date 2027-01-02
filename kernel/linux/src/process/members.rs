//! A process records which task slots still own it. A departed leader
//! retains a PID and a proc directory, but no longer owns a live thread.
//! The set is local to one generation of the surrounding process slot.
//! Verus expands the same methods and the same table comparison loop.

/// CPU 0 pins the caller and its group for the duration of this walk.
/// Each callback applies one decision to the real task table.
pub(super) trait SiblingOps {
    fn cancel_wait(&mut self, slot: usize);
    fn retire_sibling(&mut self, slot: usize, remaining: Members);
}

macro_rules! members_source {
    ($items:ident, $step:ident, $scan:ident, $facts:ident) => {
        $items! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(crate) struct Members {
                bits: u64,
            }
        }

        $step! {
            [const] pub(crate) fn vacant() -> (out: Self)
            [ensures out.bits == 0,]
            {
                Self { bits: 0 }
            }
        }

        $step! {
            [] pub(crate) fn is_empty(self) -> (out: bool)
            [ensures out == (self.bits == 0),]
            {
                self.bits == 0
            }
        }

        $step! {
            [] pub(crate) fn join(self, slot: usize) -> (out: Option<Self>)
            [
                ensures
                    out.is_some() == (slot < 64 && !self.owns(slot)),
                    out.is_some() ==> out.unwrap().bits == (self.bits | (1u64 << slot)),
            ]
            {
                if slot >= 64 {
                    return None;
                }
                let bit = 1u64 << slot;
                if self.bits & bit != 0 {
                    return None;
                }
                Some(Self { bits: self.bits | bit })
            }
        }

        $step! {
            [] pub(crate) fn retire(self, slot: usize) -> (out: Option<Self>)
            [
                ensures
                    out.is_some() == (slot < 64 && self.owns(slot)),
                    out.is_some() ==> out.unwrap().bits == (self.bits & !(1u64 << slot)),
            ]
            {
                if slot >= 64 {
                    return None;
                }
                let bit = 1u64 << slot;
                if self.bits & bit == 0 {
                    return None;
                }
                Some(Self { bits: self.bits & !bit })
            }
        }

        $step! {
            [] pub(crate) fn sole(self, slot: usize) -> (out: bool)
            [ensures out == (slot < 64 && self.bits == (1u64 << slot)),]
            {
                slot < 64 && self.bits == 1u64 << slot
            }
        }

        // Once exec has retired the siblings, the surviving thread takes
        // the original leader's numeric identity and reserved task slot.
        $step! {
            [] pub(crate) fn become_leader(self, survivor: usize, leader: usize) -> (out: Option<Self>)
            [
                ensures
                    out.is_some() == (survivor < 64 && leader < 64 && self.bits == (1u64 << survivor)),
                    out.is_some() ==> out.unwrap().bits == (1u64 << leader),
            ]
            {
                if !self.sole(survivor) {
                    return None;
                }
                $facts! {
                    assert(0u64 & (1u64 << leader) == 0u64) by (bit_vector);
                    assert(0u64 | (1u64 << leader) == (1u64 << leader)) by (bit_vector);
                }
                Self::vacant().join(leader)
            }
        }

        $scan! {
            pub(crate) fn matches(self, active: &[bool]) -> (out: bool)
            [ensures out == self.accounts_for(active@),]
            {
                if active.len() > 64 {
                    return false;
                }
                let mut i: usize = 0;
            }
            while [i < 64]
            [
                invariant
                    i <= 64,
                    active.len() <= 64,
                    forall |n: usize| n < i ==> #[trigger] self.owns(n)
                        == (n < active.len() && active@[n as int]),
                decreases 64 - i,
            ]
            {
                let owned = self.bits & (1u64 << i) != 0;
                if owned != (i < active.len() && active[i]) {
                    $facts! { assert(self.owns(i) != (i < active.len() && active@[i as int])); }
                    return false;
                }
                i += 1;
            }
            { true }
        }

        // Cancel every group wait, including the caller's, before any
        // robust-list or clear-child-TID wake can select a doomed sibling.
        $scan! {
            fn cancel_group<O: SiblingOps>(ops: &mut O, active: &[bool]) -> (out: ())
            [
                requires fresh(old(ops), active@), active.len() <= 64,
                ensures final(ops).remaining() == active@,
                        final(ops).canceled() == active@,
            ]
            {
                let mut i: usize = 0;
            }
            while [i < active.len()]
            [
                invariant
                    i <= active.len(), active.len() <= 64,
                    ops.remaining() == active@,
                    ops.canceled().len() == active.len(),
                    forall |n: usize| n < active.len() ==> #[trigger] ops.canceled()[n as int]
                        == (n < i && active@[n as int]),
                decreases active.len() - i,
            ]
            {
                if active[i] {
                    ops.cancel_wait(i);
                }
                i += 1;
            }
            {
                $facts! { assert(ops.canceled() =~= active@); }
            }
        }

        // Check the whole projection before the first effect. Keep the
        // original list stable even when releasing a vfork wakes a parent.
        $scan! {
            pub(super) fn retire_others<O: SiblingOps>(
                self, ops: &mut O, active: &[bool], survivor: usize,
            ) -> (out: Option<Self>)
            [
                requires fresh(old(ops), active@),
                ensures
                    out.is_some() == (survivor < active.len()
                        && active@[survivor as int] && self.accounts_for(active@)),
                    out.is_none() ==> *final(ops) == *old(ops),
                    out.is_some() ==> final(ops).canceled() == active@,
                    out.is_some() ==> only(final(ops).remaining(), survivor),
                    out.is_some() ==> final(ops).remaining().len() == active.len(),
                    out.is_some() ==> out.unwrap().accounts_for(final(ops).remaining()),
                    out.is_some() ==> out.unwrap().bits == (1u64 << survivor),
            ]
            {
                if survivor >= active.len() || !active[survivor] || !self.matches(active) {
                    return None;
                }
                Self::cancel_group(ops, active);
                let mut live = self;
                let mut i: usize = 0;
            }
            while [i < active.len()]
            [
                invariant
                    i <= active.len(), active.len() <= 64,
                    survivor < active.len(), active@[survivor as int],
                    self.accounts_for(active@),
                    ops.canceled() == active@,
                    ops.remaining().len() == active.len(), live.accounts_for(ops.remaining()),
                    forall |n: usize| n < active.len() ==> #[trigger] ops.remaining()[n as int]
                        == (active@[n as int] && (n >= i || n == survivor)),
                decreases active.len() - i,
            ]
            {
                if i != survivor && active[i] {
                    let after = live.retire(i).unwrap();
                    $facts! {
                        checked_removal(live, after, ops.remaining(), i);
                        assert(after.owns(survivor));
                        assert(0u64 & (1u64 << survivor) == 0u64) by (bit_vector);
                        assert(after.bits != 0);
                    }
                    live = after;
                    ops.retire_sibling(i, live);
                }
                i += 1;
            }
            {
                $facts! {
                    assert(only(ops.remaining(), survivor));
                    singleton(live, survivor, ops.remaining());
                }
                Some(live)
            }
        }
    };
}

macro_rules! runtime_items {
    ($($items:item)*) => { $($items)* };
}

macro_rules! runtime_step {
    ([$($qual:tt)*] $vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        impl Members {
            $vis $($qual)* fn $name($($args)*) -> $ret $body
        }
    };
}

macro_rules! runtime_scan {
    ($vis:vis fn $name:ident $(<$op:ident : $bound:ident>)? ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($init:tt)* }
        while [$condition:expr] [$($invariant:tt)*] $body:block $finish:block) => {
        impl Members {
            $vis fn $name $(<$op: $bound>)? ($($args)*) -> $ret {
                $($init)*
                while $condition $body
                $finish
            }
        }
    };
}

macro_rules! runtime_facts {
    ($($body:tt)*) => {};
}

members_source!(runtime_items, runtime_step, runtime_scan, runtime_facts);

impl Members {
    pub(crate) fn count(self) -> usize {
        self.bits.count_ones() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::{Members, SiblingOps};

    struct Recorder {
        expected: Members,
        canceled: Members,
        remaining: Members,
    }

    impl SiblingOps for Recorder {
        fn cancel_wait(&mut self, slot: usize) {
            assert_eq!(self.expected, self.remaining);
            self.canceled = self.canceled.join(slot).unwrap();
        }

        fn retire_sibling(&mut self, slot: usize, remaining: Members) {
            assert_eq!(self.expected, self.canceled);
            self.remaining = self.remaining.retire(slot).unwrap();
            assert_eq!(self.remaining, remaining);
        }
    }

    #[test]
    fn both_walks_cover_sparse_and_full_groups_including_slot_63() {
        for bits in [
            1u64,
            1 << 63,
            (1 << 31) | (1 << 32),
            0xaaaa_aaaa_aaaa_aaaa,
            0x81f0_8110_81f0_8110,
            u64::MAX,
        ] {
            let expected = Members { bits };
            let active: [bool; 64] = core::array::from_fn(|i| bits & (1 << i) != 0);
            for (slot, &present) in active.iter().enumerate() {
                let mut log = Recorder {
                    expected,
                    canceled: Members::vacant(),
                    remaining: expected,
                };
                let result = expected.retire_others(&mut log, &active, slot);
                if present {
                    assert_eq!(log.canceled, expected);
                    assert!(log.remaining.sole(slot));
                    assert_eq!(result, Some(log.remaining));
                } else {
                    assert_eq!(result, None);
                    assert!(log.canceled.is_empty());
                    assert_eq!(log.remaining, expected);
                }
            }
        }
    }

    #[test]
    fn a_mismatched_projection_has_no_effect() {
        let expected = Members::vacant().join(0).unwrap();
        for (active, caller) in [
            (&[true, false][..], usize::MAX),
            (&[false, true][..], 1),
            (&[true, true][..], 0),
            (&[true; 65][..], 0),
            (&[][..], 0),
        ] {
            let mut log = Recorder {
                expected,
                canceled: Members::vacant(),
                remaining: expected,
            };
            assert_eq!(expected.retire_others(&mut log, active, caller), None);
            assert!(log.canceled.is_empty());
            assert_eq!(log.remaining, expected);
        }
    }

    #[test]
    fn publication_and_withdrawal_cover_every_pair_of_task_slots() {
        for i in 0..64 {
            let one = Members::vacant().join(i).unwrap();
            assert!(one.sole(i));
            assert!(one.join(i).is_none());
            assert!(one.retire(i).unwrap().is_empty());
            for j in 0..64 {
                let other = Members::vacant().join(j).unwrap();
                assert_eq!(one.become_leader(i, j), Some(other));
                if i == j {
                    continue;
                }
                assert!(one.retire(j).is_none());
                assert!(one.become_leader(j, i).is_none());
                let pair = one.join(j).unwrap();
                assert_eq!(pair.count(), 2);
                assert_eq!(pair.retire(i), Some(other));
                assert_eq!(pair.retire(j), Some(one));
                assert!(!pair.sole(i) && !pair.sole(j));
                assert!(pair.become_leader(i, j).is_none());
                assert!(pair.matches(&core::array::from_fn::<_, 64, _>(|n| n == i || n == j)));
            }
        }
    }

    #[test]
    fn owner_check_accounts_for_inactive_slots_and_machine_width() {
        let low = Members::vacant().join(0).unwrap();
        let both = low.join(63).unwrap();
        assert!(low.matches(&[true]));
        assert!(!both.matches(&[true]));
        assert!(!low.matches(&[false, true]));
        assert!(Members::vacant().matches(&[]));
        assert!(!Members::vacant().matches(&[false; 65]));
        for bad in [64, usize::MAX] {
            assert_eq!(low.join(bad), None);
            assert_eq!(low.retire(bad), None);
            assert!(!low.sole(bad));
            assert_eq!(low.become_leader(0, bad), None);
        }
        // Smaller task tables still require every bit above the slice to be clear.
        for width in [16, 32] {
            let active = [true; 64];
            let full = Members { bits: (1u64 << width) - 1 };
            assert!(full.matches(&active[..width]));
            assert!(!full.join(width).unwrap().matches(&active[..width]));
            assert!(!full.retire(width - 1).unwrap().matches(&active[..width]));
        }
        let mut all = Members::vacant();
        for i in 0..64 {
            all = all.join(i).unwrap();
        }
        assert!(all.matches(&[true; 64]));
        for i in (0..64).rev() {
            assert_eq!(all.count(), i + 1);
            all = all.retire(i).unwrap();
        }
        assert!(all.is_empty());
    }
}
