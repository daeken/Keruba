use core::cell::Cell;

std::thread_local! {
    static RESERVATIONS_UNTIL_FAILURE: Cell<Option<usize>> = const { Cell::new(None) };
}

pub(super) fn fail_reservation() -> bool {
    RESERVATIONS_UNTIL_FAILURE.with(|remaining| match remaining.get() {
        Some(0) => {
            remaining.set(None);
            true
        }
        Some(n) => {
            remaining.set(Some(n - 1));
            false
        }
        None => false,
    })
}

use super::*;
use crate::layout::PAGE;

pub(in crate::vfs) fn fail_after(successes: usize) {
    RESERVATIONS_UNTIL_FAILURE.with(|remaining| remaining.set(Some(successes)));
}

fn import(fs: &mut Vfs<'_>, path: &[u8], data: &[u8]) -> Result<()> {
    fs.insert_newc(NewcEntry {
        path,
        data,
        mode: S_IFREG | 0o644,
        uid: 0,
        gid: 0,
        major: 0,
        minor: 0,
    })
}

#[test]
fn namespace_grows_past_sixty_five_thousand_and_reuses_nodes_and_cookies() {
    const COUNT: usize = 150_000;
    let mut ram = std::vec![0; COUNT + PAGE];
    let mut fs = Vfs::new(&mut ram);
    let mut inode_numbers = std::collections::BTreeSet::new();
    fs.last_inode_generation = u64::from(u32::MAX);
    // Reverse lexical order stresses the name index while increasing slots
    // independently, with real file contents in the arena.
    for i in (0..COUNT).rev() {
        let name = std::format!("file{i:06}");
        import(&mut fs, name.as_bytes(), b"x").unwrap();
        let file = fs.lookup(ROOT, name.as_bytes(), true).unwrap();
        let ino = fs.stat(file).unwrap().ino;
        assert!(ino > u32::MAX.into());
        assert!(ino < PROC_STAT_INODE_BASE);
        assert!(inode_numbers.insert(ino));
        assert_eq!(fs.regular(file), Ok(&b"x"[..]));
    }
    assert_eq!(fs.stat(ROOT).unwrap().size, ((COUNT + 2) * 20) as u64);

    let proc = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
    fs.mount_proc(proc).unwrap();
    fs.publish_task(0, 12);
    fs.publish_thread(1, 13, 0);
    fs.set_caller(1);
    let member = fs.lookup(proc, b"thread-self", true).unwrap();
    assert_eq!(fs.lookup(proc, b"12/task/13", true), Ok(member));
    let direct = fs.lookup(proc, b"13", true).unwrap();
    assert!(fs.stat(direct).unwrap().ino >= PROC_STAT_INODE_BASE);
    let anonymous = fs.memfd(b"large-namespace", 0).unwrap().node();
    assert!(anonymous.index > u16::MAX.into());
    let anon = fs.stat(anonymous).unwrap();
    assert!(anon.ino > u32::MAX.into());
    assert!(anon.ino < PROC_STAT_INODE_BASE);
    assert!(inode_numbers.insert(anon.ino));
    assert_eq!(anon.nlink, 0);
    assert_eq!(fs.statfs(anonymous).unwrap().files, 0);
    fs.release(anonymous).unwrap();
    assert_eq!(fs.stat(anonymous), Err(ENOENT));
    let mut cookie = 2;
    while let Some(entry) = fs.next_dirent(proc, cookie).unwrap() {
        assert_ne!(entry.node, direct);
        cookie = entry.next;
    }
    fs.unpublish_task(1);
    assert_eq!(fs.stat(member), Err(ENOENT));
    fs.publish_thread(1, 14, 0);
    assert_ne!(fs.lookup(proc, b"12/task/14", true), Ok(member));

    let retained = fs
        .open(ROOT, b"file000000", OpenOptions::default())
        .unwrap();
    assert!(retained.index > u16::MAX as usize);
    let held_stat = fs.stat(retained).unwrap();
    fs.link(retained, ROOT, b"alias").unwrap();
    assert_eq!(fs.stat(retained).unwrap().nlink, 2);
    fs.unlink(ROOT, b"file000000", false).unwrap();
    fs.unlink(ROOT, b"alias", false).unwrap();
    assert_eq!(fs.stat(retained).unwrap().nlink, 0);
    assert_eq!(fs.regular(retained), Ok(&b"x"[..]));
    fs.release(retained).unwrap();
    assert_eq!(fs.stat(retained), Err(ENOENT));
    import(&mut fs, b"recycled", b"z").unwrap();
    let recycled = fs.lookup(ROOT, b"recycled", true).unwrap();
    assert_eq!(recycled.index, retained.index);
    assert_ne!(recycled.generation, retained.generation);
    assert!(fs.stat(recycled).unwrap().ino > held_stat.ino);
    assert_eq!(fs.regular(recycled), Ok(&b"z"[..]));

    let mut cookie = 2;
    let mut listed = 0;
    while let Some(entry) = fs.next_dirent(ROOT, cookie).unwrap() {
        assert!(entry.next > cookie);
        assert_eq!(fs.lookup(ROOT, entry.name, false), Ok(entry.node));
        listed += 1;
        cookie = entry.next;
    }
    assert_eq!(listed, COUNT + 1);
    assert!(cookie > u16::MAX.into());
    fs.unpublish_task(1);
    fs.unpublish_task(0);
    fs.assert_drained();
}

