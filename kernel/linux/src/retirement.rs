//! Per-frame CPU-effect accounting for the single-owner memory service.
//!
//! Successful transitions return a candidate record. The caller checks its
//! context and hardware obligations before replacing the old record. A free
//! frame retains its physical identity and highest lease and revision.

macro_rules! retirement_source {
    ($data:ident, $step:ident) => {
        $data! {
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(crate) enum Perm {
                None,
                Read,
                Write,
                Execute,
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct SpaceKey {
                pub(super) slot: usize,
                pub(super) generation: u64,
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Effect {
                pub(super) frame: usize,
                pub(super) lease: u64,
                pub(super) space: SpaceKey,
                pub(super) va: usize,
                pub(super) revision: u64,
                pub(super) perm: Perm,
                /// Immutable for a lease, even across PROT_NONE and fork.
                pub(super) text: bool,
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            enum State {
                Unused,
                Free(Effect),
                Reserved(Effect),
                Active(Effect),
                Cut(Effect),
                Withdrawn(Effect),
            }

            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub(super) struct Record(State);

        }

        $step! {
            EMPTY => Self(State::Unused)
        }

        $step! {
            fn same_space(left: SpaceKey, right: SpaceKey) -> (out: bool)
            [ensures out == (left == right),]
            {
                left.slot == right.slot && left.generation == right.generation
            }
        }

        $step! {
            fn same_perm(left: Perm, right: Perm) -> (out: bool)
            [ensures out == (left == right),]
            {
                matches!(
                    (left, right),
                    (Perm::None, Perm::None)
                        | (Perm::Read, Perm::Read)
                        | (Perm::Write, Perm::Write)
                        | (Perm::Execute, Perm::Execute)
                )
            }
        }

        $step! {
            /// Text may lose and regain execute access but may never be written.
            /// Data may change read/write access but never acquire execute access.
            pub(super) fn permitted(text: bool, perm: Perm) -> (out: bool)
            [ensures out == (if text { perm != Perm::Write } else { perm != Perm::Execute }),]
            {
                match perm {
                    Perm::Execute => text,
                    Perm::Write => !text,
                    Perm::Read | Perm::None => true,
                }
            }
        }

        $step! {
            fn same_binding(left: Effect, right: Effect) -> (out: bool)
            [
                ensures out == (
                    left.frame == right.frame
                        && left.lease == right.lease
                        && left.space == right.space
                        && left.va == right.va
                        && left.text == right.text
                ),
            ]
            {
                left.frame == right.frame
                    && left.lease == right.lease
                    && same_space(left.space, right.space)
                    && left.va == right.va
                    && left.text == right.text
            }
        }

        $step! {
            fn same_effect(left: Effect, right: Effect) -> (out: bool)
            [ensures out == (left == right),]
            {
                same_binding(left, right)
                    && left.revision == right.revision
                    && same_perm(left.perm, right.perm)
            }
        }

        $step! {
            /// Reserve a lease and revision for a never-used or fully retired
            /// frame. Never reuse either identity on this frame.
            pub(super) fn reserve(old: Record, requested: Effect) -> (out: Option<Record>)
            [
                ensures out == match old.0 {
                    State::Unused if requested.lease > 0
                        && requested.revision > 0
                        && requested.space.generation > 0
                        && (if requested.text { requested.perm != Perm::Write } else { requested.perm != Perm::Execute })
                        => Some(Record(State::Reserved(requested))),
                    State::Free(prior) if requested.frame == prior.frame
                        && requested.lease > prior.lease
                        && requested.revision > prior.revision
                        && requested.space.generation > 0
                        && (if requested.text { requested.perm != Perm::Write } else { requested.perm != Perm::Execute })
                        => Some(Record(State::Reserved(requested))),
                    _ => None,
                },
            ]
            {
                if requested.space.generation == 0 || !permitted(requested.text, requested.perm) {
                    return None;
                }
                match old.0 {
                    State::Unused if requested.lease != 0 && requested.revision != 0 => {}
                    State::Free(prior)
                        if requested.frame == prior.frame
                            && requested.lease > prior.lease
                            && requested.revision > prior.revision => {}
                    _ => return None,
                }
                Some(Record(State::Reserved(requested)))
            }
        }

        $step! {
            /// Record successful publication of the exact reserved effect.
            pub(super) fn publish(old: Record, actual: Effect) -> (out: Option<Record>)
            [
                ensures out == match old.0 {
                    State::Reserved(requested) if actual == requested => Some(Record(State::Active(requested))),
                    _ => None,
                },
            ]
            {
                match old.0 {
                    State::Reserved(requested) if same_effect(actual, requested) => {
                        Some(Record(State::Active(requested)))
                    }
                    _ => None,
                }
            }
        }

        $step! {
            /// Close new uses before asking the platform to clear this effect.
            pub(super) fn cut(old: Record, dep: Effect) -> (out: Option<Record>)
            [
                ensures out == match old.0 {
                    State::Active(effect) if dep == effect => Some(Record(State::Cut(effect))),
                    _ => None,
                },
            ]
            {
                match old.0 {
                    State::Active(effect) if same_effect(dep, effect) => Some(Record(State::Cut(effect))),
                    _ => None,
                }
            }
        }

        $step! {
            /// Check the identity supplied after the platform's exact withdrawal.
            pub(super) fn withdraw(old: Record, receipt: Effect) -> (out: Option<Record>)
            [
                ensures out == match old.0 {
                    State::Cut(effect) if receipt == effect => Some(Record(State::Withdrawn(effect))),
                    _ => None,
                },
            ]
            {
                match old.0 {
                    State::Cut(effect) if same_effect(receipt, effect) => {
                        Some(Record(State::Withdrawn(effect)))
                    }
                    _ => None,
                }
            }
        }

        $step! {
            /// A permission revision keeps the lease's original authority.
            /// In particular, hiding a text page cannot turn it into data.
            pub(super) fn reprotect(old: Record, new: Effect) -> (out: Option<Record>)
            [
                ensures out == match old.0 {
                    State::Withdrawn(prior) if prior.frame == new.frame
                        && prior.lease == new.lease
                        && prior.space == new.space
                        && prior.va == new.va
                        && new.revision > prior.revision
                        && prior.text == new.text
                        && (if prior.text { new.perm != Perm::Write } else { new.perm != Perm::Execute })
                        => Some(Record(State::Reserved(new))),
                    _ => None,
                },
            ]
            {
                match old.0 {
                    State::Withdrawn(prior)
                        if same_binding(prior, new)
                            && new.revision > prior.revision
                            && permitted(prior.text, new.perm) =>
                    {
                        Some(Record(State::Reserved(new)))
                    }
                    _ => None,
                }
            }
        }

        $step! {
            /// Release an acknowledged effect after the caller's exclusive scrub.
            pub(super) fn scrub(old: Record, receipt: Effect) -> (out: Option<Record>)
            [
                ensures out == match old.0 {
                    State::Withdrawn(effect) if receipt == effect => Some(Record(State::Free(effect))),
                    _ => None,
                },
            ]
            {
                match old.0 {
                    State::Withdrawn(effect) if same_effect(receipt, effect) => {
                        Some(Record(State::Free(effect)))
                    }
                    _ => None,
                }
            }
        }

        $step! {
            pub(super) fn current(old: Record) -> (out: Option<Effect>)
            [
                ensures out == match old.0 {
                    State::Active(effect) => Some(effect),
                    _ => None,
                },
            ]
            {
                match old.0 {
                    State::Active(effect) => Some(effect),
                    _ => None,
                }
            }
        }

        $step! {
            pub(super) fn free(old: Record) -> (out: bool)
            [
                ensures out == match old.0 {
                    State::Unused | State::Free(_) => true,
                    _ => false,
                },
            ]
            {
                matches!(old.0, State::Unused | State::Free(_))
            }
        }

        $step! {
            /// Require the exact active effect and the caller's exact space.
            /// AArch64 execute mappings in this profile are also readable.
            pub(super) fn allowed(old: Record, space: SpaceKey, dep: Effect, write: bool)
                -> (out: bool)
            [
                ensures out == match old.0 {
                    State::Active(effect) => effect == dep && effect.space == space
                        && if write { effect.perm == Perm::Write } else { effect.perm != Perm::None },
                    _ => false,
                },
            ]
            {
                let Some(effect) = current(old) else {
                    return false;
                };
                same_effect(effect, dep) && same_space(effect.space, space)
                    && if write {
                        matches!(effect.perm, Perm::Write)
                    } else {
                        !matches!(effect.perm, Perm::None)
                    }
            }
        }
    };
}

macro_rules! retirement_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! retirement_step {
    ($name:ident => $value:expr) => {
        impl Record {
            pub(super) const $name: Self = $value;
        }
    };
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
    };
}

retirement_source!(retirement_data, retirement_step);
