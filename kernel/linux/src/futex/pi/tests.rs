//! Exercise PI through the futex syscall entry and the four-byte userspace word.
#![cfg(not(any(feature = "disk", keruba_network)))]

use crate::{
    Kernel, RESUME, RETRY,
    test_support::{USER, kernel, syscall},
};
use keruba_linux::layout::PAGE;

const LOCK_PI: usize = 6;
const UNLOCK_PI: usize = 7;
const TRYLOCK_PI: usize = 8;
const LOCK_PI2: usize = 13;
const PRIVATE: usize = 128;
const REALTIME: usize = 256;
const WAITERS: u32 = 1 << 31;
const TID_MASK: u32 = 0x3fff_ffff;
const TIMESPEC: usize = USER + 16;

fn args(op: usize, timeout: usize) -> [usize; 6] {
    [USER, op | PRIVATE, 0, timeout, 0, 0]
}

fn owner_word(k: &Kernel<'_>) -> u32 {
    let mut bytes = [0; 4];
    k.copyin(USER, &mut bytes).unwrap();
    u32::from_le_bytes(bytes)
}

// Real threads with live TIDs share the test fixture's VM. The scheduler
// does not run their user code. Switch k.current to drive each syscall.
fn sibling(k: &mut Kernel<'_>, stack_top: usize) -> usize {
    const CLONE_FLAGS: usize = 0x100 | 0x200 | 0x400 | 0x800 | 0x1_0000;
    let tid = syscall(k, (220, 56), [CLONE_FLAGS, stack_top, 0, 0, 0, 0]).unwrap();
    k.find_tid(tid as i32).unwrap()
}

#[test]
fn owner_word_self_deadlock_and_nonowner_errors() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let other = sibling(&mut k, USER + PAGE);
    let owner = k.task().tid as u32;
    assert_eq!(k.futex(args(TRYLOCK_PI, 0)), Ok(0));
    assert_eq!(owner_word(&k), owner);
    for op in [LOCK_PI, TRYLOCK_PI, LOCK_PI2] {
        assert_eq!(k.futex(args(op, 0)), Err(35)); // EDEADLK
    }
    k.current = other;
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Err(1)); // EPERM
    assert_eq!(k.futex(args(TRYLOCK_PI, 0)), Err(11)); // EAGAIN
    assert_eq!(owner_word(&k) & TID_MASK, owner);

    k.current = 0;
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
    assert_eq!(owner_word(&k), 0);
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Err(1));
}

#[test]
fn direct_handoff_sets_owner_before_wakeup_and_serves_equal_priority_fifo() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let later = sibling(&mut k, USER + PAGE);
    let first = sibling(&mut k, USER + PAGE - 256);
    assert!(later < first);
    let owner = k.task().tid as u32;
    let first_tid = k.tasks[first].tid as u32;
    let later_tid = k.tasks[later].tid as u32;
    // A userspace CAS acquired the uncontended lock without entering the kernel.
    k.copyout(USER, &owner.to_le_bytes()).unwrap();
    let lock = args(LOCK_PI, 0);
    for slot in [first, later] {
        k.current = slot;
        assert_eq!(k.futex(lock), Err(RETRY));
        assert_eq!(owner_word(&k), WAITERS | owner);
    }

    k.current = 0;
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
    assert_eq!(owner_word(&k), WAITERS | first_tid);
    k.current = later;
    assert_eq!(k.futex(lock), Err(RETRY));
    k.current = first;
    assert_eq!(k.futex(lock), Ok(0));
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
    assert_eq!(owner_word(&k), WAITERS | later_tid);
    k.current = later;
    assert_eq!(k.futex(lock), Ok(0));
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
    assert_eq!(owner_word(&k), 0);
}

#[test]
fn vanished_tid_in_userspace_owner_word_is_reported_as_esrch() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let owner = sibling(&mut k, USER + PAGE);
    k.current = owner;
    let tid = k.task().tid as u32;
    // A non-robust fast-path mutex can outlive the owning thread.
    k.copyout(USER, &tid.to_le_bytes()).unwrap();
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(RESUME));
    k.current = 0;
    assert_eq!(k.find_tid(tid as i32), None);
    assert_eq!(k.futex(args(LOCK_PI, 0)), Err(3)); // ESRCH
    assert_eq!(owner_word(&k) & TID_MASK, tid);
}

