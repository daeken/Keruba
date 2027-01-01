//! A process records which task slots still own it. A departed leader
//! retains a PID and a proc directory, but no longer owns a live thread.
//! The set is local to one generation of the surrounding process slot.
//! Verus expands the same methods and the same table comparison loop.

macro_rules! members_source {
    ($items:ident, $step:ident, $scan:ident, $facts:ident) => {
        $items! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(crate) struct Members {
                bits: u32,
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
                    out.is_some() == (slot < 32 && !self.owns(slot)),
                    out.is_some() ==> out.unwrap().bits == (self.bits | (1u32 << slot)),
            ]
            {
                if slot >= 32 {
                    return None;
                }
                let bit = 1u32 << slot;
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
                    out.is_some() == (slot < 32 && self.owns(slot)),
                    out.is_some() ==> out.unwrap().bits == (self.bits & !(1u32 << slot)),
            ]
            {
                if slot >= 32 {
                    return None;
                }
                let bit = 1u32 << slot;
                if self.bits & bit == 0 {
                    return None;
                }
                Some(Self { bits: self.bits & !bit })
            }
        }

        $step! {
            [] pub(crate) fn sole(self, slot: usize) -> (out: bool)
            [ensures out == (slot < 32 && self.bits == (1u32 << slot)),]
            {
                slot < 32 && self.bits == 1u32 << slot
            }
        }

        // Once exec has retired the siblings, the surviving thread takes
        // the original leader's numeric identity and reserved task slot.
        $step! {
            [] pub(crate) fn become_leader(self, survivor: usize, leader: usize) -> (out: Option<Self>)
            [
                ensures
                    out.is_some() == (survivor < 32 && leader < 32 && self.bits == (1u32 << survivor)),
                    out.is_some() ==> out.unwrap().bits == (1u32 << leader),
            ]
            {
                if !self.sole(survivor) {
                    return None;
                }
                $facts! {
                    assert(0u32 & (1u32 << leader) == 0u32) by (bit_vector);
                    assert(0u32 | (1u32 << leader) == (1u32 << leader)) by (bit_vector);
                }
                Self::vacant().join(leader)
            }
        }

        $scan! {
            pub(crate) fn matches(self, active: &[bool]) -> (out: bool)
            [ensures out == self.accounts_for(active@),]
            {
                if active.len() > 32 {
                    return false;
                }
                let mut i: usize = 0;
            }
            while [i < 32]
            [
                invariant
                    i <= 32,
                    active.len() <= 32,
                    forall |n: usize| n < i ==> #[trigger] self.owns(n)
                        == (n < active.len() && active@[n as int]),
                decreases 32 - i,
            ]
            {
                let owned = self.bits & (1u32 << i) != 0;
                if owned != (i < active.len() && active[i]) {
                    $facts! { assert(self.owns(i) != (i < active.len() && active@[i as int])); }
                    return false;
                }
                i += 1;
            }
            { true }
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
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
        [$($contract:tt)*] { $($init:tt)* }
        while [$condition:expr] [$($invariant:tt)*] $body:block $finish:block) => {
        impl Members {
            $vis fn $name($($args)*) -> $ret {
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
    use super::Members;

    #[test]
    fn publication_and_withdrawal_cover_every_pair_of_task_slots() {
        for i in 0..32 {
            let one = Members::vacant().join(i).unwrap();
            assert!(one.sole(i));
            assert!(one.join(i).is_none());
            assert!(one.retire(i).unwrap().is_empty());
            for j in 0..32 {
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
                assert!(pair.matches(&core::array::from_fn::<_, 32, _>(|n| n == i || n == j)));
            }
        }
    }

    #[test]
    fn owner_check_accounts_for_inactive_slots_and_machine_width() {
        let low = Members::vacant().join(0).unwrap();
        let both = low.join(31).unwrap();
        assert!(low.matches(&[true]));
        assert!(!both.matches(&[true]));
        assert!(!low.matches(&[false, true]));
        assert!(Members::vacant().matches(&[]));
        assert!(!Members::vacant().matches(&[false; 33]));
        for bad in [32, usize::MAX] {
            assert_eq!(low.join(bad), None);
            assert_eq!(low.retire(bad), None);
            assert!(!low.sole(bad));
            assert_eq!(low.become_leader(0, bad), None);
        }
        let mut all = Members::vacant();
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
