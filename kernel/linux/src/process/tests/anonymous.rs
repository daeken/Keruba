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
