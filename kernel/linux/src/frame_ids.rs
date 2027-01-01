//! Single-owner frame indices. A recycled index joins the LIFO only when its
//! retained record acknowledges the exact withdrawal and scrub.

use super::retirement::{self, Effect, Perm, Record, SpaceKey};

#[cfg(all(keruba_x86, feature = "bootstrap"))]
pub(super) type FrameIndex = u32;
#[cfg(not(all(keruba_x86, feature = "bootstrap")))]
pub(super) type FrameIndex = u16;

macro_rules! frame_ids_source {
    ($data:ident, $step:ident, $proof:ident) => {
        frame_ids_source!($data, $step, $proof; u16);
    };
    ($data:ident, $step:ident, $proof:ident; $index:ty) => {
        $data! {
            pub(super) struct FrameIds<const N: usize> {
                records: [Record; N],
                stack: [$index; N],
                next: usize,
                count: usize,
            }

            #[derive(Clone, Copy)]
            pub(super) enum Step {
                Publish,
                Cut,
                Acknowledge,
                Reprotect,
            }
        }

        $step! {
            EMPTY => Self {
                records: [Record::EMPTY; N],
                stack: [0; N],
                next: 0,
                count: 0,
            }
        }

        $step! {
            #[inline]
            pub(super) fn available(&self) -> (out: usize)
            [
                requires self.valid(),
                ensures
                    out == N - self.next + self.count,
                    out + self.leased() == N,
                    out <= N,
            ]
            {
                N - self.next + self.count
            }
        }

        $step! {
            #[inline]
            pub(super) fn reserve_frame(
                &mut self, space: SpaceKey, va: usize, lease: u64, revision: u64, perm: Perm, text: bool,
            ) -> (out: Option<(Effect, bool)>)
            [
                requires old(self).valid(),
                ensures
                    final(self).valid(),
                    out.is_none() ==> *final(self) == *old(self),
                    old(self).available_count() > 0 && old(self).fresh(lease, revision)
                        && space.generation > 0
                        && (if text { perm != Perm::Write } else { perm != Perm::Execute }) ==> out.is_some(),
                    out.is_some() ==> {
                        let (effect, recycled) = out.unwrap();
                        &&& effect.frame == old(self).selected()
                        &&& effect.space == space && effect.va == va && effect.perm == perm
                        &&& effect.text == text
                        &&& if text { perm != Perm::Write } else { perm != Perm::Execute }
                        &&& effect.lease == lease && effect.revision == revision
                        &&& recycled == (old(self).count > 0)
                        &&& !old(self).resident(effect.frame as int)
                        &&& final(self).resident(effect.frame as int)
                        &&& final(self).records@[effect.frame as int] == Record(State::Reserved(effect))
                        &&& old(self).fresh(lease, revision) && space.generation > 0
                        &&& final(self).leased() == old(self).leased() + 1
                        &&& final(self).available_count() == old(self).available_count() - 1
                        &&& final(self).queued() =~= if recycled {
                            old(self).queued().drop_last()
                        } else {
                            old(self).queued()
                        }
                        &&& forall |i: int| 0 <= i < N && i != effect.frame
                            ==> #[trigger] final(self).records@[i] == old(self).records@[i]
                    },
            ]
            {
                $proof!(snapshot before, self);
                let recycled = self.count != 0;
                if !recycled && self.next == N {
                    return None;
                }
                let frame = if recycled {
                    self.stack[self.count - 1] as usize
                } else {
                    self.next
                };
                $proof! {
                    if recycled {
                        assert(self.queued()[self.count as int - 1] == frame);
                        assert(self.queued().contains(frame as $index));
                        assert(frame < self.next);
                    }
                    assert(frame < N);
                    let old_record = self.records@[frame as int];
                    assert(!recycled || matches!(old_record.0, State::Free(_)));
                    assert(recycled || self.records@[frame as int] == Record::EMPTY);
                }
                let effect = Effect { frame, space, va, lease, revision, perm, text };
                let record = retirement::reserve(self.records[frame], effect)?;
                if recycled {
                    self.count -= 1;
                } else {
                    self.next += 1;
                }
                self.records[frame] = record;
                $proof! {
                    Self::issue_preserves(before@, *self, effect, recycled);
                }
                Some((effect, recycled))
            }
        }

        $step! {
            #[inline]
            pub(super) fn retire_frame(&mut self, receipt: Effect) -> (out: bool)
            [
                requires old(self).valid(),
                ensures
                    final(self).valid(),
                    !out ==> *final(self) == *old(self),
                    out <==> (receipt.frame < old(self).next
                        && old(self).records@[receipt.frame as int] == Record(State::Withdrawn(receipt))),
                    out ==> {
                        &&& old(self).resident(receipt.frame as int)
                        &&& !final(self).resident(receipt.frame as int)
                        &&& final(self).records@[receipt.frame as int] == Record(State::Free(receipt))
                        &&& final(self).leased() + 1 == old(self).leased()
                        &&& final(self).available_count() == old(self).available_count() + 1
                        &&& final(self).queued() =~= old(self).queued().push(receipt.frame as $index)
                        &&& forall |i: int| 0 <= i < N && i != receipt.frame
                            ==> #[trigger] final(self).records@[i] == old(self).records@[i]
                    },
            ]
            {
                $proof!(snapshot before, self);
                let frame = receipt.frame;
                if frame >= self.next {
                    return false;
                }
                let Some(record) = retirement::scrub(self.records[frame], receipt) else {
                    return false;
                };
                $proof! {
                    self.room_for(frame);
                }
                self.records[frame] = record;
                self.stack[self.count] = frame as $index;
                self.count += 1;
                $proof! {
                    Self::retire_preserves(before@, *self, receipt);
                }
                true
            }
        }

        $step! {
            #[inline]
            pub(super) fn advance(&mut self, frame: usize, effect: Effect, step: Step) -> (out: bool)
            [
                requires old(self).valid(), frame < N,
                ensures
                    final(self).valid(),
                    old(self).queued() == final(self).queued(),
                    old(self).next == final(self).next,
                    old(self).count == final(self).count,
                    !out ==> *final(self) == *old(self),
                    out == Self::expected_step(old(self).records@[frame as int], effect, step).is_some(),
                    out ==> {
                        &&& old(self).resident(frame as int) && final(self).resident(frame as int)
                        &&& Some(final(self).records@[frame as int])
                            == Self::expected_step(old(self).records@[frame as int], effect, step)
                    },
                    forall |i: int| 0 <= i < N && i != frame
                        ==> #[trigger] final(self).records@[i] == old(self).records@[i],
            ]
            {
                $proof!(snapshot before, self);
                let previous = self.records[frame];
                let candidate = match step {
                    Step::Publish => retirement::publish(previous, effect),
                    Step::Cut => retirement::cut(previous, effect),
                    Step::Acknowledge => retirement::withdraw(previous, effect),
                    Step::Reprotect => retirement::reprotect(previous, effect),
                };
                let Some(next) = candidate else {
                    return false;
                };
                self.records[frame] = next;
                $proof! {
                    Self::advance_preserves(before@, *self, frame, previous, next);
                }
                true
            }
        }
    };
}

macro_rules! frame_ids_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! frame_ids_step {
    ($name:ident => $value:expr) => {
        impl<const N: usize> FrameIds<N> {
            pub(super) const $name: Self = $value;
        }
    };
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        impl<const N: usize> FrameIds<N> {
            $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
        }
    };
}

macro_rules! frame_ids_proof {
    ($($ghost:tt)*) => {};
}

frame_ids_source!(frame_ids_data, frame_ids_step, frame_ids_proof; FrameIndex);

impl<const N: usize> FrameIds<N> {
    pub(super) fn records(&self) -> &[Record] {
        &self.records
    }
}