#[test]
fn reservations_fail_before_publishing_names_and_file_growth() {
    let data = std::vec![0x55; 65 * PAGE];
    for successful_reservations in 0..6 {
        let mut ram = std::vec![0; data.len() + PAGE];
        let mut fs = Vfs::new(&mut ram);
        let empty = fs.statfs(ROOT).unwrap();
        fail_after(successful_reservations);
        assert_eq!(import(&mut fs, b"file", &data), Err(ENOSPC));
        assert_eq!(fs.lookup(ROOT, b"file", true), Err(ENOENT));
        assert_eq!(fs.statfs(ROOT), Ok(empty));
        assert_eq!(fs.last_entry, 0);
        assert_eq!(fs.last_inode_generation, 1);
        import(&mut fs, b"file", &data).unwrap();
        let file = fs.lookup(ROOT, b"file", true).unwrap();
        assert_eq!(fs.regular(file), Ok(data.as_slice()));
        fs.unlink(ROOT, b"file", false).unwrap();
        assert_eq!(fs.statfs(ROOT), Ok(empty));
    }

    let mut ram = std::vec![0; data.len() + PAGE];
    let mut fs = Vfs::new(&mut ram);
    let anon = fs
        .tmpfile(
            ROOT,
            OpenOptions {
                write: true,
                directory: true,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    fail_after(0);
    assert_eq!(fs.link(anon.node, ROOT, b"link"), Err(ENOSPC));
    assert_eq!(fs.stat(anon.node).unwrap().nlink, 0);
    assert_eq!(fs.lookup(ROOT, b"link", true), Err(ENOENT));
    fs.link(anon.node, ROOT, b"link").unwrap();
    assert_eq!(fs.stat(anon.node).unwrap().nlink, 1);
    assert_eq!(fs.write(anon.node, 0, b"x", false), Ok((1, 1)));
    let before = fs.stat(anon.node).unwrap();
    let space = fs.statfs(ROOT).unwrap();
    fail_after(0);
    assert_eq!(fs.truncate(anon.node, data.len() as u64), Err(ENOSPC));
    assert_eq!(fs.stat(anon.node), Ok(before));
    assert_eq!(fs.statfs(ROOT), Ok(space));
    assert_eq!(fs.regular(anon.node), Ok(&b"x"[..]));
    assert_eq!(fs.blocks(anon.node), Ok(8));
    fs.truncate(anon.node, data.len() as u64).unwrap();
    assert_eq!(fs.seek(anon.node, 0, 0, 4), Ok(PAGE as u64));
    assert_eq!(
        fs.write(anon.node, (64 * PAGE) as u64, b"y", false),
        Ok((1, (64 * PAGE + 1) as u64))
    );
    assert_eq!(
        fs.seek(anon.node, 0, (63 * PAGE) as i64, 3),
        Ok((64 * PAGE) as u64)
    );
    fs.release(anon.node).unwrap();
    fs.assert_drained();
}

#[test]
fn link_and_inode_number_overflow_leave_reservations_reusable() {
    let mut fs = Vfs::new(&mut []);
    fs.last_inode_generation = (1 << 62) - 1;
    assert_eq!(import(&mut fs, b"full", b""), Err(EOVERFLOW));
    assert_eq!(fs.memfd(b"anon", 0), Err(EOVERFLOW));
    assert_eq!(fs.lookup(ROOT, b"full", false), Err(ENOENT));
    assert_eq!(fs.last_entry, 0);

    fs.last_inode_generation = 1;
    import(&mut fs, b"full", b"").unwrap();
    let node = fs.lookup(ROOT, b"full", false).unwrap();
    fs.inodes[node.index].metadata.nlink = u32::MAX;
    assert_eq!(fs.link(node, ROOT, b"overflow"), Err(31));
    assert_eq!(fs.stat(node).unwrap().nlink, u32::MAX);
    assert_eq!(fs.lookup(ROOT, b"overflow", false), Err(ENOENT));

    let parent = fs.mkdir(ROOT, b"parent", 0o755, 0).unwrap();
    let child = fs.mkdir(ROOT, b"child", 0o755, 0).unwrap();
    import(&mut fs, b"parent/file", b"").unwrap();
    fs.inodes[parent.index].metadata.nlink = u32::MAX;
    assert_eq!(fs.mkdir(parent, b"dir", 0o755, 0), Err(EMLINK));
    assert_eq!(fs.rename(ROOT, b"child", parent, b"dir"), Err(EMLINK));
    assert_eq!(fs.exchange(ROOT, b"child", parent, b"file"), Err(EMLINK));
    assert_eq!(fs.stat(parent).unwrap().nlink, u32::MAX);
    assert_eq!(fs.lookup(ROOT, b"child", false), Ok(child));
    assert_eq!(fs.lookup(parent, b"dir", false), Err(ENOENT));
    assert_eq!(reserve(&mut Vec::<u64>::new(), usize::MAX), Err(ENOSPC));
}

#[cfg(not(keruba_dynamic_disk))]
std::thread_local! {
    static MEMORY_BYTES: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

#[cfg(not(keruba_dynamic_disk))]
fn memory_bytes() -> (u64, u64) {
    MEMORY_BYTES.with(Cell::get)
}

#[cfg(not(keruba_dynamic_disk))]
#[test]
fn heap_payloads_exceed_the_old_arena_and_report_runtime_pool_space() {
    MEMORY_BYTES.with(|memory| memory.set((32 * PAGE as u64, 19 * PAGE as u64)));
    let mut fs = Vfs::new_heap(memory_bytes);
    let stats = fs.statfs(ROOT).unwrap();
    assert_eq!((stats.blocks, stats.free, stats.available), (32, 19, 19));
    assert_eq!((stats.files, stats.free_files), (0, 0));
    let payload = [0x37u8; PAGE];
    let len = crate::layout::FILE_ARENA + PAGE;
    import(&mut fs, b"dense", b"").unwrap();
    let file = fs.lookup(ROOT, b"dense", false).unwrap();
    fs.retain(file).unwrap();
    for offset in (0..len).step_by(PAGE) {
        assert_eq!(
            fs.write(file, offset as u64, &payload, false),
            Ok((PAGE, (offset + PAGE) as u64)),
        );
    }
    let bytes = fs.file_bytes(file).unwrap();
    assert!(matches!(&bytes, Cow::Borrowed(_)));
    assert_eq!(bytes.len(), len);
    assert_eq!(bytes[len - PAGE..], payload);
    assert_eq!(fs.blocks(file), Ok((len / 512) as u64));
    fs.unlink(ROOT, b"dense", false).unwrap();
    assert_eq!(fs.stat(file).unwrap().nlink, 0);
    let mut tail = [0; 2];
    assert_eq!(fs.read_at(file, (len - 1) as u64, &mut tail), Ok(1));
    assert_eq!(tail, [0x37, 0]);
    fs.release(file).unwrap();
    assert_eq!(fs.read_at(file, 0, &mut tail), Err(ENOENT));
    import(&mut fs, b"replacement", b"a").unwrap();
    let replacement = fs.lookup(ROOT, b"replacement", false).unwrap();
    assert_eq!(replacement.index, file.index);
    assert_eq!(fs.file_bytes(replacement).unwrap().as_ref(), b"a");
    MEMORY_BYTES.with(|memory| memory.set((32 * PAGE as u64, 7 * PAGE as u64)));
    assert_eq!(fs.statfs(ROOT).unwrap().free, 7);
}

#[cfg(not(keruba_dynamic_disk))]
#[test]
fn heap_sparse_files_read_holes_without_materializing_them() {
    let mut fs = Vfs::new_heap(memory_bytes);
    import(&mut fs, b"file", b"head").unwrap();
    let file = fs.lookup(ROOT, b"file", false).unwrap();
    let far = (8u64 << 30) + PAGE as u64;
    let len = far + 10 * PAGE as u64;
    fs.truncate(file, len).unwrap();
    assert_eq!(fs.blocks(file), Ok(8));
    assert_eq!(fs.write(file, far - 1, b"12", false), Ok((2, far + 1)));
    assert_eq!(fs.blocks(file), Ok(24));
    assert_eq!(fs.seek(file, 0, 0, 4), Ok(PAGE as u64));
    assert_eq!(fs.seek(file, 0, PAGE as i64, 3), Ok(far - PAGE as u64));
    assert_eq!(fs.seek(file, 0, far as i64, 4), Ok(far + PAGE as u64));
    let mut range = [0x55; 8];
    assert_eq!(fs.read_at(file, far - 3, &mut range), Ok(range.len()));
    assert_eq!(range, [0, 0, b'1', b'2', 0, 0, 0, 0]);
    let view = fs.file_view(file).unwrap();
    assert_eq!(view.len(), len as usize);
    assert_eq!(view.read(far as usize, &mut range), range.len());
    assert_eq!(range, [b'2', 0, 0, 0, 0, 0, 0, 0]);

    fail_after(0);
    assert_eq!(fs.file_bytes(file), Err(ENOSPC));
    fs.truncate(file, far).unwrap();
    fs.truncate(file, len).unwrap();
    assert_eq!(fs.blocks(file), Ok(16));
    assert_eq!(fs.read_at(file, far - 3, &mut range), Ok(range.len()));
    assert_eq!(range, [0, 0, b'1', 0, 0, 0, 0, 0]);
    fs.truncate(file, (PAGE + 4) as u64).unwrap();
    let materialized = fs.file_bytes(file).unwrap();
    assert!(matches!(materialized, Cow::Owned(_)));
    assert_eq!(&materialized[..4], b"head");
    assert!(materialized[4..].iter().all(|&byte| byte == 0));
}

#[cfg(not(keruba_dynamic_disk))]
#[test]
fn heap_reservation_failures_preserve_inode_and_report_partial_writes() {
    for successful_reservations in 0..5 {
        let mut fs = Vfs::new_heap(memory_bytes);
        fail_after(successful_reservations);
        assert_eq!(import(&mut fs, b"file", b"data"), Err(ENOSPC));
        assert_eq!(fs.lookup(ROOT, b"file", false), Err(ENOENT));
        assert_eq!(fs.last_entry, 0);
        import(&mut fs, b"file", b"data").unwrap();
    }

    let mut fs = Vfs::new_heap(memory_bytes);
    import(&mut fs, b"file", b"").unwrap();
    let file = fs.lookup(ROOT, b"file", false).unwrap();
    let offset = (1000 * PAGE - 1) as u64;
    fail_after(0);
    assert_eq!(fs.write(file, offset, b"ab", false), Err(ENOSPC));
    assert_eq!(fs.stat(file).unwrap().size, 0);
    assert_eq!(fs.blocks(file), Ok(0));
    fail_after(2);
    assert_eq!(fs.write(file, offset, b"ab", false), Ok((1, offset + 1)));
    assert_eq!(fs.stat(file).unwrap().size, offset + 1);
    assert_eq!(fs.blocks(file), Ok(8));
    let mut bytes = [0xff; 2];
    assert_eq!(fs.read_at(file, offset, &mut bytes), Ok(1));
    assert_eq!(bytes, [b'a', 0xff]);
    assert_eq!(fs.write(file, offset + 1, b"b", false), Ok((1, offset + 2)));
    assert_eq!(fs.read_at(file, offset, &mut bytes), Ok(2));
    assert_eq!(&bytes, b"ab");
}

#[test]
fn removing_large_trees_frees_empty_slabs_without_revalidating_old_nodes() {
    const CHUNK: usize = slabs::SLOTS;
    const FILES: usize = 140 * CHUNK;
    #[cfg(not(keruba_dynamic_disk))]
    let mut fs = Vfs::new_heap(memory_bytes);
    #[cfg(keruba_dynamic_disk)]
    let mut ram = [0; 4096];
    #[cfg(keruba_dynamic_disk)]
    let mut fs = Vfs::new(&mut ram);
    let tree = fs.mkdir(ROOT, b"tree", 0o755, 0).unwrap();
    let cookie = fs.next_dirent(ROOT, 2).unwrap().unwrap().next;
    let mut old_nodes = Vec::new();
    for i in 0..FILES {
        let name = std::format!("tree/file{i:05}");
        import(&mut fs, name.as_bytes(), b"").unwrap();
        old_nodes.push(fs.lookup(ROOT, name.as_bytes(), false).unwrap());
    }
    let kept = old_nodes[FILES / 2];
    fs.retain(kept).unwrap();
    import(&mut fs, b"survivor", b"keep").unwrap();
    let survivor = fs.lookup(ROOT, b"survivor", false).unwrap();
    let peak_inodes = fs.inodes.allocated_slots();
    let peak_links = fs.entries.allocated_slots();
    assert!(peak_inodes > FILES && peak_links > FILES);
    for i in 0..FILES {
        let name = std::format!("file{i:05}");
        fs.unlink(tree, name.as_bytes(), false).unwrap();
    }
    fs.unlink(ROOT, b"tree", true).unwrap();
    assert_eq!(fs.stat(tree), Err(ENOENT));
    assert_eq!(fs.stat(kept).unwrap().nlink, 0);
    assert_eq!(fs.regular(survivor), Ok(&b"keep"[..]));
    let next = fs.next_dirent(ROOT, cookie).unwrap().unwrap();
    assert_eq!(next.node, survivor);
    let held_inodes = fs.inodes.allocated_slots();
    assert!(held_inodes <= 3 * CHUNK);
    assert!(fs.entries.allocated_slots() <= 2 * CHUNK);
    fs.release(kept).unwrap();
    assert_eq!(fs.stat(kept), Err(ENOENT));
    assert!(fs.inodes.allocated_slots() + CHUNK <= held_inodes);

    // The reopened slab must obtain fresh backing before a name can land.
    fail_after(0);
    assert_eq!(import(&mut fs, b"new", b""), Err(ENOSPC));
    assert_eq!(fs.lookup(ROOT, b"new", false), Err(ENOENT));
    import(&mut fs, b"new", b"").unwrap();
    let new = fs.lookup(ROOT, b"new", false).unwrap();
    let old = old_nodes[new.index - 2];
    assert_eq!(new.index, old.index);
    assert!(new.generation > old.generation);
    assert_eq!(fs.stat(old), Err(ENOENT));
    assert_eq!(fs.stat(new).unwrap().ino, new.generation.get());
    assert_eq!(fs.regular(survivor), Ok(&b"keep"[..]));
    fs.unlink(ROOT, b"new", false).unwrap();
    fs.unlink(ROOT, b"survivor", false).unwrap();
    assert_eq!(fs.inodes.allocated_slots(), 0);
    assert_eq!(fs.inodes.allocated_slabs(), 0);
    assert_eq!(fs.entries.allocated_slots(), 0);
    assert_eq!(fs.entries.allocated_slabs(), 0);

    import(&mut fs, b"again", b"").unwrap();
    let again = fs.lookup(ROOT, b"again", false).unwrap();
    assert_eq!(again.index, tree.index);
    assert!(again.generation > tree.generation);
    assert_eq!(fs.stat(tree), Err(ENOENT));
    fs.assert_drained();
}

#[test]
fn recycled_slots_support_inode_generations_beyond_thirty_two_bits() {
    let mut fs = Vfs::new(&mut []);
    import(&mut fs, b"first", b"").unwrap();
    let first = fs.lookup(ROOT, b"first", false).unwrap();
    fs.unlink(ROOT, b"first", false).unwrap();
    fs.last_inode_generation = u64::from(u32::MAX);
    import(&mut fs, b"later", b"").unwrap();
    let later = fs.lookup(ROOT, b"later", false).unwrap();
    assert_eq!(later.index, first.index);
    assert_eq!(later.generation.get(), u64::from(u32::MAX) + 1);
    assert_eq!(fs.stat(first), Err(ENOENT));
    assert_eq!(fs.stat(later).unwrap().ino, u64::from(u32::MAX) + 1);
}

#[cfg(not(keruba_dynamic_disk))]
#[test]
fn directory_stat_tracks_imports_moves_detach_and_slot_reuse() {
    fn check(fs: &Vfs<'_>, dir: Node, expected: &[&[u8]]) {
        let mut names: Vec<_> = fs
            .dirents_from(dir, 2)
            .unwrap()
            .map(|entry| entry.unwrap().name)
            .collect();
        names.sort_unstable();
        assert_eq!(names, expected);
        let actual = fs
            .live_entries()
            .filter(|entry| entry.parent == dir)
            .count();
        assert_eq!(fs.inodes.child_count(dir.index), actual);
        assert_eq!(fs.stat(dir).unwrap().size, (actual as u64 + 2) * 20);
    }

    let mut fs = Vfs::new_heap(memory_bytes);
    let left = fs.mkdir(ROOT, b"left", 0o755, 0).unwrap();
    let right = fs.mkdir(ROOT, b"right", 0o755, 0).unwrap();
    import(&mut fs, b"left/a", b"left").unwrap();
    import(&mut fs, b"right/b", b"right").unwrap();
    let file = fs.lookup(left, b"a", true).unwrap();
    fs.link(file, left, b"link").unwrap();
    check(&fs, left, &[b"a", b"link"]);
    check(&fs, right, &[b"b"]);

    fs.rename(left, b"a", right, b"b").unwrap();
    check(&fs, left, &[b"link"]);
    check(&fs, right, &[b"b"]);
    import(&mut fs, b"left/different", b"different").unwrap();
    let different = fs.lookup(left, b"different", true).unwrap();
    fs.exchange(left, b"different", right, b"b").unwrap();
    assert_eq!(fs.lookup(left, b"different", true), Ok(file));
    assert_eq!(fs.lookup(right, b"b", true), Ok(different));
    check(&fs, left, &[b"different", b"link"]);
    check(&fs, right, &[b"b"]);

    fail_after(0);
    assert_eq!(import(&mut fs, b"right/failed", &[0x77; PAGE]), Err(ENOSPC));
    check(&fs, right, &[b"b"]);
    let held = fs.mkdir(right, b"held", 0o755, 0).unwrap();
    fs.retain(held).unwrap();
    fs.unlink(right, b"held", true).unwrap();
    check(&fs, right, &[b"b"]);
    check(&fs, held, &[]);
    fs.release(held).unwrap();
    let reused = fs.mkdir(right, b"reused", 0o755, 0).unwrap();
    assert_eq!(held.index, reused.index);
    assert_ne!(held, reused);
    check(&fs, right, &[b"b", b"reused"]);
    check(&fs, reused, &[]);

    let proc = fs.mkdir(ROOT, b"proc", 0o555, 0).unwrap();
    fs.mount_proc(proc).unwrap();
    let proc_size = fs.stat(proc).unwrap().size;
    fs.publish_task(0, 12);
    fs.publish_thread(1, 13, 0);
    assert!(
        fs.dirents_from(proc, 2)
            .unwrap()
            .any(|entry| entry.unwrap().name == b"12")
    );
    assert_eq!(fs.stat(proc).unwrap().size, proc_size);
    assert_eq!(fs.inodes.child_count(proc.index), 0);
    check(&fs, ROOT, &[b"left", b"proc", b"right"]);
    fs.unpublish_task(1);
    fs.unpublish_task(0);
}

#[test]
fn directory_batch_preserves_cookies_across_gaps_and_other_parents() {
    let mut ram = [0; PAGE];
    let mut fs = Vfs::new(&mut ram);
    let parent = fs.mkdir(ROOT, b"parent", 0o755, 0).unwrap();
    fs.mkdir(ROOT, b"nearby", 0o755, 0).unwrap();
    for n in 0..256 {
        import(&mut fs, std::format!("parent/f{n:03}").as_bytes(), b"").unwrap();
        import(&mut fs, std::format!("nearby/g{n:03}").as_bytes(), b"").unwrap();
    }
    for n in (0..256).step_by(3) {
        fs.unlink(parent, std::format!("f{n:03}").as_bytes(), false)
            .unwrap();
    }
    let entries: Vec<_> = fs
        .dirents_from(parent, 0)
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(entries.len(), 2 + 256 - 256usize.div_ceil(3));
    assert_eq!(entries[0].name, b".");
    assert_eq!(entries[1].name, b"..");
    assert_eq!(entries[2].name, b"f001");
    assert_eq!(entries.last().unwrap().name, b"f254");
    for at in [0, 1, 4, 71, entries.len() - 1] {
        let tail = fs.dirents_from(parent, entries[at].next).unwrap();
        assert!(
            tail.map(Result::unwrap)
                .map(|entry| entry.next)
                .eq(entries[at + 1..].iter().map(|entry| entry.next))
        );
    }
    assert!(fs.dirents_from(parent, u64::MAX).unwrap().next().is_none());
}

#[cfg(not(keruba_dynamic_disk))]
#[test]
fn short_writes_stay_inline_and_truncate_releases_sparse_page_index_capacity() {
    let mut fs = Vfs::new_heap(memory_bytes);
    import(&mut fs, b"small", b"").unwrap();
    let small = fs.lookup(ROOT, b"small", true).unwrap();
    fail_after(0);
    assert_eq!(fs.write(small, 0, b"12345678", false), Ok((8, 8)));
    assert_eq!(fs.write(small, 16, b"overflow", false), Err(ENOSPC));
    assert!(matches!(
        fs.inodes.contents(small.index),
        HeapFile::Inline { .. }
    ));
    fs.truncate(small, 2).unwrap();
    fs.write(small, 7, b"8", false).unwrap();
    assert_eq!(fs.regular(small), Ok(b"12\0\0\0\0\08".as_slice()));
    fs.write(small, 16, b"spill", false).unwrap();
    assert_eq!(
        fs.regular(small).unwrap(),
        b"12\0\0\0\0\08\0\0\0\0\0\0\0\0spill"
    );

    import(&mut fs, b"sparse", b"").unwrap();
    let sparse = fs.lookup(ROOT, b"sparse", true).unwrap();
    let start = 16 * PAGE;
    let data = std::vec![0x45; 65 * PAGE];
    fs.write(sparse, start as u64, &data, false).unwrap();
    let HeapFile::Sparse { pages, .. } = fs.inodes.contents(sparse.index) else {
        panic!()
    };
    let peak = pages.capacity();
    fs.truncate(sparse, (start + 3) as u64).unwrap();
    let HeapFile::Sparse { pages, .. } = fs.inodes.contents(sparse.index) else {
        panic!()
    };
    assert_eq!(pages.len(), 1);
    assert!(pages.capacity() < peak / 2);
    fs.truncate(sparse, (start + PAGE) as u64).unwrap();
    let mut bytes = [0xff; 4];
    assert_eq!(fs.read_at(sparse, start as u64, &mut bytes), Ok(4));
    assert_eq!(bytes, [0x45, 0x45, 0x45, 0]);
}
