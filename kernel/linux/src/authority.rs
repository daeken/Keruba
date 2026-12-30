//! Per-slot authority for the memory service. Only a live exact key may
//! authorize access. A draining key still identifies work for private cleanup.

use super::retirement::{Effect, Record, SpaceKey, allowed as record_allowed};

macro_rules! authority_source {
    ($data:ident, $step:ident) => {
        $data! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            enum Slot {
                Unused,
                Vacant(SpaceKey),
                Live(SpaceKey),
                Draining(SpaceKey),
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Authority(Slot);
        }

        $step! { EMPTY => Self(Slot::Unused) }

        $step! {
            fn same_key(left: SpaceKey, right: SpaceKey) -> (out: bool)
            [ensures out == (left == right),]
            {
                left.slot == right.slot && left.generation == right.generation
            }
        }

        $step! {
            pub(super) fn vacant(old: Authority) -> (out: bool)
            [
                ensures out == match old.0 {
                    Slot::Unused | Slot::Vacant(_) => true,
                    _ => false,
                },
            ]
            {
                matches!(old.0, Slot::Unused | Slot::Vacant(_))
            }
        }

        $step! {
            pub(super) fn issue(old: Authority, key: SpaceKey) -> (out: Option<Authority>)
            [
                ensures out == match old.0 {
                    Slot::Unused if key.generation > 0 => Some(Authority(Slot::Live(key))),
                    Slot::Vacant(prior) if key.slot == prior.slot && key.generation > prior.generation
                        => Some(Authority(Slot::Live(key))),
                    _ => None,
                },
            ]
            {
                match old.0 {
                    Slot::Unused if key.generation != 0 => Some(Authority(Slot::Live(key))),
                    Slot::Vacant(prior) if key.slot == prior.slot && key.generation > prior.generation => {
                        Some(Authority(Slot::Live(key)))
                    }
                    _ => None,
                }
            }
        }

        $step! {
            pub(super) fn live(old: Authority, key: SpaceKey) -> (out: bool)
            [ensures out == (old.0 == Slot::Live(key)),]
            {
                match old.0 {
                    Slot::Live(current) => same_key(current, key),
                    _ => false,
                }
            }
        }

        $step! {
            pub(super) fn draining(old: Authority, key: SpaceKey) -> (out: bool)
            [ensures out == (old.0 == Slot::Draining(key)),]
            {
                match old.0 {
                    Slot::Draining(current) => same_key(current, key),
                    _ => false,
                }
            }
        }

        $step! {
            pub(super) fn owns_effects(old: Authority, key: SpaceKey) -> (out: bool)
            [ensures out == (old.0 == Slot::Live(key) || old.0 == Slot::Draining(key)),]
            {
                live(old, key) || draining(old, key)
            }
        }

        $step! {
            pub(super) fn cut_space(old: Authority, key: SpaceKey) -> (out: Option<Authority>)
            [
                ensures out == if old.0 == Slot::Live(key) {
                    Some(Authority(Slot::Draining(key)))
                } else {
                    None
                },
            ]
            {
                if live(old, key) {
                    Some(Authority(Slot::Draining(key)))
                } else {
                    None
                }
            }
        }

        $step! {
            /// Commit this only after all effects and the local CPU root are drained.
            pub(super) fn finish(old: Authority, key: SpaceKey) -> (out: Option<Authority>)
            [
                ensures out == if old.0 == Slot::Draining(key) {
                    Some(Authority(Slot::Vacant(key)))
                } else {
                    None
                },
            ]
            {
                if draining(old, key) {
                    Some(Authority(Slot::Vacant(key)))
                } else {
                    None
                }
            }
        }

        $step! {
            /// Require both the exact live space and the exact active frame effect.
            pub(super) fn allows_effect(old: Authority, record: Record, key: SpaceKey, effect: Effect, write: bool)
                -> (out: bool)
            [
                ensures out == (old.0 == Slot::Live(key) && match record.0 {
                    State::Active(current) => current == effect && current.space == key
                        && if write { current.perm == Perm::Write } else { current.perm != Perm::None },
                    _ => false,
                }),
            ]
            {
                live(old, key) && record_allowed(record, key, effect, write)
            }
        }

        $step! {
            /// The inclusive upper end of a fresh serial batch.
            pub(super) fn serial_end(last: u64, needed: u64) -> (out: Option<u64>)
            [
                ensures out == if last as int + needed as int <= u64::MAX as int {
                    Some((last as int + needed as int) as u64)
                } else {
                    None
                },
            ]
            {
                if needed > u64::MAX - last {
                    None
                } else {
                    Some(last + needed)
                }
            }
        }
    };
}

macro_rules! authority_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! authority_step {
    ($name:ident => $value:expr) => {
        impl Authority {
            pub(super) const $name: Self = $value;
        }
    };
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
    };
}

authority_source!(authority_data, authority_step);
