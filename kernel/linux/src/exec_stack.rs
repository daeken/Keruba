//! Shared by the process limit setter, the ELF loader and the linked
//! stack proof. No address space or descriptor is changed here.

macro_rules! exec_stack_source {
    ($data:ident, $step:ident) => {
        $data! {
            pub(super) const STACK_TOP: usize = 0x3ff0_0000;
            pub(super) const STACK_SIZE: usize = 512 * 1024;
            pub(super) const TAIL: usize = 40 * 1024;
            pub(super) const PAGE: usize = 4096;

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) enum LimitError {
                Invalid,
                Denied,
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Plan {
                pub bottom: usize,
                pub copy_at: usize,
                pub skip: usize,
            }
        }

        $step! {
            pub(super) fn update(
                previous_hard: usize, soft: u64, hard: u64, may_raise: bool,
            ) -> (out: Result<(usize, usize), LimitError>)
            [ensures update_matches(previous_hard, soft, hard, may_raise, out),]
            {
                if soft > hard {
                    return Err(LimitError::Invalid);
                }
                if hard > STACK_SIZE as u64 || (hard > previous_hard as u64 && !may_raise) {
                    return Err(LimitError::Denied);
                }
                Ok((soft as usize, hard as usize))
            }
        }

        $step! {
            pub(super) fn plan(sp: usize, soft: usize) -> (out: Option<Plan>)
            [ensures plan_matches(sp, soft, out),]
            {
                // The byte limit applies before rounding. A valid startup
                // vector is nonempty and wholly within the staged tail.
                let staged = STACK_TOP - TAIL;
                if soft > STACK_SIZE || sp < staged || sp >= STACK_TOP || STACK_TOP - sp > soft {
                    return None;
                }
                let low = STACK_TOP - soft;
                let bottom = low - low % PAGE;
                let copy_at = if bottom > staged { bottom } else { staged };
                Some(Plan { bottom, copy_at, skip: copy_at - staged })
            }
        }
    };
}

macro_rules! data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! step {
    ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $vis fn $name($($args)*) -> $ret $body
    };
}

exec_stack_source!(data, step);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_update_checks_order_cap_and_permission_before_narrowing() {
        let edges = [0, 1, 4095, 4096, 4097, 524287, 524288, 524289, u64::MAX];
        for previous in [0, 4096, STACK_SIZE] {
            for soft in edges {
                for hard in edges {
                    for may_raise in [false, true] {
                        let expected = if soft > hard {
                            Err(LimitError::Invalid)
                        } else if hard > 524288 || (!may_raise && hard > previous as u64) {
                            Err(LimitError::Denied)
                        } else {
                            Ok((soft as usize, hard as usize))
                        };
                        assert_eq!(update(previous, soft, hard, may_raise), expected);
                    }
                }
            }
        }
    }

    #[test]
    fn every_soft_limit_and_the_two_sides_of_the_staged_tail() {
        for soft in 1..=STACK_SIZE {
            let used = soft.min(TAIL);
            let sp = STACK_TOP - used;
            let plan = super::plan(sp, soft).unwrap();
            assert_eq!(plan.bottom, STACK_TOP - soft.next_multiple_of(PAGE));
            assert_eq!(plan.copy_at, plan.bottom.max(STACK_TOP - TAIL));
            assert_eq!(TAIL - plan.skip, STACK_TOP - plan.copy_at);
            assert_eq!(plan.skip + (sp - plan.copy_at), TAIL - used);
            assert_eq!(super::plan(sp - 1, soft), None);
        }
        for limit in [0, STACK_SIZE + 1, usize::MAX] {
            assert_eq!(plan(STACK_TOP - 1, limit), None);
        }
        for sp in [
            0,
            STACK_TOP - TAIL - 1,
            STACK_TOP,
            STACK_TOP + 1,
            usize::MAX,
        ] {
            assert_eq!(plan(sp, STACK_SIZE), None);
        }
    }
}
