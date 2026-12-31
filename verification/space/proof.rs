//! Live-space authority and the exact per-frame dependency check.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/authority.rs"]
mod authority;
#[macro_use]
#[path = "../../kernel/linux/src/range.rs"]
mod range;
#[macro_use]
#[path = "../../kernel/linux/src/access.rs"]
mod access;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { ::vstd::prelude::verus! { $($item)* } };
    }

    macro_rules! checked_body {
        ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            ::vstd::prelude::verus! {
                $(#[$attr])* fn $name($($args)*) -> ($result : $ret)
                    $($contracts)*
                    $body
            }
        };
    }

    macro_rules! checked_retirement {
        ($name:ident => $value:expr) => {
            ::vstd::prelude::verus! {
                impl Record {
                    const $name: Self = $value;
                }
            }
        };
        ($($tokens:tt)*) => { checked_body! { $($tokens)* } };
    }

    macro_rules! checked_authority {
        ($name:ident => $value:expr) => {
            ::vstd::prelude::verus! {
                impl Authority {
                    const $name: Self = $value;
                }
            }
        };
        ($($tokens:tt)*) => { checked_body! { $($tokens)* } };
    }

    retirement_source!(checked_data, checked_retirement);
    use self::allowed as record_allowed;
    authority_source!(checked_data, checked_authority);
    range_source!(checked_data, checked_body);
    include!("../range/contract.rs");
    include!("copy.rs");

    verus! {

    fn cut_drain_and_reissue(old: SpaceKey, new: SpaceKey, first: Effect, next: Effect)
        -> (ok: bool)
        requires
            old.slot == new.slot,
            old.generation > 0,
            new.generation > old.generation,
            first.space == old,
            next.space == new,
            first.frame == next.frame,
            first.lease > 0,
            first.revision > 0,
            next.lease > first.lease,
            next.revision > first.revision,
            first.perm == Perm::Write && !first.text,
            next.perm == Perm::Write && !next.text,
        ensures ok,
    {
        let Some(initial) = issue(Authority::EMPTY, old) else { return false };
        let Some(reserved_effect) = reserve(Record::EMPTY, first) else { return false };
        let Some(old_record) = publish(reserved_effect, first) else { return false };
        if !allows_effect(initial, old_record, old, first, true) {
            return false;
        }

        let Some(draining_slot) = cut_space(initial, old) else { return false };
        if !owns_effects(draining_slot, old)
            || allows_effect(draining_slot, old_record, old, first, false)
            || issue(draining_slot, new).is_some()
            || finish(draining_slot, new).is_some()
        {
            return false;
        }
        let Some(cut_record) = cut(old_record, first) else { return false };
        let Some(withdrawn_record) = withdraw(cut_record, first) else { return false };
        let Some(free_record) = scrub(withdrawn_record, first) else { return false };
        let Some(vacant_slot) = finish(draining_slot, old) else { return false };
        if allows_effect(vacant_slot, old_record, old, first, false)
            || issue(vacant_slot, old).is_some()
        {
            return false;
        }

        let Some(live_slot) = issue(vacant_slot, new) else { return false };
        let Some(reserved) = reserve(free_record, next) else { return false };
        let Some(active) = publish(reserved, next) else { return false };
        if cut_space(live_slot, old).is_some()
            || owns_effects(live_slot, old)
            || allows_effect(live_slot, old_record, old, first, false)
            || allows_effect(live_slot, old_record, new, first, false)
            || allows_effect(live_slot, active, old, next, false)
            || allows_effect(live_slot, active, new, first, false)
        {
            return false;
        }
        allows_effect(live_slot, active, new, next, true)
    }

    fn consecutive_batches(last: u64, first: u64, second: u64) -> (out: Option<u64>)
        ensures out == if last as int + first as int + second as int <= u64::MAX as int {
            Some((last as int + first as int + second as int) as u64)
        } else {
            None
        },
    {
        let Some(end_first) = serial_end(last, first) else { return None };
        serial_end(end_first, second)
    }

    } // verus!
}
