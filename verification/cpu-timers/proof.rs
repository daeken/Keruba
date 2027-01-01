//! Linked arithmetic for process CPU interval timers.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/system/itimer_arithmetic.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }

    macro_rules! checked_methods {
        (impl Timer {
            $(fn $name:ident ($($args:tt)*) -> ($out:ident : $ret:ty)
                [$($contract:tt)*] $body:block)*
        }) => {
            verus! {
                impl Timer {
                    $(fn $name($($args)*) -> ($out: $ret) $($contract)* $body)*
                }
            }
        };
    }

    itimer_source!(checked_data, checked_methods);

    verus! {

    pub(super) const NS_PER_SEC: u64 = 1_000_000_000;

    spec fn cap(value: int, maximum: int) -> int {
        if value <= maximum { value } else { maximum }
    }

    spec fn initial_deadline(now: u64, duration: u64) -> int {
        if duration == 0 {
            0
        } else {
            cap(now as int + cap(duration as int, i64::MAX as int) + 4_000_000int,
                u64::MAX as int)
        }
    }

    spec fn due(timer: Timer, now: u64) -> bool {
        0 < timer.expires <= now
    }

    spec fn remaining_at(timer: Timer, now: u64) -> int {
        if timer.expires == 0 {
            0
        } else if due(timer, now) {
            4_000_000int
        } else {
            timer.expires as int - now as int
        }
    }

    spec fn next_deadline(timer: Timer) -> int {
        let sum = timer.expires as int + timer.interval as int;
        if timer.interval > 0 && sum <= u64::MAX as int { sum } else { 0 }
    }

    }
}
