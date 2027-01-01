//! Exact byte admission, page footprint and scratch-buffer coverage at exec.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/exec_stack.rs"]
mod production;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { verus! { $($item)* } };
    }
    macro_rules! checked_step {
        ($vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contract:tt)*] $body:block) => {
            verus! { fn $name($($args)*) -> ($result: $ret) $($contract)* $body }
        };
    }

    exec_stack_source!(checked_data, checked_step);

    verus! {

    // Use mathematical integer bounds, independent of the executable constants.
    spec fn update_matches(previous: usize, soft: u64, hard: u64, may_raise: bool,
                           out: Result<(usize, usize), LimitError>) -> bool {
        if soft > hard {
            out == Err(LimitError::Invalid)
        } else if hard > 524288 || (!may_raise && previous < hard) {
            out == Err(LimitError::Denied)
        } else {
            match out {
                Ok((s, h)) => s == soft && h == hard,
                Err(_) => false,
            }
        }
    }

    spec fn admitted(sp: usize, soft: usize) -> bool {
        0x3fef_6000 <= sp < 0x3ff0_0000 && 0x3ff0_0000 - sp as int <= soft <= 524288
    }

    spec fn plan_matches(sp: usize, soft: usize, out: Option<Plan>) -> bool {
        match out {
            None => !admitted(sp, soft),
            Some(p) => {
                let bytes = 0x3ff0_0000 - p.bottom as int;
                &&& admitted(sp, soft)
                &&& p.bottom as int % 4096 == 0
                &&& soft <= bytes < soft as int + 4096
                &&& p.bottom <= p.copy_at <= sp
                &&& p.copy_at >= 0x3fef_6000
                &&& (p.copy_at == p.bottom || p.copy_at == 0x3fef_6000)
                &&& p.skip as int + 0x3fef_6000 == p.copy_at
            }
        }
    }

    proof fn configuration()
        ensures STACK_TOP == 0x3ff0_0000, STACK_SIZE == 524288, PAGE == 4096,
                TAIL == 40960, STACK_TOP - TAIL == 0x3fef_6000,
                STACK_TOP - STACK_SIZE == 0x3fe8_0000,
    {}

    proof fn successful_change(previous: usize, soft: u64, hard: u64, may_raise: bool,
                               s: usize, h: usize)
        requires update_matches(previous, soft, hard, may_raise, Ok((s, h))),
        ensures s == soft, h == hard, s <= h <= 524288, !may_raise ==> h <= previous,
    {}

    proof fn exact_admission(sp: usize, soft: usize, out: Option<Plan>)
        requires plan_matches(sp, soft, out),
        ensures out.is_some() <==> admitted(sp, soft),
                soft == 0 ==> out.is_none(),
                sp == 0x3fef_6000 && soft == 40960 ==> out.is_some(),
    {}

    proof fn exact_page_footprint(sp: usize, soft: usize, p: Plan)
        requires plan_matches(sp, soft, Some(p)),
        ensures
            0x3fe8_0000 <= p.bottom <= p.copy_at <= sp < 0x3ff0_0000,
            p.copy_at as int % 4096 == 0,
            0x3ff0_0000 - p.bottom as int == ((soft as int + 4095) / 4096) * 4096,
            p.skip < 40960,
            40960 - p.skip as int == 0x3ff0_0000 - p.copy_at as int,
    {}

    proof fn each_staged_byte_preserved(sp: usize, soft: usize, p: Plan, byte: int)
        requires plan_matches(sp, soft, Some(p)), sp <= byte < 0x3ff0_0000,
        ensures
            p.bottom <= p.copy_at <= byte,
            0 <= p.skip as int + (byte - p.copy_at) < 40960,
            p.skip as int + (byte - p.copy_at) == byte - 0x3fef_6000,
    {}

    proof fn zero_prefix_and_tail_partition(sp: usize, soft: usize, p: Plan, byte: int)
        requires plan_matches(sp, soft, Some(p)),
        ensures
            (p.bottom <= byte < p.copy_at) <==> (p.bottom <= byte < 0x3fef_6000),
            (p.copy_at <= byte < 0x3ff0_0000)
                <==> (p.bottom <= byte && 0x3fef_6000 <= byte < 0x3ff0_0000),
    {}

    } // verus!
}
