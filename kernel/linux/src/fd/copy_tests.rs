use super::*;

fn install(files: &mut Files, fds: &mut Fds) -> usize {
    let fd = files
        .install(fds, FileLimit::INITIAL, Target::Console, 2, false)
        .unwrap();
    fds.entries[fd as usize].unwrap().ofd
}

#[cfg(feature = "xavier-gpu")]
#[test]
fn gpu_clients_can_keep_distinct_allocations_open_across_fork() {
    let mut files = Files::new();
    let mut fds = Fds::new();
    assert_eq!((MAX_FDS, MAX_OFD), (256, 1024));
    for id in 0..160 {
        assert_eq!(install(&mut files, &mut fds), id);
    }
    let copy = files.fork(&fds).unwrap();
    for id in 0..160 {
        assert_eq!(copy.entries[id].unwrap().ofd, id);
        assert_eq!(files.ofds[id].unwrap().refs, 2);
    }
}

#[test]
fn every_alias_contributes_once_and_no_lock_identity_transfers() {
    let mut files = Files::new();
    let mut fds = Fds::new();
    fds.bind_record_owner((3, 7));
    let i = install(&mut files, &mut fds);
    let j = install(&mut files, &mut fds);
    let fd = files
        .dup_min(&mut fds, FileLimit::INITIAL, 0, MAX_FDS as i32 - 1, true)
        .unwrap();
    assert_eq!(fd as usize, MAX_FDS - 1);
    files.ofds[i].as_mut().unwrap().offset = 91;
    let child = files.fork(&fds).unwrap();
    assert_eq!(files.ofds[i].unwrap().refs, 4);
    assert_eq!(files.ofds[j].unwrap().refs, 2);
    assert_eq!(files.ofds[i].unwrap().offset, 91);
    assert!(fds.record_owner_is((3, 7)));
    assert_eq!(child.record_owner, None);
    for (parent, copy) in fds.entries.iter().zip(child.entries.iter()) {
        assert_eq!(
            parent.map(|d| (d.ofd, d.cloexec)),
            copy.map(|d| (d.ofd, d.cloexec))
        );
    }
}

#[test]
fn late_missing_or_unowned_description_cannot_retain_earlier_entries() {
    let mut files = Files::new();
    let mut fds = Fds::new();
    let i = install(&mut files, &mut fds);
    let j = install(&mut files, &mut fds);
    assert!(i < j);
    files.ofds[j].as_mut().unwrap().refs = 0;
    assert_eq!(files.fork(&fds).err(), Some(EBADF));
    assert_eq!(files.ofds[i].unwrap().refs, 1);
    assert_eq!(files.ofds[j].unwrap().refs, 0);
    files.ofds[j] = None;
    assert_eq!(files.fork(&fds).err(), Some(EBADF));
    fds.entries[1].as_mut().unwrap().ofd = MAX_OFD;
    assert_eq!(files.fork(&fds).err(), Some(EBADF));
    assert_eq!(files.ofds[i].unwrap().refs, 1);
}

#[test]
fn duplicate_overflow_is_atomic_and_the_last_increment_fits() {
    let mut files = Files::new();
    let mut fds = Fds::new();
    let i = install(&mut files, &mut fds);
    let j = install(&mut files, &mut fds);
    files.dup(&mut fds, FileLimit::INITIAL, 1).unwrap();
    files.ofds[j].as_mut().unwrap().refs = u32::MAX - 1;
    assert_eq!(files.fork(&fds).err(), Some(ENFILE));
    assert_eq!(files.ofds[i].unwrap().refs, 1);
    assert_eq!(files.ofds[j].unwrap().refs, u32::MAX - 1);
    files.ofds[j].as_mut().unwrap().refs = u32::MAX - 2;
    files.fork(&fds).unwrap();
    assert_eq!(files.ofds[i].unwrap().refs, 2);
    assert_eq!(files.ofds[j].unwrap().refs, u32::MAX);
}

#[test]
fn the_widest_table_can_alias_one_description() {
    let mut files = Files::new();
    let mut fds = Fds::new();
    let i = install(&mut files, &mut fds);
    let descriptor = fds.entries[0];
    fds.entries.fill(descriptor);
    files.ofds[i].as_mut().unwrap().refs = MAX_FDS as u32;
    let child = files.fork(&fds).unwrap();
    assert!(child.entries.iter().all(|d| d.unwrap().ofd == i));
    assert_eq!(files.ofds[i].unwrap().refs, 2 * MAX_FDS as u32);
}

#[test]
fn cancelling_one_of_two_preparations_releases_only_its_own_aliases() {
    let mut files = Files::new();
    let mut parent = Fds::new();
    parent.bind_record_owner((4, 6));
    let i = install(&mut files, &mut parent);
    let j = install(&mut files, &mut parent);
    files.dup(&mut parent, FileLimit::INITIAL, 0).unwrap();
    let one = files.prepare_fork(&parent).unwrap();
    let two = files.prepare_fork(&parent).unwrap();
    assert_eq!(files.ofds[i].unwrap().refs, 6);
    files.cancel_fork(one);
    assert_eq!(files.ofds[i].unwrap().refs, 4);
    assert_eq!(files.ofds[j].unwrap().refs, 2);
    files.cancel_fork(two);
    assert_eq!(files.ofds[i].unwrap().refs, 2);
    assert_eq!(files.ofds[j].unwrap().refs, 1);
    assert!(parent.record_owner_is((4, 6)));
}

#[test]
fn cancellation_refuses_bound_or_stale_input_before_changing_a_single_count() {
    let mut files = Files::new();
    let mut parent = Fds::new();
    let i = install(&mut files, &mut parent);
    let j = install(&mut files, &mut parent);
    let mut copy = files.fork(&parent).unwrap();
    copy.bind_record_owner((3, 7));
    assert!(!cancel_table(&copy, &mut files.ofds));
    assert_eq!(files.ofds[i].unwrap().refs, 2);
    copy.record_owner = None;
    files.ofds[j].as_mut().unwrap().refs = 1;
    assert!(!cancel_table(&copy, &mut files.ofds));
    assert_eq!(files.ofds[i].unwrap().refs, 2);
    assert_eq!(files.ofds[j].unwrap().refs, 1);
    files.ofds[j] = None;
    assert!(!cancel_table(&copy, &mut files.ofds));
    assert_eq!(files.ofds[i].unwrap().refs, 2);
}

#[test]
fn publication_preserves_the_prepared_counts_and_flags() {
    let mut files = Files::new();
    let mut parent = Fds::new();
    let i = install(&mut files, &mut parent);
    files
        .dup_min(&mut parent, FileLimit::INITIAL, 0, 3, true)
        .unwrap();
    let pending = files.prepare_fork(&parent).unwrap();
    let mut child = pending.into_table();
    child.bind_record_owner((6, 99));
    assert!(child.record_owner_is((6, 99)));
    assert_eq!(files.getfd(&child, 3), Ok(FD_CLOEXEC));
    assert_eq!(files.ofds[i].unwrap().refs, 4);
}
