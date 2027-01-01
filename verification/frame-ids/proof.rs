//! Verify both kernel allocator and exact retirement transitions from shared source.
#![no_std]
#![allow(dead_code, unused_macros, unused_imports)]

#[macro_use]
#[path = "../../kernel/linux/src/retirement.rs"]
mod retirement;
#[macro_use]
#[path = "../../kernel/linux/src/frame_ids.rs"]
mod production_frame_ids;

mod checked_retirement {
    use vstd::prelude::*;

    macro_rules! checked_data {
        ($($item:tt)*) => { ::vstd::prelude::verus! { $($item)* } };
    }
    macro_rules! checked_retirement_step {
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
                fn $name($($args)*) -> ($result : $ret)
                    $($contracts)*
                    $body
            }
        };
    }

    retirement_source!(checked_data, checked_retirement_step);

    mod frames {
        use super::{self as retirement, Effect, Perm, Record, SpaceKey, State};
        use crate::production_frame_ids::FrameIndex;
        use vstd::prelude::*;
        use vstd::set_lib::{set_int_range, lemma_int_range};

        macro_rules! checked_frame_step {
            ($name:ident => $value:expr) => {
                ::vstd::prelude::verus! {
                    impl<const N: usize> FrameIds<N> {
                        fn empty() -> (out: Self)
                            requires N <= index_capacity(),
                            ensures out.valid(), out.next == 0, out.count == 0,
                        { $value }
                    }
                }
            };
            ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
                [$($contracts:tt)*] $body:block) => {
                ::vstd::prelude::verus! {
                    impl<const N: usize> FrameIds<N> {
                        fn $name($($args)*) -> ($result : $ret)
                            $($contracts)*
                            $body
                    }
                }
            };
        }

        macro_rules! checked_frame_proof {
            (snapshot $name:ident, $state:expr) => {
                let $name = ::vstd::prelude::verus_exec_expr!(Ghost::<Self>(*$state));
            };
            ($($ghost:tt)*) => {
                ::vstd::prelude::verus_exec_expr! { proof { $($ghost)* } }
            };
        }

        frame_ids_source!(checked_data, checked_frame_step, checked_frame_proof; FrameIndex);

        verus! {

        spec fn index_capacity() -> int {
            FrameIndex::MAX as int + 1
        }

        proof fn profile_capacity()
            ensures index_capacity() == if cfg!(all(keruba_x86, feature = "bootstrap")) {
                4_294_967_296int
            } else {
                65_536int
            },
        {}

        proof fn pop_lifo(before: Seq<FrameIndex>, after: Seq<FrameIndex>, frame: FrameIndex)
            requires
                before.len() > 0,
                before.no_duplicates(),
                frame == before.last(),
                after =~= before.drop_last(),
            ensures
                after.no_duplicates(),
                forall |i: int| 0 <= i < after.len() ==> #[trigger] after[i] == before[i],
                forall |value: FrameIndex| #[trigger] after.contains(value) <==>
                    before.contains(value) && value != frame,
        {
            assert(after.no_duplicates());
            assert forall |value: FrameIndex| #[trigger] after.contains(value) <==>
                before.contains(value) && value != frame by {
                if after.contains(value) {
                    let i = choose |i: int| 0 <= i < after.len() && after[i] == value;
                    assert(before[i] == value);
                    assert(before[before.len() - 1] == frame);
                    assert(value != frame);
                }
                if before.contains(value) && value != frame {
                    let i = choose |i: int| 0 <= i < before.len() && before[i] == value;
                    assert(i != before.len() - 1);
                    assert(after[i] == value);
                }
            }
        }

        proof fn push_lifo(before: Seq<FrameIndex>, after: Seq<FrameIndex>, frame: FrameIndex)
            requires
                before.no_duplicates(),
                !before.contains(frame),
                after =~= before.push(frame),
            ensures
                after.no_duplicates(),
                forall |i: int| 0 <= i < before.len() ==> #[trigger] after[i] == before[i],
                forall |value: FrameIndex| #[trigger] after.contains(value) <==>
                    before.contains(value) || value == frame,
        {
            assert forall |i: int, j: int|
                0 <= i < j < after.len() implies #[trigger] after[i] != #[trigger] after[j] by {
                if j == before.len() {
                    assert(before.contains(after[i]));
                }
            }
            assert forall |value: FrameIndex| #[trigger] after.contains(value) <==>
                before.contains(value) || value == frame by {
                if after.contains(value) {
                    let i = choose |i: int| 0 <= i < after.len() && after[i] == value;
                    if i < before.len() {
                        assert(before[i] == value);
                    } else {
                        assert(value == frame);
                    }
                }
                if before.contains(value) {
                    let i = choose |i: int| 0 <= i < before.len() && before[i] == value;
                    assert(after[i] == value);
                }
                if value == frame {
                    assert(after[before.len() as int] == value);
                }
            }
        }

        impl<const N: usize> FrameIds<N> {
            spec fn queued(&self) -> Seq<FrameIndex> {
                self.stack@.take(self.count as int)
            }

            spec fn resident(&self, frame: int) -> bool {
                0 <= frame < self.next && !self.queued().contains(frame as FrameIndex)
            }

            spec fn available_count(&self) -> int {
                N - self.next + self.count
            }

            spec fn leased(&self) -> int {
                self.next - self.count
            }

            spec fn selected(&self) -> usize {
                if self.count > 0 { self.queued().last() as usize } else { self.next }
            }

            spec fn fresh(&self, lease: u64, revision: u64) -> bool {
                match self.records@[self.selected() as int].0 {
                    State::Unused => lease > 0 && revision > 0,
                    State::Free(effect) => lease > effect.lease && revision > effect.revision,
                    _ => false,
                }
            }

            proof fn room_for(&self, frame: usize)
                requires self.valid(), self.resident(frame as int),
                ensures self.count < self.next,
            {
                let ids = self.queued();
                let ints = ids.map(|i: int, id: FrameIndex| id as int);
                assert forall |i: int, j: int| 0 <= i < j < ints.len()
                    implies #[trigger] ints[i] != #[trigger] ints[j] by {
                    assert(ids[i] != ids[j]);
                }
                ints.unique_seq_to_set();
                let all = set_int_range(0, self.next as int);
                lemma_int_range(0, self.next as int);
                assert forall |x: int| #[trigger] ints.to_set().contains(x)
                    implies all.contains(x) by {
                    assert(ints.contains(x));
                    let i = choose |i: int| 0 <= i < ints.len() && ints[i] == x;
                    assert(ids[i] < self.next);
                }
                assert(!ints.to_set().contains(frame as int)) by {
                    if ints.contains(frame as int) {
                        let i = choose |i: int| 0 <= i < ints.len() && ints[i] == frame;
                        assert(ids[i] == frame as FrameIndex);
                        assert(ids.contains(frame as FrameIndex));
                    }
                }
                ints.to_set().lemma_subset_not_in_lt(all, frame as int);
            }

            proof fn issue_preserves(before: Self, after: Self, effect: Effect, recycled: bool)
                requires
                    before.valid(),
                    effect.frame < N,
                    after.records@ == before.records@.update(effect.frame as int, Record(State::Reserved(effect))),
                    after.stack@ == before.stack@,
                    if recycled {
                        before.count > 0 && effect.frame == before.queued().last()
                            && after.next == before.next && after.count + 1 == before.count
                    } else {
                        before.count == 0 && effect.frame == before.next
                            && after.next == before.next + 1 && after.count == 0
                    },
                ensures
                    after.valid(),
                    after.resident(effect.frame as int),
                    after.queued() =~= if recycled { before.queued().drop_last() } else { before.queued() },
                    !before.resident(effect.frame as int),
            {
                let frame = effect.frame as int;
                let old_queue = before.queued();
                let new_queue = after.queued();
                if recycled {
                    assert(new_queue =~= old_queue.drop_last());
                    pop_lifo(old_queue, new_queue, effect.frame as FrameIndex);
                    assert(old_queue.contains(effect.frame as FrameIndex));
                } else {
                    assert(new_queue =~= old_queue);
                }
                assert forall |i: int| 0 <= i < after.count implies
                    #[trigger] new_queue[i] < after.next by {
                    assert(new_queue[i] == old_queue[i]);
                }
                assert forall |i: int| 0 <= i < N implies
                    Self::valid_record(#[trigger] after.records@[i], i, after.next, new_queue) by {
                    if i == frame {
                        assert(after.records@[i] == Record(State::Reserved(effect)));
                        assert(!new_queue.contains(i as FrameIndex));
                        if recycled {
                            assert(old_queue[old_queue.len() - 1] < before.next);
                        }
                    } else {
                        assert(after.records@[i] == before.records@[i]);
                        assert(old_queue.contains(i as FrameIndex) == new_queue.contains(i as FrameIndex));
                    }
                }
            }

            proof fn retire_preserves(before: Self, after: Self, receipt: Effect)
                requires
                    before.valid(),
                    receipt.frame < before.next,
                    before.records@[receipt.frame as int] == Record(State::Withdrawn(receipt)),
                    after.records@ == before.records@.update(receipt.frame as int, Record(State::Free(receipt))),
                    after.stack@ == before.stack@.update(before.count as int, receipt.frame as FrameIndex),
                    after.count == before.count + 1,
                    after.count <= after.next,
                    after.next == before.next,
                ensures
                    after.valid(),
                    before.resident(receipt.frame as int),
                    !after.resident(receipt.frame as int),
                    after.queued() =~= before.queued().push(receipt.frame as FrameIndex),
            {
                let frame = receipt.frame as int;
                let old_queue = before.queued();
                let new_queue = after.queued();
                assert(new_queue =~= old_queue.push(receipt.frame as FrameIndex));
                assert(!old_queue.contains(receipt.frame as FrameIndex));
                push_lifo(old_queue, new_queue, receipt.frame as FrameIndex);
                assert forall |i: int| 0 <= i < after.count implies
                    #[trigger] new_queue[i] < after.next by {
                    if i < before.count {
                        assert(new_queue[i] == old_queue[i]);
                    } else {
                        assert(new_queue[i] == frame);
                    }
                }
                assert forall |i: int| 0 <= i < N implies
                    Self::valid_record(#[trigger] after.records@[i], i, after.next, new_queue) by {
                    if i == frame {
                        assert(after.records@[i] == Record(State::Free(receipt)));
                        assert(new_queue.contains(i as FrameIndex));
                    } else {
                        assert(after.records@[i] == before.records@[i]);
                        assert(old_queue.contains(i as FrameIndex) == new_queue.contains(i as FrameIndex));
                    }
                }
            }

            spec fn expected_step(current: Record, effect: Effect, step: Step) -> Option<Record> {
                match (step, current.0) {
                    (Step::Publish, State::Reserved(pending)) if pending == effect =>
                        Some(Record(State::Active(effect))),
                    (Step::Cut, State::Active(active)) if active == effect =>
                        Some(Record(State::Cut(effect))),
                    (Step::Acknowledge, State::Cut(cut)) if cut == effect =>
                        Some(Record(State::Withdrawn(effect))),
                    (Step::Reprotect, State::Withdrawn(old)) if
                        old.frame == effect.frame && old.lease == effect.lease && old.space == effect.space
                        && old.va == effect.va && old.revision < effect.revision
                        && old.text == effect.text
                        && (if old.text { effect.perm != Perm::Write } else { effect.perm != Perm::Execute }) =>
                        Some(Record(State::Reserved(effect))),
                    _ => None,
                }
            }

            spec fn owned_effect(record: Record) -> Option<Effect> {
                match record.0 {
                    State::Reserved(effect) | State::Active(effect) | State::Cut(effect)
                    | State::Withdrawn(effect) => Some(effect),
                    _ => None,
                }
            }

            proof fn advance_preserves(
                before: Self, after: Self, frame: usize, previous: Record, next: Record,
            )
                requires
                    before.valid(),
                    frame < N,
                    previous == before.records@[frame as int],
                    Self::owned_effect(previous).is_some(),
                    Self::owned_effect(next).is_some(),
                    Self::owned_effect(previous).unwrap().frame == Self::owned_effect(next).unwrap().frame,
                    after.records@ == before.records@.update(frame as int, next),
                    before.stack@ == after.stack@ && before.count == after.count && before.next == after.next,
                ensures
                    after.valid(),
                    before.resident(frame as int),
                    after.resident(frame as int),
            {
                assert forall |i: int| 0 <= i < N implies
                    Self::valid_record(#[trigger] after.records@[i], i, after.next, after.queued()) by {
                    if i == frame {
                        assert(after.records@[i] == next);
                        assert(before.records@[i] == previous);
                        assert(Self::valid_record(previous, i, before.next, before.queued()));
                    } else {
                        assert(after.records@[i] == before.records@[i]);
                    }
                }
            }

            spec fn valid_record(record: Record, i: int, next: usize, queue: Seq<FrameIndex>) -> bool {
                match record.0 {
                    State::Unused => i >= next,
                    State::Free(e) => i < next && e.frame == i && queue.contains(i as FrameIndex),
                    State::Reserved(e) | State::Active(e) | State::Cut(e) | State::Withdrawn(e) =>
                        i < next && e.frame == i && !queue.contains(i as FrameIndex),
                }
            }

            spec fn valid(&self) -> bool {
                &&& N <= index_capacity()
                &&& self.count <= self.next <= N
                &&& self.queued().no_duplicates()
                &&& forall |i: int| 0 <= i < self.count ==> self.queued()[i] < self.next
                &&& forall |i: int| 0 <= i < N ==>
                    Self::valid_record(#[trigger] self.records@[i], i, self.next, self.queued())
            }
        }

        }
    }
}
