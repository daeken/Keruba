use super::*;
use crate::{
    fd::{DupTo, FileLimit, LOCK_NB, O_CLOEXEC},
    vfs::{OpenOptions, ROOT, Vfs},
};

fn bytes(start: i64, length: i64) -> FileRange {
    FileRange::from_relative(0, start, length).unwrap()
}

fn owner(slot: usize) -> Fds {
    let mut fds = Fds::new();
    fds.bind_record_owner((slot, 1));
    fds
}

fn file(files: &mut Files, fs: &mut Vfs<'_>, fds: &mut Fds, path: &[u8], flags: u32) -> i32 {
    let node = fs
        .open(
            ROOT,
            path,
            OpenOptions {
                read: true,
                write: true,
                create: true,
                mode: 0o600,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    files
        .install(
            fds,
            FileLimit::INITIAL,
            Target::File(node),
            flags,
            flags & O_CLOEXEC != 0,
        )
        .unwrap()
}

#[test]
fn relative_ranges_check_negative_lengths_infinity_and_overflow() {
    let reverse = FileRange::from_relative(30, -10, -6).unwrap();
    assert_eq!((reverse.start(), reverse.length()), (14, 6));
    let whole = FileRange::from_relative(10, -3, 0).unwrap();
    assert_eq!((whole.start(), whole.length(), whole.end), (7, 0, EOF));
    assert_eq!(FileRange::from_relative(0, -1, 5), Err(EINVAL));
    assert_eq!(FileRange::from_relative(0, 3, -4), Err(EINVAL));
    assert_eq!(
        FileRange::from_relative(0, i64::MAX, 1),
        Ok(bytes(i64::MAX, 0))
    );
    assert_eq!(FileRange::from_relative(0, i64::MAX, 2), Err(EOVERFLOW));
    assert_eq!(FileRange::from_relative(EOF, 0, 1), Err(EOVERFLOW));
}

#[test]
fn separate_processes_share_reads_and_report_an_exact_write_conflict() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let mut files = Files::new();
    let (mut a, mut b, mut c) = (owner(101), owner(102), owner(103));
    let ra = file(&mut files, &mut fs, &mut a, b"lock", 2);
    let rb = file(&mut files, &mut fs, &mut b, b"lock", 0);
    let wc = file(&mut files, &mut fs, &mut c, b"lock", 1);
    files
        .set_record_lock(&a, 101, ra, Some(RecordKind::Read), bytes(8, 12))
        .unwrap();
    files
        .set_record_lock(&b, 102, rb, Some(RecordKind::Read), bytes(12, 12))
        .unwrap();
    assert_eq!(
        files.get_record_lock(&c, wc, RecordKind::Read, bytes(0, 0)),
        Ok(None)
    );
    let conflict = files
        .get_record_lock(&c, wc, RecordKind::Write, bytes(5, 24))
        .unwrap()
        .unwrap();
    assert_eq!(
        (conflict.pid, conflict.kind, conflict.range),
        (101, RecordKind::Read, bytes(8, 12))
    );
    assert_eq!(
        files.set_record_lock(&c, 103, wc, Some(RecordKind::Write), bytes(5, 24)),
        Err(EAGAIN)
    );
    assert_eq!(
        files.set_record_lock(&b, 102, rb, Some(RecordKind::Write), bytes(120, 1)),
        Err(EBADF)
    );
    assert_eq!(
        files.set_record_lock(&c, 103, wc, Some(RecordKind::Read), bytes(120, 1)),
        Err(EBADF)
    );
    files.flock(&c, wc, 2 | LOCK_NB).unwrap();
    files.close(&mut a, ra, &mut fs, |_| {}).unwrap();
    files.close(&mut b, rb, &mut fs, |_| {}).unwrap();
    files
        .set_record_lock(&c, 103, wc, Some(RecordKind::Write), bytes(5, 24))
        .unwrap();
    assert_eq!(
        files.get_record_lock(&c, wc, RecordKind::Write, bytes(5, 24)),
        Ok(None)
    );
}

#[test]
fn changing_a_lock_splits_and_coalesces_ranges_without_touching_other_owners() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let mut files = Files::new();
    let (mut a, mut b) = (owner(2), owner(3));
    let left = file(&mut files, &mut fs, &mut a, b"lock", 2);
    let right = file(&mut files, &mut fs, &mut b, b"lock", 2);
    files
        .set_record_lock(&a, 2, left, Some(RecordKind::Write), bytes(10, 20))
        .unwrap();
    files
        .set_record_lock(&a, 2, left, None, bytes(16, 4))
        .unwrap();
    let conflict = |files: &Files, kind, range| {
        files
            .get_record_lock(&b, right, kind, range)
            .unwrap()
            .map(|lock| (lock.kind, lock.range))
    };
    assert_eq!(conflict(&files, RecordKind::Write, bytes(16, 4)), None);
    assert_eq!(
        conflict(&files, RecordKind::Read, bytes(10, 1)),
        Some((RecordKind::Write, bytes(10, 6)))
    );
    assert_eq!(
        conflict(&files, RecordKind::Read, bytes(20, 1)),
        Some((RecordKind::Write, bytes(20, 10)))
    );
    files
        .set_record_lock(&a, 2, left, Some(RecordKind::Write), bytes(16, 4))
        .unwrap();
    assert_eq!(
        conflict(&files, RecordKind::Read, bytes(21, 1)),
        Some((RecordKind::Write, bytes(10, 20)))
    );
    files
        .set_record_lock(&a, 2, left, Some(RecordKind::Read), bytes(15, 10))
        .unwrap();
    files
        .set_record_lock(&b, 3, right, Some(RecordKind::Read), bytes(18, 4))
        .unwrap();
    files
        .set_record_lock(&a, 2, left, None, bytes(0, 0))
        .unwrap();
    assert_eq!(
        files
            .get_record_lock(&a, left, RecordKind::Write, bytes(0, 0))
            .unwrap()
            .unwrap()
            .pid,
        3
    );
}

