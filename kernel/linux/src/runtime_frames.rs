//! Physical frame ownership shared by the kernel heap and the user lease ledger.
//! The caller serializes access to the pool. The ledger owns the records used
//! to validate user mappings and preserves them across kernel heap use.

use super::frame_ids::Step;
use super::retirement::{self, Effect, Perm, Record, SpaceKey};
use super::with_pool;

// Recycled entries store the next frame plus one, with zero ending the list.
// The high bits distinguish available entries from their two possible owners.
const LINK_MASK: u32 = (1 << 28) - 1;
pub(super) const MAX_FRAMES: usize = LINK_MASK as usize;
const USER: u32 = 1 << 28;
const HEAP: u32 = 1 << 29;
const CLEAN: u32 = 1 << 30;
const SHARED: u32 = 1 << 31;

pub(super) struct Pool {
    cells: &'static mut [u32],
    next: usize,
    // Preserve a LIFO of scrubbed frames across independent heap churn.
    // Both consumers can use the entire bank when the other pool is empty.
    clean: u32,
    dirty: u32,
    available: usize,
}

impl Pool {
    /// The caller supplies one zeroed cell per managed frame in physical
    /// frame ID order. No frame belongs to either owner at initialization.
    pub(super) fn new(cells: &'static mut [u32]) -> Self {
        assert!(cells.len() <= MAX_FRAMES, "physical frame limit");
        Self {
            available: cells.len(),
            cells,
            next: 0,
            clean: 0,
            dirty: 0,
        }
    }

    pub(super) fn total(&self) -> usize {
        self.cells.len()
    }

    pub(super) fn available(&self) -> usize {
        self.available
    }

    fn selected(&self, owner: u32) -> Option<usize> {
        let (own, other) = if owner == USER {
            (self.clean, self.dirty)
        } else {
            (self.dirty, self.clean)
        };
        if own != 0 {
            Some((own - 1) as usize)
        } else if self.next < self.total() {
            Some(self.next)
        } else {
            other.checked_sub(1).map(|f| f as usize)
        }
    }

    fn take(&mut self, owner: u32) -> Option<(usize, bool)> {
        let frame = self.selected(owner)?;
        let clean = if frame == self.next {
            self.next += 1;
            false
        } else {
            let entry = self.cells[frame];
            if entry & CLEAN != 0 {
                self.clean = entry & LINK_MASK;
                true
            } else {
                self.dirty = entry & LINK_MASK;
                false
            }
        };
        self.cells[frame] = owner;
        self.available -= 1;
        Some((frame, clean))
    }

    fn release(&mut self, frame: usize, owner: u32, clean: u32) -> bool {
        if frame >= self.next || self.cells[frame] != owner {
            return false;
        }
        let head = if clean == 0 {
            &mut self.dirty
        } else {
            &mut self.clean
        };
        self.cells[frame] = *head | clean;
        *head = (frame + 1) as u32;
        self.available += 1;
        true
    }

    pub(super) fn take_user(&mut self) -> Option<(usize, bool)> {
        self.take(USER)
    }

    /// Return a user frame after the caller has withdrawn and scrubbed it.
    pub(super) fn release_user(&mut self, frame: usize) -> bool {
        self.release(frame, USER, CLEAN)
    }

    pub(super) fn take_heap(&mut self) -> Option<usize> {
        self.take(HEAP).map(|(frame, _)| frame)
    }

    pub(super) fn release_heap(&mut self, frame: usize) -> bool {
        self.release(frame, HEAP, 0)
    }

    pub(super) fn take_shared(&mut self) -> Option<usize> {
        self.take(SHARED).map(|(frame, _)| frame)
    }

    pub(super) fn release_shared(&mut self, frame: usize) -> bool {
        self.release(frame, SHARED, 0)
    }

    #[cfg(all(keruba_runtime, feature = "server-root"))]
    pub(super) fn release_scrubbed_shared(&mut self, frame: usize) -> bool {
        self.release(frame, SHARED, CLEAN)
    }
}

pub(super) struct Ledger {
    records: &'static mut [Record],
    leased: usize,
}

