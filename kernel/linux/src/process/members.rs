//! A process records which task slots still own it. A departed leader
//! retains a PID and a proc directory, but no longer owns a live thread.
//! The set is local to one generation of the surrounding process slot.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Members {
    bits: u32,
}

impl Members {
    pub(crate) const EMPTY: Self = Self { bits: 0 };

    pub(crate) fn count(self) -> usize {
        self.bits.count_ones() as usize
    }

    pub(crate) fn is_empty(self) -> bool {
        self.bits == 0
    }

    pub(crate) fn join(self, slot: usize) -> Option<Self> {
        if slot >= 32 {
            return None;
        }
        let bit = 1u32 << slot;
        if self.bits & bit != 0 {
            return None;
        }
        Some(Self {
            bits: self.bits | bit,
        })
    }

    pub(crate) fn retire(self, slot: usize) -> Option<Self> {
        if slot >= 32 {
            return None;
        }
        let bit = 1u32 << slot;
        if self.bits & bit == 0 {
            return None;
        }
        Some(Self {
            bits: self.bits & !bit,
        })
    }

    pub(crate) fn sole(self, slot: usize) -> bool {
        slot < 32 && self.bits == 1u32 << slot
    }

    // Once exec has retired the siblings, the surviving thread takes the
    // original leader's numeric identity and reserved task slot.
    pub(crate) fn become_leader(self, survivor: usize, leader: usize) -> Option<Self> {
        if !self.sole(survivor) {
            return None;
        }
        Self::EMPTY.join(leader)
    }

    pub(crate) fn matches(self, active: &[bool]) -> bool {
        if active.len() > 32 {
            return false;
        }
        let mut i: usize = 0;
        while i < 32 {
            let owned = self.bits & (1u32 << i) != 0;
            if owned != (i < active.len() && active[i]) {
                return false;
            }
            i += 1;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::Members;

    #[test]
    fn publication_and_withdrawal_cover_every_pair_of_task_slots() {
        for i in 0..32 {
            let one = Members::EMPTY.join(i).unwrap();
            assert!(one.sole(i));
            assert!(one.join(i).is_none());
            assert!(one.retire(i).unwrap().is_empty());
            for j in 0..32 {
                let other = Members::EMPTY.join(j).unwrap();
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
                assert!(pair.matches(&core::array::from_fn::<_, 32, _>(|n| n == i || n == j)));
            }
        }
    }

    #[test]
    fn owner_check_accounts_for_inactive_slots_and_machine_width() {
        let low = Members::EMPTY.join(0).unwrap();
        let both = low.join(31).unwrap();
        assert!(low.matches(&[true]));
        assert!(!both.matches(&[true]));
        assert!(!low.matches(&[false, true]));
        assert!(Members::EMPTY.matches(&[]));
        assert!(!Members::EMPTY.matches(&[false; 33]));
        for bad in [32, usize::MAX] {
            assert_eq!(low.join(bad), None);
            assert_eq!(low.retire(bad), None);
            assert!(!low.sole(bad));
            assert_eq!(low.become_leader(0, bad), None);
        }
        let mut all = Members::EMPTY;
        for i in 0..32 {
            all = all.join(i).unwrap();
        }
        assert!(all.matches(&[true; 32]));
        for i in (0..32).rev() {
            assert_eq!(all.count(), i + 1);
            all = all.retire(i).unwrap();
        }
        assert!(all.is_empty());
    }
}
