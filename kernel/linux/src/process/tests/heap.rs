//! Exercise the actual Linux syscall adapters with a page-aligned heap.
use super::*;
use keruba_linux::layout::PAGE;

const BASE: usize = 0x0300_0000;
const PRIVATE_FIXED: usize = 0x32;
const NOREPLACE: usize = 0x10_0022;

fn heap(arena: &mut [u8]) -> Kernel<'_> {
    let mut k = kernel(arena);
    let key = k.task().mm;
    let space = k.spaces[key].space.take().unwrap();
    k.spaces[key] = crate::vm::Vm::new(space, BASE);
    assert_eq!(brk(&mut k, BASE + 2 * PAGE + 1), BASE + 2 * PAGE + 1);
    for i in 0..3 {
        k.copyout(BASE + i * PAGE, &((i + 1) as i32).to_le_bytes())
            .unwrap();
    }
    k
}

fn brk(k: &mut Kernel<'_>, end: usize) -> usize {
    syscall(k, (214, 12), [end, 0, 0, 0, 0, 0]).unwrap()
}

fn fixed(k: &mut Kernel<'_>, start: usize, len: usize, perm: usize, flags: usize) -> Result<usize> {
    syscall(k, (222, 9), [start, len, perm, flags, usize::MAX, 0])
}

fn unmap(k: &mut Kernel<'_>, start: usize, len: usize) -> Result<usize> {
    syscall(k, (215, 11), [start, len, 0, 0, 0, 0])
}

fn reveal(k: &mut Kernel<'_>, start: usize) {
    assert_eq!(syscall(k, (226, 10), [start, PAGE, 3, 0, 0, 0]), Ok(0));
}

fn finish(mut k: Kernel<'_>) {
    k.drain_tasks();
    k.memory.assert_drained();
    k.fs.assert_drained();
}

#[test]
fn replacing_with_a_guard_scrubs_contents_and_preserves_adjacent_pages() {
    let mut arena = [0; PAGE];
    let mut k = heap(&mut arena);
    let initial = k.memory.user_pool_bytes();
    let mid = BASE + PAGE;
    k.copyout(mid, &[0x5a; PAGE]).unwrap();
    assert_eq!(fixed(&mut k, mid, 1, 0, PRIVATE_FIXED), Ok(mid));
    assert_eq!(k.copyin(mid, &mut [0]), Err(14));
    assert_eq!(k.copyout(mid + PAGE - 1, b"x"), Err(14));
    assert_eq!(word(&k, BASE), 1);
    assert_eq!(word(&k, mid + PAGE), 3);
    assert_eq!(brk(&mut k, 0), BASE + 2 * PAGE + 1);
    reveal(&mut k, mid);
    let mut page = [1; PAGE];
    k.copyin(mid, &mut page).unwrap();
    assert_eq!(page, [0; PAGE]);
    assert_eq!(k.memory.user_pool_bytes(), initial);
    finish(k);
}

#[test]
fn heap_mapping_changes_reach_siblings_but_leave_the_fork_snapshot_alone() {
    let mut arena = [0; PAGE];
    let mut k = heap(&mut arena);
    assert_eq!(fork(&mut k), Ok(2));
    assert_eq!(spawn(&mut k), Ok(3));
    switch_to(&mut k, 2);
    assert_eq!(fixed(&mut k, BASE, PAGE, 0, PRIVATE_FIXED), Ok(BASE));
    switch_to(&mut k, 0);
    assert_eq!(k.copyin(BASE, &mut [0]), Err(14));
    switch_to(&mut k, 1);
    assert_eq!(word(&k, BASE), 1);
    k.copyout(BASE, &9i32.to_le_bytes()).unwrap();
    switch_to(&mut k, 0);
    reveal(&mut k, BASE);
    assert_eq!(word(&k, BASE), 0);
    switch_to(&mut k, 2);
    k.copyout(BASE, &42i32.to_le_bytes()).unwrap();
    k.exit_thread(0);
    switch_to(&mut k, 0);
    assert_eq!(word(&k, BASE), 42);
    switch_to(&mut k, 1);
    assert_eq!(word(&k, BASE), 9);
    k.exit_current(0);
    switch_to(&mut k, 0);
    finish(k);
}

#[test]
fn occupied_heap_and_crossing_ranges_fail_without_changing_any_page() {
    let mut arena = [0; PAGE];
    let mut k = heap(&mut arena);
    let last = BASE + 2 * PAGE;
    assert_eq!(fixed(&mut k, BASE, 1, 3, NOREPLACE), Err(17));
    assert_eq!(fixed(&mut k, BASE, PAGE, 3, 0x31), Err(12));
    assert_eq!(fixed(&mut k, BASE, PAGE, 5, PRIVATE_FIXED), Err(13));
    for (start, len, errno) in [
        (BASE - PAGE, PAGE * 2, 12),
        (BASE + 1, PAGE, 22),
        (BASE, 0, 22),
        (last, PAGE + 1, 12),
        (last + PAGE, PAGE, 12),
        (BASE, usize::MAX, 12),
        (usize::MAX - PAGE + 1, PAGE, 12),
    ] {
        assert_eq!(fixed(&mut k, start, len, 0, PRIVATE_FIXED), Err(errno));
        assert_eq!(unmap(&mut k, start, len), Err(errno));
    }
    assert_eq!(
        [word(&k, BASE), word(&k, BASE + PAGE), word(&k, last)],
        [1, 2, 3]
    );
    finish(k);
}

#[test]
fn the_last_partial_heap_page_can_be_unmapped_replaced_and_regrown() {
    let mut arena = [0; PAGE];
    let mut k = heap(&mut arena);
    let last = BASE + 2 * PAGE;
    let (total, free) = k.memory.user_pool_bytes();
    assert_eq!(unmap(&mut k, last, PAGE), Ok(0));
    assert_eq!(unmap(&mut k, last, 1), Ok(0));
    assert_eq!(k.memory.user_pool_bytes(), (total, free + PAGE as u64));
    assert_eq!(brk(&mut k, 0), last + 1);
    assert_eq!(fixed(&mut k, last, PAGE, 3, NOREPLACE), Ok(last));
    assert_eq!(word(&k, last), 0);
    k.copyout(last, b"data").unwrap();
    assert_eq!(brk(&mut k, last), last);
    assert_eq!(fixed(&mut k, last, 1, 3, PRIVATE_FIXED), Err(12));
    assert_eq!(brk(&mut k, last + 1), last + 1);
    assert_eq!(word(&k, last), 0);
    assert_eq!(k.memory.user_pool_bytes(), (total, free));
    finish(k);
}