impl Ledger {
    /// The caller supplies an empty record for each frame in the shared pool.
    pub(super) fn new(records: &'static mut [Record]) -> Self {
        Self { records, leased: 0 }
    }

    pub(super) fn records(&self) -> &[Record] {
        self.records
    }

    pub(super) fn available(&self) -> usize {
        with_pool(|pool| pool.available())
    }

    pub(super) fn total(&self) -> usize {
        self.records.len()
    }

    pub(super) fn leased(&self) -> usize {
        self.leased
    }

    pub(super) fn reserve_frame(
        &mut self,
        space: SpaceKey,
        va: usize,
        lease: u64,
        revision: u64,
        perm: Perm,
        text: bool,
    ) -> Option<(Effect, bool)> {
        with_pool(|pool| {
            // Check the record before committing the lease so a rejected
            // request keeps the candidate's position and cleanliness.
            let frame = pool.selected(USER)?;
            let previous = self.records.get_mut(frame)?;
            let effect = Effect {
                frame,
                space,
                va,
                lease,
                revision,
                perm,
                text,
            };
            let record = retirement::reserve(*previous, effect)?;
            let (_, clean) = pool.take_user().expect("selected frame remains available");
            *previous = record;
            self.leased += 1;
            Some((effect, clean))
        })
    }

    pub(super) fn retire_frame(&mut self, receipt: Effect) -> bool {
        let Some(previous) = self.records.get_mut(receipt.frame) else {
            return false;
        };
        let Some(record) = retirement::scrub(*previous, receipt) else {
            return false;
        };
        with_pool(|pool| {
            if !pool.release_user(receipt.frame) {
                return false;
            }
            *previous = record;
            self.leased -= 1;
            true
        })
    }

    pub(super) fn advance(&mut self, frame: usize, effect: Effect, step: Step) -> bool {
        let Some(previous) = self.records.get_mut(frame) else {
            return false;
        };
        let candidate = match step {
            Step::Publish => retirement::publish(*previous, effect),
            Step::Cut => retirement::cut(*previous, effect),
            Step::Acknowledge => retirement::withdraw(*previous, effect),
            Step::Reprotect => retirement::reprotect(*previous, effect),
        };
        let Some(record) = candidate else {
            return false;
        };
        *previous = record;
        true
    }
}

#[cfg(test)]
pub(super) mod tests {
    extern crate std;

    use super::{Effect, Ledger, Perm, Pool, Record, SpaceKey, Step};
    use std::boxed::Box;
    use std::cell::RefCell;

    std::thread_local! {
        static TEST_POOL: RefCell<Option<Pool>> = const { RefCell::new(None) };
    }

    // The standalone host test harness delegates its with_pool here.
    pub(in super::super) fn with_test_pool<T>(op: impl FnOnce(&mut Pool) -> T) -> T {
        TEST_POOL.with(|pool| op(pool.borrow_mut().as_mut().expect("test pool initialized")))
    }

    fn pool(total: usize) -> Pool {
        Pool::new(Box::leak(std::vec![0; total].into_boxed_slice()))
    }

    fn ledger(total: usize) -> Ledger {
        TEST_POOL.with(|slot| *slot.borrow_mut() = Some(pool(total)));
        Ledger::new(Box::leak(
            std::vec![Record::EMPTY; total].into_boxed_slice(),
        ))
    }

    const SPACE: SpaceKey = SpaceKey {
        slot: 1,
        generation: 1,
    };
    const VA: usize = 0x2000;

    fn reserve(ledger: &mut Ledger, lease: u64, revision: u64) -> Option<(Effect, bool)> {
        ledger.reserve_frame(SPACE, VA, lease, revision, Perm::Read, false)
    }

    fn withdraw(ledger: &mut Ledger, effect: Effect) {
        assert!(ledger.advance(effect.frame, effect, Step::Publish));
        assert!(ledger.advance(effect.frame, effect, Step::Cut));
        assert!(ledger.advance(effect.frame, effect, Step::Acknowledge));
    }

    #[test]
    fn empty_pool_rejects_leases_and_returns() {
        let mut pool = pool(0);
        assert_eq!(pool.total(), 0);
        assert_eq!(pool.available(), 0);
        assert_eq!(pool.take_user(), None);
        assert_eq!(pool.take_heap(), None);
        assert!(!pool.release_user(0));
        assert!(!pool.release_heap(usize::MAX));
    }