#[test]
fn absolute_pi_deadlines_use_realtime_for_pi_and_the_requested_clock_for_pi2() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let waiter = sibling(&mut k, USER + PAGE);
    // The test platform holds CLOCK_MONOTONIC at one second. A two-second
    // deadline starts in the future. Advance only CLOCK_REALTIME past it.
    let mut ts = [0; 16];
    ts[..8].copy_from_slice(&2i64.to_le_bytes());
    k.copyout(TIMESPEC, &ts).unwrap();
    for (op, realtime) in [
        (LOCK_PI, true),
        (LOCK_PI2 | REALTIME, true),
        (LOCK_PI2, false),
    ] {
        k.current = 0;
        k.realtime_offset = 0;
        assert_eq!(k.futex(args(LOCK_PI, 0)), Ok(0));
        k.current = waiter;
        let request = args(op, TIMESPEC);
        assert_eq!(k.futex(request), Err(RETRY));
        // Realtime is now 2.5 seconds, past the absolute deadline but
        // before the expiry of an incorrectly interpreted relative wait.
        k.realtime_offset = 1_500_000_000;
        if realtime {
            assert_eq!(k.futex(request), Err(110)); // ETIMEDOUT
            assert_eq!(owner_word(&k) & TID_MASK, k.tasks[0].tid as u32);
        } else {
            assert_eq!(k.futex(request), Err(RETRY));
        }
        k.current = 0;
        assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
        if !realtime {
            k.current = waiter;
            assert_eq!(k.futex(request), Ok(0));
            assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
        }
        assert_eq!(owner_word(&k), 0);
    }
}

#[test]
fn contended_pi2_with_elapsed_monotonic_deadline_times_out() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let waiter = sibling(&mut k, USER + PAGE);
    assert_eq!(k.futex(args(LOCK_PI2, 0)), Ok(0));
    k.current = waiter;
    let mut ts = [0; 16];
    ts[8..].copy_from_slice(&500_000_000i64.to_le_bytes());
    k.copyout(TIMESPEC, &ts).unwrap();
    let request = args(LOCK_PI2, TIMESPEC);
    let first = k.futex(request);
    let result = if first == Err(RETRY) {
        k.futex(request)
    } else {
        first
    };
    assert_eq!(result, Err(110));
    k.current = 0;
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
    assert_eq!(owner_word(&k), 0);
}

#[test]
fn donation_follows_a_chain_without_changing_base_nice_and_undoes_at_handoff() {
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let middle = sibling(&mut k, USER + PAGE);
    let fast = sibling(&mut k, USER + PAGE - 16);
    let mut other = args(LOCK_PI, 0);
    other[0] += 4;
    let set = |k: &mut Kernel<'_>, nice: usize| {
        assert_eq!(k.priority_call(true, [0, 0, nice, 0, 0, 0]), Ok(0));
    };
    set(&mut k, 15);
    assert_eq!(k.futex(args(LOCK_PI, 0)), Ok(0));
    k.current = middle;
    set(&mut k, 9);
    assert_eq!(k.futex(other), Ok(0));
    assert_eq!(k.futex(args(LOCK_PI, 0)), Err(RETRY));
    assert_eq!(super::inherited(&k.tasks)[0], 9);
    k.current = fast;
    assert_eq!(k.futex(other), Err(RETRY));
    let effective = super::inherited(&k.tasks);
    assert_eq!((effective[0], effective[middle]), (0, 0));
    k.current = 0;
    assert_eq!(k.futex(other), Err(35));
    let _ = crate::priority::propose(&mut k.tasks, &[false; crate::TASKS], 1);
    assert_eq!(k.task().priority.nice(), 15);
    assert_eq!(k.tasks[middle].priority.nice(), 9);
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
    let effective = super::inherited(&k.tasks);
    assert_eq!((effective[0], effective[middle]), (15, 0));
    k.current = middle;
    assert_eq!(k.futex(args(LOCK_PI, 0)), Ok(0));
    other[1] = UNLOCK_PI | PRIVATE;
    assert_eq!(k.futex(other), Ok(0));
    assert_eq!(super::inherited(&k.tasks)[middle], 9);
}

#[test]
fn robust_owner_death_hands_the_existing_waiter_a_recoverable_lock() {
    const HEAD: usize = USER + 32;
    const ENTRY: usize = USER + 64;
    const DIED: u32 = 1 << 30;
    let mut ram = [0; PAGE];
    let mut k = kernel(&mut ram);
    let owner = sibling(&mut k, USER + PAGE);
    let next = k.task().tid as u32;
    k.current = owner;
    k.copyout(HEAD, &(ENTRY | 1).to_le_bytes()).unwrap();
    k.copyout(HEAD + 8, &(USER.wrapping_sub(ENTRY)).to_le_bytes())
        .unwrap();
    k.copyout(ENTRY, &HEAD.to_le_bytes()).unwrap();
    assert_eq!(k.set_robust_list(HEAD, 24), Ok(0));
    assert_eq!(k.futex(args(LOCK_PI, 0)), Ok(0));
    k.current = 0;
    assert_eq!(k.futex(args(LOCK_PI, 0)), Err(RETRY));
    k.current = owner;
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(RESUME));
    k.current = 0;
    assert_eq!(owner_word(&k), WAITERS | DIED | next);
    // Completion belongs to this waiter even if the registers changed.
    assert_eq!(k.futex([0; 6]), Ok(0));
    assert_eq!(k.futex(args(UNLOCK_PI, 0)), Ok(0));
    assert_eq!(owner_word(&k), 0);
}