#[test]
fn close_fork_replacement_and_cloexec_follow_process_inode_ownership() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let mut files = Files::new();
    let mut parent = owner(1);
    let lock = file(&mut files, &mut fs, &mut parent, b"lock", 2);
    let copy = files
        .dup_min(&mut parent, FileLimit::INITIAL, lock, 0, true)
        .unwrap();
    let other = file(&mut files, &mut fs, &mut parent, b"other", 2);
    files
        .set_record_lock(&parent, 1, lock, Some(RecordKind::Write), bytes(0, 0))
        .unwrap();

    let path_only = file(&mut files, &mut fs, &mut parent, b"lock", crate::fd::O_PATH);
    files
        .close(&mut parent, path_only, &mut fs, |_| {})
        .unwrap();

    let mut child = files.fork(&parent).unwrap();
    child.bind_record_owner((2, 1));
    files.close(&mut child, lock, &mut fs, |_| {}).unwrap();
    assert_eq!(
        files
            .get_record_lock(&child, copy, RecordKind::Read, bytes(0, 0))
            .unwrap()
            .unwrap()
            .pid,
        1
    );

    files
        .dup_to(
            &mut parent,
            FileLimit::INITIAL,
            DupTo {
                old: other,
                new: copy,
                cloexec: false,
            },
            &mut fs,
            |_| {},
        )
        .unwrap();
    assert_eq!(
        files.get_record_lock(&child, copy, RecordKind::Read, bytes(0, 0)),
        Ok(None)
    );

    let cloexec = file(&mut files, &mut fs, &mut parent, b"lock", 2 | O_CLOEXEC);
    files
        .set_record_lock(&parent, 1, lock, Some(RecordKind::Write), bytes(0, 0))
        .unwrap();
    files.close_exec(&mut parent, &mut fs, |_| {}).unwrap();
    assert_eq!(files.target(&parent, cloexec), Err(EBADF));
    assert_eq!(
        files.get_record_lock(&child, copy, RecordKind::Read, bytes(0, 0)),
        Ok(None)
    );

    files
        .set_record_lock(&child, 2, copy, Some(RecordKind::Write), bytes(0, 0))
        .unwrap();
    files.close_all(&mut child, &mut fs, |_| {}).unwrap();
    assert_eq!(
        files.get_record_lock(&parent, lock, RecordKind::Read, bytes(0, 0)),
        Ok(None)
    );
}

