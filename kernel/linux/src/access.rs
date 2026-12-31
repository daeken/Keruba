//! Software admission for user copies. PageSource is borrowed for one
//! stopped-EL0 walk. It neither switches roots nor holds a user pointer.
use super::{
    authority::{Authority, allows_effect, live},
    range::{Plan, next_page, plan},
    retirement::{Effect, Perm, Record, SpaceKey},
};

pub(super) trait PageSource {
    fn active(&self, slot: usize) -> bool;
    fn lookup(&self, page: usize) -> Option<Observation>;
}

macro_rules! access_source {
    ($data:ident, $step:ident, $scan:ident, $proof:ident) => {
        $data! {
            #[derive(Clone, Copy)]
            #[allow(dead_code)]
            pub(super) enum AliasKind {
                Text,
                Anonymous,
                File,
            }

            #[derive(Clone, Copy)]
            pub(super) struct Alias {
                pub(super) kind: AliasKind,
                pub(super) space: SpaceKey,
                pub(super) va: usize,
                pub(super) perm: Perm,
            }

            #[derive(Clone, Copy)]
            #[allow(dead_code)]
            pub(super) enum Observation {
                Private(Effect),
                Alias(Alias),
            }
        }

        $step! {
            #[inline]
            pub(super) fn selected(
                slots: &[Authority], records: &[Record], key: SpaceKey, effect: Effect, write: bool,
            ) -> (allowed: bool)
            [ensures allowed == exact_record(slots, records, key, effect, write),]
            {
                key.slot < slots.len() && effect.frame < records.len()
                    && allows_effect(slots[key.slot], records[effect.frame], key, effect, write)
            }
        }

        $step! {
            #[inline]
            fn selected_alias(alias: Alias, key: SpaceKey, page: usize, write: bool)
                -> (allowed: bool)
            [ensures allowed == exact_alias(alias, key, page, write),]
            {
                alias.va == page
                    && alias.space.slot == key.slot
                    && alias.space.generation == key.generation
                    && match alias.kind {
                        AliasKind::Text => !write && matches!(alias.perm, Perm::Read | Perm::Execute),
                        AliasKind::Anonymous | AliasKind::File => {
                            matches!(alias.perm, Perm::Write) || (!write && matches!(alias.perm, Perm::Read))
                        }
                    }
            }
        }

        $scan! {
            pub(super) fn permits<S: PageSource>(
                pages: &S, slots: &[Authority], records: &[Record], key: SpaceKey,
                addr: usize, len: usize, write: bool,
            ) -> (allowed: bool)
            [ensures allowed == exact_range(pages, slots, records, key, addr, len, write),]
            {
                let mut walk = match plan(addr, len) {
                    Plan::Empty => return true,
                    Plan::Invalid => return false,
                    Plan::Pages(first) => first,
                };
                if key.slot >= slots.len() || !live(slots[key.slot], key) || !pages.active(key.slot) {
                    return false;
                }
            }
            loop [
                invariant
                    len > 0,
                    valid_walk(walk),
                    walk.end as int == addr as int + len as int,
                    page_floor(addr as int) <= walk.next as int,
                    slots@[key.slot as int].0 == Slot::Live(key),
                    key.slot < slots.len(),
                    pages.is_active(key.slot),
                    prefix(pages, slots, records, key, addr, len, write, walk.next),
                decreases LIMIT as int - walk.next as int,
            ] {
                let Some((page, next)) = next_page(walk) else {
                    return true;
                };
                let accepted = match pages.lookup(page) {
                    Some(Observation::Private(effect)) => effect.va == page
                        && selected(slots, records, key, effect, write),
                    Some(Observation::Alias(alias)) => selected_alias(alias, key, page, write),
                    None => false,
                };
                if !accepted {
                    $proof! {
                        assert(intersects(addr, len, page));
                        assert(!page_ok(pages, slots, records, key, write, page));
                    }
                    return false;
                }
                walk = next;
            }
        }
    };
}

macro_rules! access_data {
    ($($item:item)*) => { $($item)* };
}

macro_rules! access_step {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] $body:block) => {
        $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
    };
}

macro_rules! access_scan {
    ($vis:vis fn $name:ident <$source:ident: $bound:ident> ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contract:tt)*] { $($start:tt)* } loop [$($invariants:tt)*] $body:block) => {
        $vis fn $name<$source: $bound>($($args)*) -> $ret {
            $($start)*
            loop $body
        }
    };
}

macro_rules! access_ghost {
    ($($proof:tt)*) => {};
}

access_source!(access_data, access_step, access_scan, access_ghost);