    #[test]
    fn owners_share_recycled_frames_in_lifo_order() {
        let mut pool = pool(3);
        assert_eq!(pool.take_user(), Some((0, false)));
        assert_eq!(pool.take_heap(), Some(1));
        assert_eq!(pool.available(), 1);
        assert!(!pool.release_heap(0));
        assert!(!pool.release_user(1));
        assert!(!pool.release_user(2));
        assert!(pool.release_user(0));
        assert!(!pool.release_user(0));

        assert_eq!(pool.take_heap(), Some(2));
        assert_eq!(pool.take_user(), Some((0, true)));
        assert_eq!(pool.available(), 0);
        assert_eq!(pool.take_user(), None);
        assert_eq!(pool.take_heap(), None);

        assert!(pool.release_user(0));
        assert!(pool.release_heap(2));
        assert!(!pool.release_heap(2));
        assert_eq!(pool.take_user(), Some((0, true)));
        assert_eq!(pool.take_user(), Some((2, false)));
        assert!(pool.release_heap(1));
        assert!(pool.release_user(2));
        assert!(pool.release_user(0));
        assert_eq!(pool.available(), pool.total());
    }

    #[test]
    fn shared_frames_have_exclusive_pool_ownership_and_return_dirty() {
        let mut pool = pool(3);
        assert_eq!(pool.take_user(), Some((0, false)));
        assert_eq!(pool.take_shared(), Some(1));
        assert_eq!(pool.take_heap(), Some(2));
        assert_eq!(pool.take_shared(), None);
        assert!(!pool.release_shared(0));
        assert!(!pool.release_shared(2));
        assert!(!pool.release_user(1));
        assert!(!pool.release_heap(1));
        assert!(pool.release_shared(1));
        assert!(!pool.release_shared(1));
        assert_eq!(pool.take_user(), Some((1, false)));
        assert!(pool.release_user(1));
        assert_eq!(pool.take_shared(), Some(1));
        assert!(pool.release_shared(1));
        assert_eq!(pool.take_heap(), Some(1));
        assert!(pool.release_user(0));
        assert!(pool.release_heap(1));
        assert!(pool.release_heap(2));
        assert_eq!(pool.available(), pool.total());
    }

    #[test]
    fn failed_reservations_preserve_capacity_and_recycle_order() {
        let mut ledger = ledger(2);
        assert_eq!(ledger.total(), 2);
        assert_eq!(ledger.leased(), 0);
        assert_eq!(reserve(&mut ledger, 0, 1), None);
        assert_eq!(reserve(&mut ledger, 1, 0), None);
        assert_eq!(
            ledger.reserve_frame(SPACE, VA, 1, 1, Perm::Write, true),
            None,
        );
        let invalid_space = SpaceKey {
            generation: 0,
            ..SPACE
        };
        assert_eq!(
            ledger.reserve_frame(invalid_space, VA, 1, 1, Perm::Read, false),
            None,
        );
        assert_eq!(ledger.records(), &[Record::EMPTY; 2]);
        assert_eq!(ledger.available(), 2);

        let (effect, clean) = reserve(&mut ledger, 1, 1).unwrap();
        assert_eq!(effect.frame, 0);
        assert!(!clean);
        withdraw(&mut ledger, effect);
        assert!(ledger.retire_frame(effect));
        let retired = ledger.records()[0];
        assert_eq!(reserve(&mut ledger, 1, 2), None);
        assert_eq!(reserve(&mut ledger, 2, 1), None);
        assert_eq!(ledger.records()[0], retired);
        assert_eq!(ledger.available(), 2);
        assert_eq!(ledger.leased(), 0);

        let (effect, clean) = reserve(&mut ledger, 2, 2).unwrap();
        assert_eq!(effect.frame, 0);
        assert!(clean);
        assert_eq!(with_test_pool(Pool::take_heap), Some(1));
        assert_eq!(reserve(&mut ledger, 3, 3), None);
        assert_eq!(ledger.available(), 0);
        assert_eq!(ledger.leased(), 1);
    }