#[test]
fn description_locks_survive_dup_fork_and_other_closes_until_the_last_reference() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let mut files = Files::new();
    let (mut parent, mut observer) = (owner(1), owner(3));
    let held = file(&mut files, &mut fs, &mut parent, b"lock", 2);
    let unrelated = file(&mut files, &mut fs, &mut parent, b"lock", 2);
    let witness = file(&mut files, &mut fs, &mut observer, b"lock", 2);
    let dup = files.dup(&mut parent, FileLimit::INITIAL, held).unwrap();
    let scope = RecordScope::OpenDescription;
    let range = bytes(10, 20);
    files
        .set_record_lock_for(&parent, 1, held, scope, Some(RecordKind::Write), range)
        .unwrap();
    let mut child = files.fork(&parent).unwrap();
    child.bind_record_owner((2, 1));
    assert_eq!(
        files.get_record_lock_for(&child, dup, scope, RecordKind::Write, range),
        Ok(None)
    );
    files
        .set_record_lock_for(&child, 2, dup, scope, Some(RecordKind::Read), bytes(16, 4))
        .unwrap();
    assert_eq!(
        files.get_record_lock_for(&observer, witness, scope, RecordKind::Read, bytes(16, 4)),
        Ok(None)
    );
    assert_eq!(
        files
            .get_record_lock_for(&observer, witness, scope, RecordKind::Write, bytes(16, 4))
            .unwrap()
            .unwrap(),
        RecordLock {
            pid: -1,
            kind: RecordKind::Read,
            range: bytes(16, 4),
        }
    );
    files.close(&mut child, unrelated, &mut fs, |_| {}).unwrap();
    files
        .close(&mut parent, unrelated, &mut fs, |_| {})
        .unwrap();
    files.close_all(&mut parent, &mut fs, |_| {}).unwrap();
    files.close(&mut child, held, &mut fs, |_| {}).unwrap();
    assert_eq!(
        files.set_record_lock_for(&observer, 3, witness, scope, Some(RecordKind::Write), range),
        Err(EAGAIN)
    );
    files.close(&mut child, dup, &mut fs, |_| {}).unwrap();
    files.close_all(&mut child, &mut fs, |_| {}).unwrap();
    assert_eq!(
        files.get_record_lock_for(&observer, witness, scope, RecordKind::Write, range),
        Ok(None)
    );
    let reused = file(&mut files, &mut fs, &mut observer, b"lock", 2);
    assert_eq!(
        files.set_record_lock_for(&observer, 3, reused, scope, Some(RecordKind::Write), range),
        Ok(())
    );
}

#[test]
fn process_and_description_locks_conflict_even_on_the_same_descriptor() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let mut files = Files::new();
    let mut fds = owner(99);
    let fd = file(&mut files, &mut fs, &mut fds, b"lock", 2);
    let scope = RecordScope::OpenDescription;
    let range = bytes(0, 0);
    files
        .set_record_lock(&fds, 99, fd, Some(RecordKind::Read), range)
        .unwrap();
    assert_eq!(
        files
            .get_record_lock_for(&fds, fd, scope, RecordKind::Write, range)
            .unwrap()
            .unwrap()
            .pid,
        99
    );
    assert_eq!(
        files.set_record_lock_for(&fds, 99, fd, scope, Some(RecordKind::Write), range),
        Err(EAGAIN)
    );
    files
        .set_record_lock_for(&fds, 99, fd, scope, Some(RecordKind::Read), range)
        .unwrap();
    files.set_record_lock(&fds, 99, fd, None, range).unwrap();
    assert_eq!(
        files.get_record_lock(&fds, fd, RecordKind::Write, range),
        Ok(Some(RecordLock {
            pid: -1,
            kind: RecordKind::Read,
            range,
        }))
    );
    assert_eq!(
        files.set_record_lock(&fds, 99, fd, Some(RecordKind::Write), range),
        Err(EAGAIN)
    );
    files
        .set_record_lock_for(&fds, 99, fd, scope, None, range)
        .unwrap();
    assert_eq!(
        files.get_record_lock(&fds, fd, RecordKind::Write, range),
        Ok(None)
    );
}

