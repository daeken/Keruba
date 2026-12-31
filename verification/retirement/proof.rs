//! Contracts and composed trace for the linked memory service's record logic.
#![no_std]
#![allow(dead_code)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/user_leaf.rs"]
mod user_leaf;
#[cfg(not(retirement_two_banks))]
#[macro_use]
#[path = "../../kernel/linux/src/server_leaf.rs"]
mod server_leaf;

mod checked {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { ::vstd::prelude::verus! { $($item)* } };
    }

    macro_rules! checked_step {
        ($name:ident => $value:expr) => {
            ::vstd::prelude::verus! {
                impl Record {
                    const $name: Self = $value;
                }
            }
        };
        ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
            [$($contracts:tt)*] $body:block) => {
            ::vstd::prelude::verus! {
                $(#[$attr])* fn $name($($args)*) -> ($result : $ret)
                    $($contracts)*
                    $body
            }
        };
    }

    retirement_source!(checked_data, checked_step);
    include!("leaf.rs");
    #[cfg(not(retirement_two_banks))]
    include!("server.rs");

    verus! {

    fn retire_reprotect_reuse(
        first: Effect,
        revised: Effect,
        recycled: Effect,
        other_space: SpaceKey,
    ) -> (ok: bool)
        requires
            first.lease > 0,
            first.revision > 0,
            first.space.generation > 0,
            revised.frame == first.frame,
            revised.lease == first.lease,
            revised.space == first.space,
            revised.va == first.va,
            revised.revision > first.revision,
            first.text == revised.text,
            if first.text { first.perm != Perm::Write } else { first.perm != Perm::Execute },
            if first.text { revised.perm != Perm::Write } else { revised.perm != Perm::Execute },
            if recycled.text { recycled.perm != Perm::Write } else { recycled.perm != Perm::Execute },
            recycled.frame == revised.frame,
            recycled.lease > revised.lease,
            recycled.revision > revised.revision,
            recycled.space.generation > 0,
            other_space != first.space,
        ensures ok,
    {
        let Some(reserved) = reserve(Record::EMPTY, first) else { return false };
        if current(reserved).is_some()
            || free(reserved)
            || allowed(reserved, first.space, first, false)
            || withdraw(reserved, first).is_some()
        {
            return false;
        }
        let Some(active) = publish(reserved, first) else { return false };
        if allowed(active, other_space, first, false)
            || allowed(active, first.space, revised, false)
            || allowed(active, first.space, first, true) != matches!(first.perm, Perm::Write)
            || allowed(active, first.space, first, false) == matches!(first.perm, Perm::None)
            || withdraw(active, first).is_some()
        {
            return false;
        }
        let Some(cut_record) = cut(active, first) else { return false };
        if current(cut_record).is_some()
            || allowed(cut_record, first.space, first, false)
            || scrub(cut_record, first).is_some()
            || reserve(cut_record, recycled).is_some()
            || reprotect(cut_record, revised).is_some()
            || withdraw(cut_record, revised).is_some()
        {
            return false;
        }
        let Some(withdrawn) = withdraw(cut_record, first) else { return false };
        if free(withdrawn) || reserve(withdrawn, recycled).is_some() {
            return false;
        }
        let Some(revision_reserved) = reprotect(withdrawn, revised) else { return false };
        if publish(revision_reserved, first).is_some() {
            return false;
        }
        let Some(revision_active) = publish(revision_reserved, revised) else { return false };
        if !matches!(current(revision_active), Some(effect) if same_effect(effect, revised))
            || allowed(revision_active, first.space, first, false)
            || cut(revision_active, first).is_some()
        {
            return false;
        }
        let Some(revision_cut) = cut(revision_active, revised) else { return false };
        if withdraw(revision_cut, first).is_some() {
            return false;
        }
        let Some(revision_withdrawn) = withdraw(revision_cut, revised) else { return false };
        if scrub(revision_withdrawn, first).is_some() {
            return false;
        }
        let Some(scrubbed) = scrub(revision_withdrawn, revised) else { return false };
        if !free(scrubbed)
            || reserve(scrubbed, revised).is_some()
            || reserve(scrubbed, first).is_some()
        {
            return false;
        }
        let Some(recycled_reserved) = reserve(scrubbed, recycled) else { return false };
        let Some(recycled_active) = publish(recycled_reserved, recycled) else { return false };
        matches!(current(recycled_active), Some(effect) if same_effect(effect, recycled))
    }

    } // verus!
}
