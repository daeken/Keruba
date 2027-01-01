//! Host cases for the same bounded stack used by Memory.
#[path = "../../kernel/linux/src/frame_ids.rs"]
mod frame_ids;
#[path = "../../kernel/linux/src/retirement.rs"]
#[allow(dead_code)]
mod retirement;

use frame_ids::{FrameIds, Step};
use retirement::{Effect, Perm, SpaceKey};

const SPACE: SpaceKey = SpaceKey {
    slot: 0,
    generation: 1,
};

fn issue<const N: usize>(pool: &mut FrameIds<N>, serial: u64) -> Option<(Effect, bool)> {
    pool.reserve_frame(SPACE, 0x10000, serial, serial, Perm::Read, false)
}

fn cut<const N: usize>(pool: &mut FrameIds<N>, e: Effect) {
    assert!(pool.advance(e.frame, e, Step::Publish));
    assert!(pool.advance(e.frame, e, Step::Cut));
}

fn withdraw<const N: usize>(pool: &mut FrameIds<N>, e: Effect) {
    cut(pool, e);
    assert!(pool.advance(e.frame, e, Step::Acknowledge));
}

#[test]
fn fills_then_reuses_exact_clean_frames_in_lifo_order() {
    let mut pool = FrameIds::<3>::EMPTY;
    assert_eq!(pool.available(), 3);
    let (a, false) = issue(&mut pool, 1).unwrap() else {
        panic!("first issue reused a frame")
    };
    let (b, false) = issue(&mut pool, 2).unwrap() else {
        panic!("first issue reused a frame")
    };
    let (c, false) = issue(&mut pool, 3).unwrap() else {
        panic!("first issue reused a frame")
    };
    assert_eq!([a.frame, b.frame, c.frame], [0, 1, 2]);
    assert_eq!(pool.available(), 0);
    assert!(issue(&mut pool, 4).is_none());

    // Cut and exact acknowledgement retain ownership until the scrub transition.
    cut(&mut pool, a);
    assert!(!pool.retire_frame(a));
    assert!(pool.advance(a.frame, a, Step::Acknowledge));
    assert_eq!(pool.available(), 0);
    assert!(issue(&mut pool, 4).is_none());

    assert!(!pool.retire_frame(Effect {
        frame: usize::MAX,
        ..a
    }));
    assert!(!pool.retire_frame(Effect {
        va: a.va + 4096,
        ..a
    }));
    assert!(!pool.retire_frame(Effect {
        lease: a.lease + 1,
        ..a
    }));
    assert_eq!(pool.available(), 0);
    assert!(pool.retire_frame(a));
    assert!(!pool.retire_frame(a));
    withdraw(&mut pool, c);
    assert!(pool.retire_frame(c));
    assert_eq!(pool.available(), 2);

    // A rejected identity leaves the same head available, then each pop takes
    // exactly one leased index back out of the queue.
    assert!(issue(&mut pool, 3).is_none());
    assert_eq!(pool.available(), 2);
    let (reused_c, true) = issue(&mut pool, 4).unwrap() else {
        panic!("lost recycled frame")
    };
    let (reused_a, true) = issue(&mut pool, 5).unwrap() else {
        panic!("lost recycled frame")
    };
    assert_eq!([reused_c.frame, reused_a.frame], [c.frame, a.frame]);
    assert_eq!(pool.available(), 0);
    assert!(issue(&mut pool, 6).is_none());

    // The old receipt stays stale even after the same physical frame is cut
    // and acknowledged for a new lease.
    withdraw(&mut pool, reused_a);
    assert!(!pool.retire_frame(a));
    assert_eq!(pool.available(), 0);
    assert!(pool.retire_frame(reused_a));
    assert_eq!(pool.available(), 1);
    assert!(retirement::free(pool.records()[a.frame]));
}

#[test]
fn reprotect_keeps_the_frame_charged_to_the_original_lease() {
    let mut pool = FrameIds::<1>::EMPTY;
    let (a, _) = issue(&mut pool, 1).unwrap();
    withdraw(&mut pool, a);
    let changed = Effect {
        perm: Perm::Write,
        revision: 2,
        ..a
    };
    assert!(pool.advance(a.frame, changed, Step::Reprotect));
    assert!(!pool.retire_frame(a));
    assert_eq!(pool.available(), 0);
    assert!(issue(&mut pool, 3).is_none());
    withdraw(&mut pool, changed);
    assert!(!pool.retire_frame(a));
    assert!(pool.retire_frame(changed));
    assert_eq!(pool.available(), 1);
    let (replacement, true) = issue(&mut pool, 3).unwrap() else {
        panic!("lost recycled frame")
    };
    assert_eq!(replacement.frame, a.frame);
    assert_ne!(replacement.lease, changed.lease);
}

#[cfg(all(keruba_x86, feature = "bootstrap"))]
#[test]
fn recycle_keeps_the_full_bootstrap_frame_index() {
    const COUNT: usize = u16::MAX as usize + 2;
    // Place the records in static storage, outside the native test stack.
    static POOL: std::sync::Mutex<FrameIds<COUNT>> = std::sync::Mutex::new(FrameIds::EMPTY);
    let mut pool = POOL.lock().unwrap();
    let (low, false) = issue(&mut pool, 1).unwrap() else {
        panic!("first issue reused a frame")
    };
    let mut high = low;
    for frame in 1..COUNT {
        let (next, false) = issue(&mut pool, frame as u64 + 1).unwrap() else {
            panic!("first issue reused a frame")
        };
        assert_eq!(next.frame, frame);
        high = next;
    }
    assert_eq!(high.frame, 65_536);
    assert_eq!(pool.available(), 0);
    for effect in [low, high] {
        withdraw(&mut pool, effect);
        assert!(pool.retire_frame(effect));
    }
    for (i, expected) in [high.frame, low.frame].into_iter().enumerate() {
        let (effect, true) = issue(&mut pool, (COUNT + i + 1) as u64).unwrap() else {
            panic!("lost recycled frame")
        };
        assert_eq!(effect.frame, expected);
    }
    assert_eq!(pool.available(), 0);
}