#[test]
fn exhaustion_rejects_an_unrepresentable_split_without_losing_the_lock() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let node = fs
        .open(
            ROOT,
            b"lock",
            OpenOptions {
                read: true,
                write: true,
                create: true,
                mode: 0o600,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    let mut locks = RecordLocks::new();
    for slot in 0..CAPACITY {
        locks
            .update(
                node,
                RecordOwner::Table((slot, 1)),
                slot as i32 + 1,
                Some(RecordKind::Write),
                bytes(4 * slot as i64, 3),
            )
            .unwrap();
    }
    let (a, b) = (RecordOwner::Table((0, 1)), RecordOwner::Table((1, 1)));
    assert_eq!(locks.update(node, a, 1, None, bytes(1, 1)), Err(ENOLCK));
    assert_eq!(
        locks
            .conflict(node, b, RecordKind::Read, bytes(1, 1))
            .unwrap()
            .range,
        bytes(0, 3)
    );
    locks.update(node, b, 2, None, bytes(4, 3)).unwrap();
    locks.update(node, a, 1, None, bytes(1, 1)).unwrap();
    assert!(
        locks
            .conflict(node, b, RecordKind::Read, bytes(1, 1))
            .is_none()
    );
    assert_eq!(
        locks
            .conflict(node, b, RecordKind::Read, bytes(2, 1))
            .unwrap()
            .range,
        bytes(2, 1)
    );
}

#[test]
fn locks_follow_table_generation_while_each_range_reports_a_pid() {
    let mut ram = [0; 4096];
    let mut fs = Vfs::new(&mut ram);
    let mut files = Files::new();
    let mut shared = owner(1);
    let fd = file(&mut files, &mut fs, &mut shared, b"shared", 2);
    let mut private = files.fork(&shared).unwrap();
    private.bind_record_owner((1, 2));
    let (parent, child) = (21, 22);
    let write = Some(RecordKind::Write);
    let read = Some(RecordKind::Read);
    let query = |files: &Files, at| {
        files
            .get_record_lock(&private, fd, RecordKind::Write, bytes(at, 1))
            .unwrap()
            .unwrap()
    };

    // Insert in reverse order to distinguish leftmost from earliest.
    files
        .set_record_lock(&shared, parent, fd, write, bytes(4, 3))
        .unwrap();
    files
        .set_record_lock(&shared, child, fd, write, bytes(0, 2))
        .unwrap();
    files
        .set_record_lock(&shared, parent, fd, write, bytes(2, 2))
        .unwrap();
    assert_eq!(
        query(&files, 4),
        RecordLock {
            pid: child,
            kind: RecordKind::Write,
            range: bytes(0, 7)
        }
    );
    files
        .set_record_lock(&shared, parent, fd, read, bytes(2, 2))
        .unwrap();
    for (at, len, pid, kind) in [
        (0, 2, child, write),
        (2, 2, parent, read),
        (4, 3, child, write),
    ] {
        assert_eq!(
            query(&files, at),
            RecordLock {
                pid,
                kind: kind.unwrap(),
                range: bytes(at, len)
            }
        );
    }
    // A second table owned by the same process conflicts and cannot
    // release any of the original table's locks on unlock or close.
    assert_eq!(
        files.set_record_lock(&private, parent, fd, write, bytes(2, 1)),
        Err(EAGAIN)
    );
    files
        .set_record_lock(&private, child, fd, None, bytes(0, 0))
        .unwrap();
    let mut rollback = files.fork(&shared).unwrap();
    files.close_all(&mut rollback, &mut fs, |_| {}).unwrap();
    assert_eq!(query(&files, 0).pid, child);
    files.close_all(&mut private, &mut fs, |_| {}).unwrap();
    let mut observer = files.fork(&shared).unwrap();
    observer.bind_record_owner((2, 1));
    assert_eq!(
        files
            .get_record_lock(&observer, fd, RecordKind::Write, bytes(2, 1))
            .unwrap()
            .unwrap()
            .pid,
        parent
    );
    files.close_all(&mut shared, &mut fs, |_| {}).unwrap();
    assert_eq!(
        files.get_record_lock(&observer, fd, RecordKind::Write, bytes(0, 0)),
        Ok(None)
    );
    files.close_all(&mut observer, &mut fs, |_| {}).unwrap();
    files.assert_drained();
}
