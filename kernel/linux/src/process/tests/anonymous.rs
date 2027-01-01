//! A private wait is local to an address space. A process-shared wait
//! follows the inherited backing page even when another process reuses
//! its original virtual address.
use super::*;
use keruba_linux::layout::PAGE;

fn map(k: &mut Kernel<'_>) -> Result<usize> {
    syscall(k, (222, 9), [0, PAGE, 3, 0x21, usize::MAX, 0])
}

#[test]
fn a_shared_wait_matches_the_inherited_page_and_byte_only() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let addr = map(&mut k).unwrap();
    assert_eq!(word(&k, addr), 0);
    k.copyout(addr, &41u32.to_le_bytes()).unwrap();
    assert_eq!(fork(&mut k), Ok(2));
    assert_eq!(fork(&mut k), Ok(3));
    let wait = [addr, 0, 41, 0, 0, 0];
    let wake = [addr, 1, 1, 0, 0, 0];
    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (98, 202), wait), Err(RETRY));
    switch_to(&mut k, 0);
    // Neither a private wake nor a different byte is the same key.
    assert_eq!(syscall(&mut k, (98, 202), [addr, 129, 1, 0, 0, 0]), Ok(0));
    assert_eq!(syscall(&mut k, (98, 202), [addr + 4, 1, 1, 0, 0, 0]), Ok(0));
    assert_eq!(syscall(&mut k, (215, 11), [addr, PAGE, 0, 0, 0, 0]), Ok(0));
    assert_eq!(
        syscall(&mut k, (222, 9), [addr, PAGE, 3, 0x31, usize::MAX, 0]),
        Ok(addr)
    );
    assert_eq!(word(&k, addr), 0);
    assert_eq!(syscall(&mut k, (98, 202), wake), Ok(0));
    switch_to(&mut k, 2);
    assert_eq!(word(&k, addr), 41);
    k.copyout(addr, &42u32.to_le_bytes()).unwrap();
    assert_eq!(syscall(&mut k, (98, 202), wake), Ok(1));
    assert_eq!(syscall(&mut k, (98, 202), wake), Ok(0));
    k.exit_current(0);
    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (98, 202), wait), Ok(0));
    assert_eq!(word(&k, addr), 42);
    k.exit_current(0);
    switch_to(&mut k, 0);
    assert_eq!(word(&k, addr), 0);
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    assert_eq!(wait4(&mut k, 3, USER, 0), Ok(3));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn exiting_waiter_is_removed_before_anonymous_backing_and_task_slots_are_reused() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let addr = map(&mut k).unwrap();
    let old_key = k.memory.shared_word(k.space(), addr).unwrap();
    let wait = [addr, 0, 0, 0, 0, 0];
    let wake = [addr, 1, 1, 0, 0, 0];

    assert_eq!(fork(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (98, 202), wait), Err(RETRY));
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(RESUME));
    switch_to(&mut k, 0);
    assert_eq!(syscall(&mut k, (98, 202), wake), Ok(0));
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    assert_eq!(syscall(&mut k, (215, 11), [addr, PAGE, 0, 0, 0, 0]), Ok(0));

    // Filling the pool requires reclaiming the exited child's backing page.
    let len = keruba_linux::layout::SHARED.len();
    assert_eq!(
        syscall(&mut k, (222, 9), [addr, len, 3, 0x31, usize::MAX, 0]),
        Ok(addr)
    );
    assert!(k.memory.shared_word(k.space(), addr).unwrap() != old_key);
    assert_eq!(syscall(&mut k, (98, 202), wake), Ok(0));

    assert_eq!(fork(&mut k), Ok(3));
    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (98, 202), wait), Err(RETRY));
    switch_to(&mut k, 0);
    assert_eq!(syscall(&mut k, (98, 202), wake), Ok(1));
    assert_eq!(syscall(&mut k, (98, 202), wake), Ok(0));
    switch_to(&mut k, 1);
    assert_eq!(syscall(&mut k, (98, 202), wait), Ok(0));
    assert_eq!(syscall(&mut k, (93, 60), [0; 6]), Err(RESUME));
    switch_to(&mut k, 0);
    assert_eq!(wait4(&mut k, 3, USER, 0), Ok(3));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn small_root_accepts_anonymous_sharing_and_keeps_file_sharing_unsupported() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let mmap = |k: &mut Kernel<'_>, bytes, prot, flags| {
        syscall(k, (222, 9), [0, bytes, prot, flags, usize::MAX, 0])
    };
    assert_eq!(mmap(&mut k, PAGE, 3, 1), Err(95));
    assert_eq!(mmap(&mut k, PAGE, 5, 0x21), Err(13));
    let len = keruba_linux::layout::SHARED.len();
    assert_eq!(len, 512 * PAGE);
    assert_eq!(mmap(&mut k, len + PAGE, 3, 0x21), Err(12));
    let addr = mmap(&mut k, len, 3, 0x21).unwrap();
    k.copyout(addr + len - 4, &127u32.to_le_bytes()).unwrap();
    assert_eq!(map(&mut k), Err(12));
    assert_eq!(word(&k, addr + len - 4), 127);
    assert_eq!(syscall(&mut k, (215, 11), [addr, len, 0, 0, 0, 0]), Ok(0));
    let fresh = mmap(&mut k, len, 3, 0x21).unwrap();
    assert_eq!(word(&k, fresh + len - 4), 0);
    k.drain_tasks();
    k.memory.assert_drained();
}

