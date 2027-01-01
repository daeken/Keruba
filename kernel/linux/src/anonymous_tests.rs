use super::*;
use crate::memory::{BAD_ADDRESS, test_bank};

const VA: usize = crate::vm::START + 0x0800_0000;

#[test]
fn futex_identity_survives_aliasing_but_not_recycling_an_anonymous_page() {
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.map_shared_anonymous(&mut s, VA..VA + PAGE, Perm::Write, false)
        .unwrap();
    let first = m.shared_word(&s, VA + 4).unwrap();
    let other = m.duplicate(&s).unwrap();
    assert!(m.shared_word(&other, VA + 4) == Some(first));
    assert!(m.shared_word(&s, VA + 8) != Some(first));
    m.destroy(other);
    m.unmap(&mut s, VA, VA + PAGE).unwrap();
    m.map_shared_anonymous(&mut s, VA..VA + PAGE, Perm::Write, false)
        .unwrap();
    assert!(m.shared_word(&s, VA + 4).unwrap() != first);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn anonymous_shared_pages_survive_fork_and_scrub_on_last_unmap() {
    let mut m = test_bank();
    let mut parent = m.space().unwrap();
    m.activate(&parent);
    let pool = m.user_pool_bytes();
    m.map_shared_anonymous(&mut parent, VA..VA + 2 * PAGE, Perm::Write, false)
        .unwrap();
    let other = VA + 2 * PAGE;
    m.map_shared_anonymous(&mut parent, other..other + PAGE, Perm::Write, false)
        .unwrap();
    m.write(&parent, VA, b"one").unwrap();
    let mut data = [1; 3];
    m.read(&parent, other, &mut data).unwrap();
    assert_eq!(data, [0; 3]);
    let mut child = m.duplicate(&parent).unwrap();
    assert_eq!(m.user_pool_bytes(), pool);
    assert_eq!(m.shared.used, 3);
    assert_eq!(m.shared.write_reserved, 0);
    m.activate(&child);
    m.read(&child, VA, &mut data).unwrap();
    assert_eq!(&data, b"one");
    m.write(&child, VA, b"two").unwrap();
    // Protections are per-address-space even when the bytes are shared.
    m.protect(&mut child, VA, VA + PAGE, Perm::Read).unwrap();
    assert_eq!(m.write(&child, VA, b"bad"), Err(BAD_ADDRESS));
    m.activate(&parent);
    m.read(&parent, VA, &mut data).unwrap();
    assert_eq!(&data, b"two");
    m.write(&parent, VA, b"new").unwrap();
    m.unmap(&mut parent, VA, VA + PAGE).unwrap();
    m.destroy(parent);
    assert_eq!(m.shared.used, 3);
    m.activate(&child);
    m.read(&child, VA, &mut data).unwrap();
    assert_eq!(&data, b"new");
    let slot = m.alias(&child, VA).unwrap().index();
    m.unmap(&mut child, VA, VA + PAGE).unwrap();
    assert_eq!(m.shared.used, 2);
    assert!(!m.shared.pending);
    let mut raw = [0xff; PAGE];
    m.mmu.load_cache(slot, &mut raw);
    assert_eq!(raw, [0; PAGE]);
    m.map_shared_anonymous(&mut child, VA..VA + PAGE, Perm::None, false)
        .unwrap();
    assert_eq!(m.alias(&child, VA).unwrap().index(), slot);
    m.protect(&mut child, VA, VA + PAGE, Perm::Write).unwrap();
    m.read(&child, VA, &mut data).unwrap();
    assert_eq!(data, [0; 3]);
    m.destroy(child);
    m.assert_drained();
}

#[test]
fn shared_anonymous_fixed_replacement_preflights_capacity_and_permissions() {
    let mut m = test_bank();
    let mut s = m.space().unwrap();
    m.activate(&s);
    let one = VA..VA + PAGE;
    m.map_shared_anonymous(&mut s, one.clone(), Perm::Write, false)
        .unwrap();
    m.write(&s, VA, b"old").unwrap();
    assert_eq!(
        m.map_shared_anonymous(&mut s, one.clone(), Perm::Read, false),
        Err(17)
    );
    assert_eq!(
        m.map_shared_anonymous(&mut s, one.clone(), Perm::Execute, true),
        Err(13)
    );
    let full = VA..VA + m.shared.capacity() * PAGE;
    assert_eq!(
        m.map_shared_anonymous(&mut s, full, Perm::Write, true),
        Err(NO_MEMORY)
    );
    let mut data = [0; 3];
    m.read(&s, VA, &mut data).unwrap();
    assert_eq!(&data, b"old");
    m.map_shared_anonymous(&mut s, one, Perm::Read, true)
        .unwrap();
    assert_eq!(m.shared.used, 1);
    m.read(&s, VA, &mut data).unwrap();
    assert_eq!(data, [0; 3]);
    m.destroy(s);
    m.assert_drained();
}

#[test]
fn sparse_and_shared_pages_reject_partial_permission_changes_and_replace_cleanly() {
    let mut m = test_bank();
    let mut space = m.space().unwrap();
    m.activate(&space);
    let next = VA + PAGE;
    let end = next + PAGE;
    m.map_anonymous(&mut space, VA..end, Perm::None, false)
        .unwrap();
    m.map_shared_anonymous(&mut space, VA..next, Perm::Write, true)
        .unwrap();
    assert_eq!(space.pages().mapped, 2);
    assert_eq!(space.pages().resident, 1);
    assert_eq!(space.sparse, 1);
    m.write(&space, VA, b"A").unwrap();
    m.serial = u64::MAX - 1;
    assert_eq!(m.protect(&mut space, VA, end, Perm::Read), Err(NO_MEMORY));
    m.write(&space, VA, b"B").unwrap();
    assert_eq!(m.check(&space, next, 1, false), Err(BAD_ADDRESS));
    m.map_anonymous(&mut space, VA..end, Perm::None, true)
        .unwrap();
    assert_eq!(space.pages().resident, 0);
    assert_eq!(space.sparse, 2);
    assert_eq!(
        m.file_fault(&space, VA, false, false),
        Some(crate::memory::FileFault::Permission)
    );
    m.destroy(space);
    m.assert_drained();
}