    #[test]
    fn retirement_releases_only_the_exact_acknowledged_effect() {
        let mut ledger = ledger(2);
        let (effect, _) = reserve(&mut ledger, 1, 1).unwrap();
        let frame = effect.frame;
        let foreign_frame = Effect { frame: 1, ..effect };
        let newer = Effect {
            revision: 2,
            perm: Perm::Write,
            ..effect
        };
        assert!(!ledger.advance(usize::MAX, effect, Step::Publish));
        assert!(!ledger.advance(1, effect, Step::Publish));
        assert!(!ledger.advance(frame, foreign_frame, Step::Publish));
        assert!(!ledger.retire_frame(effect));
        assert!(!ledger.retire_frame(Effect {
            frame: usize::MAX,
            ..effect
        }));
        assert!(!ledger.advance(frame, newer, Step::Reprotect));

        assert!(ledger.advance(frame, effect, Step::Publish));
        assert!(!ledger.advance(frame, effect, Step::Acknowledge));
        assert!(ledger.advance(frame, effect, Step::Cut));
        assert!(!ledger.retire_frame(effect));
        assert!(!ledger.advance(frame, newer, Step::Acknowledge));
        assert!(ledger.advance(frame, effect, Step::Acknowledge));
        assert!(!ledger.retire_frame(newer));
        let executable = Effect {
            perm: Perm::Execute,
            ..newer
        };
        assert!(!ledger.advance(frame, executable, Step::Reprotect));
        assert!(ledger.advance(frame, newer, Step::Reprotect));
        assert!(!ledger.retire_frame(effect));

        withdraw(&mut ledger, newer);
        assert!(!ledger.retire_frame(effect));
        assert_eq!(ledger.leased(), 1);
        assert!(ledger.retire_frame(newer));
        assert!(!ledger.retire_frame(newer));
        assert_eq!(ledger.leased(), 0);
        assert_eq!(ledger.available(), 2);
        assert!(
            ledger
                .records()
                .iter()
                .copied()
                .all(super::retirement::free)
        );
    }

    #[test]
    fn high_ids_and_user_history_survive_heap_ownership() {
        let high_frame = usize::from(u16::MAX) + 1;
        let mut ledger = ledger(high_frame + 2);
        for frame in 0..high_frame {
            assert_eq!(with_test_pool(Pool::take_heap), Some(frame));
        }
        let (first, clean) = reserve(&mut ledger, 1, 1).unwrap();
        assert_eq!(first.frame, high_frame);
        assert!(!clean);
        let upper = high_frame + 1;
        assert_eq!(with_test_pool(Pool::take_heap), Some(upper));
        assert_eq!(ledger.available(), 0);
        assert_eq!(reserve(&mut ledger, 2, 2), None);

        withdraw(&mut ledger, first);
        assert!(ledger.retire_frame(first));
        let history = ledger.records()[high_frame];
        assert!(with_test_pool(|pool| pool.release_heap(upper)));
        assert_eq!(with_test_pool(Pool::take_heap), Some(upper));
        assert_eq!(with_test_pool(Pool::take_heap), Some(high_frame));
        assert_eq!(ledger.records()[high_frame], history);
        assert!(!ledger.retire_frame(first));
        assert!(with_test_pool(|pool| pool.release_heap(high_frame)));
        assert_eq!(reserve(&mut ledger, 1, 2), None);
        let (second, clean) = reserve(&mut ledger, 2, 2).unwrap();
        assert_eq!(second.frame, high_frame);
        assert!(!clean);
        withdraw(&mut ledger, second);
        assert!(ledger.retire_frame(second));
        assert!(!ledger.retire_frame(first));

        let (third, clean) = reserve(&mut ledger, 3, 3).unwrap();
        assert_eq!(third.frame, high_frame);
        assert!(clean);
        withdraw(&mut ledger, third);
        assert!(ledger.retire_frame(third));
        for frame in 0..high_frame {
            assert!(with_test_pool(|pool| pool.release_heap(frame)));
        }
        assert!(with_test_pool(|pool| pool.release_heap(upper)));
        assert_eq!(ledger.leased(), 0);
        assert_eq!(ledger.available(), high_frame + 2);
    }
}