#[test]
fn clear_tid_checks_the_count_before_consuming_the_address_or_waking_a_joiner() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    assert_eq!(spawn(&mut k), Ok(2));
    k.copyout(CTID, &2i32.to_le_bytes()).unwrap();
    let wait = [CTID, 0, 2, 0, 0, 0];
    assert_eq!(k.futex(wait), Err(RETRY));
    switch_to(&mut k, 1);
    let extra = k.spaces.share(k.task().mm);
    assert!(catch_unwind(AssertUnwindSafe(|| k.clear_child_tid(1))).is_err());
    assert_eq!(k.task().clear_tid, CTID);
    assert_eq!(word(&k, CTID), 2);
    assert!(k.spaces.release(extra).is_none());
    switch_to(&mut k, 0);
    assert_eq!(k.futex(wait), Err(RETRY));
    switch_to(&mut k, 1);
    assert_eq!(k.process_call(93, [0; 6]), Err(RESUME));
    switch_to(&mut k, 0);
    assert_eq!(word(&k, CTID), 0);
    assert_eq!(k.futex(wait), Ok(0));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn clear_tid_keeps_a_shared_word_and_waiter_when_the_child_owns_its_vm_alone() {
    for exec in [false, true] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        install_next_image(&mut k);
        let addr = map(&mut k).unwrap();
        k.copyout(addr, &77i32.to_le_bytes()).unwrap();
        assert_eq!(fork(&mut k), Ok(2));
        let wait = [addr, 0, 77, 0, 0, 0];
        assert_eq!(k.futex(wait), Err(RETRY));
        switch_to(&mut k, 1);
        assert_eq!(k.spaces.refs(k.task().mm), 1);
        assert_eq!(syscall(&mut k, (96, 218), [addr, 0, 0, 0, 0, 0]), Ok(2));
        if exec {
            k.copyout(USER, b"/next\0").unwrap();
            assert_eq!(
                syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
                Err(RESUME)
            );
            assert_eq!(k.task().clear_tid, 0);
        }
        k.exit_current(74 << 8);
        switch_to(&mut k, 0);
        assert_eq!(word(&k, addr), 77);
        assert_eq!(k.futex(wait), Err(RETRY));
        assert!(crate::futex::cancel(&mut k.task_mut().pending.futex));
        assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
        assert_eq!(word(&k, USER), 74 << 8);
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }
}

#[test]
fn clear_tid_counts_vm_owners_when_the_leader_leaves_before_the_worker() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let addr = map(&mut k).unwrap();
    assert_eq!(fork(&mut k), Ok(2));
    switch_to(&mut k, 1);
    assert_eq!(spawn(&mut k), Ok(3));
    for (slot, tid) in [(1, 2i32), (2, 3)] {
        switch_to(&mut k, slot);
        let p = addr + (slot - 1) * 4;
        assert_eq!(
            syscall(&mut k, (96, 218), [p, 0, 0, 0, 0, 0]),
            Ok(tid as usize)
        );
        k.copyout(p, &tid.to_le_bytes()).unwrap();
    }
    switch_to(&mut k, 1);
    k.exit_thread(0);
    switch_to(&mut k, 2);
    assert_eq!(word(&k, addr), 0);
    assert_eq!(word(&k, addr + 4), 3);
    assert_eq!(k.spaces.refs(k.task().mm), 1);
    k.exit_thread(0);
    switch_to(&mut k, 0);
    assert_eq!(word(&k, addr + 4), 3);
    assert_eq!(wait4(&mut k, 2, USER, 0), Ok(2));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn clear_tid_reaches_a_vfork_parent_on_exit_or_exec_across_thread_groups() {
    for exec in [false, true] {
        let mut arena = [0; 4096];
        let mut k = kernel(&mut arena);
        install_next_image(&mut k);
        k.copyout(CTID, &99i32.to_le_bytes()).unwrap();
        assert_eq!(
            syscall(&mut k, (220, 58), [VM | VFORK | 17, 0, 0, 0, 0, 0]),
            Ok(2)
        );
        switch_to(&mut k, 1);
        assert!(k.process().members.sole(1));
        assert_eq!(k.spaces.refs(k.task().mm), 2);
        assert_eq!(syscall(&mut k, (96, 218), [CTID, 0, 0, 0, 0, 0]), Ok(2));
        if exec {
            k.copyout(USER, b"/next\0").unwrap();
            assert_eq!(
                syscall(&mut k, (221, 59), [USER, 0, 0, 0, 0, 0]),
                Err(RESUME)
            );
            assert_eq!(k.task().clear_tid, 0);
        } else {
            k.exit_current(0);
        }
        switch_to(&mut k, 0);
        assert_eq!(k.task().state, State::Live);
        assert_eq!(k.spaces.refs(k.task().mm), 1);
        assert_eq!(word(&k, CTID), 0);
        k.drain_tasks();
        k.memory.assert_drained();
        k.fs.assert_drained();
    }
}

#[test]
fn clear_tid_wakes_one_waiter_on_a_read_only_shared_mapping_without_writing() {
    let mut arena = [0; 4096];
    let mut k = kernel(&mut arena);
    let addr = map(&mut k).unwrap();
    k.copyout(addr, &77i32.to_le_bytes()).unwrap();
    assert_eq!(syscall(&mut k, (226, 10), [addr, PAGE, 1, 0, 0, 0]), Ok(0));
    assert_eq!(spawn(&mut k), Ok(2));
    assert_eq!(spawn(&mut k), Ok(3));
    assert_eq!(spawn(&mut k), Ok(4));
    let shared = [addr, 0, 77, 0, 0, 0];
    let private = [addr, 128, 77, 0, 0, 0];
    assert_eq!(k.futex(private), Err(RETRY));
    for slot in [1, 2] {
        switch_to(&mut k, slot);
        assert_eq!(k.futex(shared), Err(RETRY));
    }
    switch_to(&mut k, 3);
    assert_eq!(syscall(&mut k, (96, 218), [addr, 0, 0, 0, 0, 0]), Ok(4));
    k.exit_thread(0);
    switch_to(&mut k, 0);
    assert_eq!(word(&k, addr), 77);
    assert_eq!(k.futex(private), Err(RETRY));
    switch_to(&mut k, 1);
    assert_eq!(k.futex(shared), Ok(0));
    switch_to(&mut k, 2);
    assert_eq!(k.futex(shared), Err(RETRY));
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}
