use super::*;
use crate::memory::{Perm, test_bank};
use keruba_linux::vfs::{OpenOptions, ROOT, tmpfs::Options};
use std::{vec, vec::Vec};

const VA: usize = 0x1800_0000;

struct RamWriteback<'a, 'fs> {
    fs: &'a mut Vfs<'fs>,
    handled: Vec<Node>,
    attempts: Vec<(Node, Vec<usize>)>,
    saved: Vec<(Node, usize, [u8; PAGE])>,
    fail: Option<(Node, i32)>,
    pin_requests: Vec<(Node, usize)>,
    pin_error: Option<i32>,
    released: Vec<Node>,
}

impl<'a, 'fs> RamWriteback<'a, 'fs> {
    fn new(fs: &'a mut Vfs<'fs>, handled: Vec<Node>) -> Self {
        Self {
            fs,
            handled,
            attempts: Vec::new(),
            saved: Vec::new(),
            fail: None,
            pin_requests: Vec::new(),
            pin_error: None,
            released: Vec::new(),
        }
    }
}

impl FileBacking for RamWriteback<'_, '_> {
    fn retain_pages(&mut self, file: Node, fresh: usize) -> Result<()> {
        self.pin_requests.push((file, fresh));
        if let Some(errno) = self.pin_error {
            return Err(errno);
        }
        self.fs.retain_pages(file, fresh)
    }

    fn finish_resident_page(
        &mut self,
        file: Node,
        offset: usize,
        load: impl FnOnce(&mut [u8; PAGE]),
    ) {
        if !self.handles(file) {
            self.fs.finish_resident_page(file, offset, load);
        }
    }

    fn release_page(&mut self, file: Node) {
        self.released.push(file);
        self.fs.release_page(file);
    }
}

impl WritebackProvider for RamWriteback<'_, '_> {
    fn handles(&self, file: Node) -> bool {
        self.handled.contains(&file)
    }

    fn write_pages(
        &mut self,
        file: Node,
        pages: impl Iterator<Item = (usize, usize)>,
        mut load: impl FnMut(usize, &mut [u8; PAGE]),
    ) -> Result<()> {
        let staged: Vec<_> = pages
            .map(|(offset, key)| {
                let mut block = [0; PAGE];
                load(key, &mut block);
                (offset, block)
            })
            .collect();
        self.attempts
            .push((file, staged.iter().map(|(offset, _)| *offset).collect()));

        if let Some((target, errno)) = self.fail
            && file == target
        {
            return Err(errno);
        }
        for (offset, block) in staged {
            if let Some((_, _, data)) = self
                .saved
                .iter_mut()
                .find(|(node, at, _)| *node == file && *at == offset)
            {
                *data = block;
            } else {
                self.saved.push((file, offset, block));
            }
        }
        Ok(())
    }
}

fn tmpfs(ram: &mut [u8]) -> (Vfs<'_>, Node) {
    let mut fs = Vfs::new(ram);
    let covered = fs.mkdir(ROOT, b"tmp", 0o755, 0).unwrap();
    fs.mount_tmpfs(covered, b"tmpfs", 0, Options::parse(b"size=64K").unwrap())
        .unwrap();
    let root = fs.lookup(ROOT, b"tmp", true).unwrap();
    (fs, root)
}

fn file(fs: &mut Vfs<'_>, root: Node, name: &[u8], size: usize) -> Node {
    let file = fs
        .open(
            root,
            name,
            OpenOptions {
                write: true,
                create: true,
                mode: 0o600,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    fs.fallocate_tmpfs(file, 0, 0, size as i64).unwrap();
    file
}

fn map(
    m: &mut Memory,
    fs: &mut Vfs<'_>,
    space: &mut Space,
    file: Node,
    va: usize,
    offset: usize,
    perm: Perm,
) {
    m.map_shared(
        space,
        fs,
        Mapping {
            range: va..va + PAGE,
            node: file,
            offset,
            perm,
            writable: perm == Perm::Write,
            replace: false,
        },
    )
    .unwrap();
}

#[test]
fn writeback_submits_one_ordered_batch_per_selected_file() {
    let mut ram = [0; 8 * PAGE];
    let (mut fs, root) = tmpfs(&mut ram);
    let first = file(&mut fs, root, b"first", 2 * PAGE);
    let second = file(&mut fs, root, b"second", PAGE);
    let readonly = file(&mut fs, root, b"readonly", PAGE);
    let other = file(&mut fs, root, b"other", PAGE);
    let mut m = test_bank();
    let mut space = m.space().unwrap();
    m.activate(&space);
    m.map_shared_anonymous(&mut space, VA..VA + PAGE, Perm::Write, false)
        .unwrap();
    for (index, node, offset, perm) in [
        (1, first, PAGE, Perm::Write),
        (2, second, 0, Perm::Write),
        (3, first, 0, Perm::Write),
        (4, readonly, 0, Perm::Read),
        (5, other, 0, Perm::Write),
        (6, first, PAGE, Perm::Write),
    ] {
        let va = VA + index * PAGE;
        map(&mut m, &mut fs, &mut space, node, va, offset, perm);
        if perm == Perm::Write {
            m.write(&space, va, &[index as u8]).unwrap();
        }
    }

    let mut provider = RamWriteback::new(&mut fs, vec![first, second, readonly]);
    m.drain_matching(&mut provider, |_, _| true).unwrap();
    assert_eq!(
        provider.attempts,
        [(first, vec![PAGE, 0]), (second, vec![0])]
    );
    let bytes: Vec<_> = provider
        .saved
        .iter()
        .map(|(f, offset, data)| {
            assert!(data[1..].iter().all(|&byte| byte == 0));
            (*f, *offset, data[0])
        })
        .collect();
    assert_eq!(bytes, [(first, PAGE, 6), (first, 0, 3), (second, 0, 2)]);

    let selected = m.alias(&space, VA + 3 * PAGE).unwrap().index();
    provider.attempts.clear();
    m.drain_matching(&mut provider, |slot, _| slot == selected)
        .unwrap();
    assert_eq!(provider.attempts, [(first, vec![0])]);

    m.destroy(space);
    m.release_idle(&mut fs);
    for node in [first, second, readonly, other] {
        fs.release(node).unwrap();
    }
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn a_failed_disk_batch_defers_resident_writeback_and_all_pin_releases() {
    let mut ram = [0; 4 * PAGE];
    let (mut fs, root) = tmpfs(&mut ram);
    let resident = file(&mut fs, root, b"resident", PAGE);
    let disk = file(&mut fs, root, b"disk", PAGE);
    let mut m = test_bank();
    let mut space = m.space().unwrap();
    m.activate(&space);
    // Visit the resident page first. A later failure must still leave it
    // pending, because retirement follows the entire fallible drain.
    for (i, node) in [resident, disk].into_iter().enumerate() {
        let va = VA + i * PAGE;
        map(&mut m, &mut fs, &mut space, node, va, 0, Perm::Write);
        m.write(&space, va, &[31 + i as u8]).unwrap();
    }
    m.destroy(space);
    let mut provider = RamWriteback::new(&mut fs, vec![disk]);
    provider.fail = Some((disk, 5));
    assert_eq!(m.reap_with_backing(&mut provider), Err(5));
    assert!(provider.released.is_empty());
    assert_eq!(provider.fs.regular(resident).unwrap()[0], 0);
    assert!(provider.fs.has_shared_pages(resident));
    assert!(provider.fs.has_shared_pages(disk));
    assert_eq!(m.shared.used, 2);

    provider.fail = None;
    m.reap_with_backing(&mut provider).unwrap();
    m.reap_with_backing(&mut provider).unwrap();
    assert_eq!(provider.attempts, [(disk, vec![0]), (disk, vec![0])]);
    assert_eq!(provider.saved.len(), 1);
    assert_eq!(provider.saved[0].2[0], 32);
    assert_eq!(provider.fs.regular(resident).unwrap()[0], 31);
    assert_eq!(provider.released, [resident, disk]);
    for node in [resident, disk] {
        assert!(!fs.has_shared_pages(node));
        fs.release(node).unwrap();
    }
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn failed_writeback_stops_and_keeps_unmapped_bytes_and_inode_pins_for_retry() {
    let mut ram = [0; 5 * PAGE];
    let (mut fs, root) = tmpfs(&mut ram);
    let first = file(&mut fs, root, b"first", 2 * PAGE);
    let second = file(&mut fs, root, b"second", PAGE);
    let mut m = test_bank();
    let mut space = m.space().unwrap();
    m.activate(&space);
    for (index, node, offset) in [(0, first, 0), (1, first, PAGE), (2, second, 0)] {
        let va = VA + index * PAGE;
        map(&mut m, &mut fs, &mut space, node, va, offset, Perm::Write);
        m.write(&space, va, &[b'a' + index as u8]).unwrap();
    }
    m.unmap(&mut space, VA, VA + PAGE).unwrap();
    m.unmap(&mut space, VA + 2 * PAGE, VA + 3 * PAGE).unwrap();

    let mut provider = RamWriteback::new(&mut fs, vec![first, second]);
    provider.fail = Some((first, 28));
    assert_eq!(m.reap_with_backing(&mut provider), Err(28));
    assert_eq!(provider.attempts, [(first, vec![0])]);
    assert!(provider.saved.is_empty());
    assert!(m.shared.pending);
    assert_eq!(m.shared.used, 3);
    assert!(provider.released.is_empty());
    assert!(provider.fs.has_shared_pages(first) && provider.fs.has_shared_pages(second));

    provider.attempts.clear();
    provider.fail = Some((second, 5));
    assert_eq!(m.reap_with_backing(&mut provider), Err(5));
    assert_eq!(provider.attempts, [(first, vec![0]), (second, vec![0])]);
    assert_eq!(provider.saved.len(), 1);
    assert_eq!(provider.saved[0].2[0], b'a');
    assert!(m.shared.pending);
    assert_eq!(m.shared.used, 3);
    assert!(provider.released.is_empty());
    assert!(provider.fs.has_shared_pages(first) && provider.fs.has_shared_pages(second));
    provider.attempts.clear();
    provider.fail = None;
    m.reap_with_backing(&mut provider).unwrap();
    assert_eq!(provider.attempts, [(first, vec![0]), (second, vec![0])]);
    assert_eq!(provider.saved.len(), 2);
    assert_eq!(provider.saved[0].2[0], b'a');
    assert_eq!(provider.saved[1].2[0], b'c');

    assert!(!m.shared.pending);
    assert_eq!(m.shared.used, 1);
    assert_eq!(provider.released, [first, second]);
    assert!(provider.fs.has_shared_pages(first));
    assert!(!provider.fs.has_shared_pages(second));
    m.destroy(space);
    m.reap_with_backing(&mut provider).unwrap();
    assert_eq!(provider.released, [first, second, first]);
    fs.release(first).unwrap();
    fs.release(second).unwrap();
    fs.assert_drained();
    m.assert_drained();
}

#[test]
fn refused_pins_scrub_staged_pages_and_leave_the_old_alias_for_retry() {
    let mut ram = [0; 5 * PAGE];
    let (mut fs, root) = tmpfs(&mut ram);
    let node = file(&mut fs, root, b"file", 3 * PAGE);
    let mut m = test_bank();
    let mut space = m.space().unwrap();
    m.activate(&space);
    let old = VA + PAGE;
    map(&mut m, &mut fs, &mut space, node, old, PAGE, Perm::Write);
    m.write(&space, old, b"live").unwrap();

    let mapping = || Mapping {
        range: VA..VA + 3 * PAGE,
        node,
        offset: 0,
        perm: Perm::Read,
        writable: false,
        replace: true,
    };
    let plan = m.check_aliases(&space, &mapping(), 3 * PAGE).unwrap();
    assert_eq!(plan.missing, 2);
    let mut staging = [[0x7a; PAGE]; 3];
    let mut provider = RamWriteback::new(&mut fs, vec![node]);
    provider.pin_error = Some(75);
    m.stage_aliases(&plan, 3, &mut staging, true, |_, _| unreachable!())
        .unwrap();
    assert_eq!(
        m.publish_staged_aliases(&mut space, &mut provider, mapping(), &plan),
        Err(75)
    );
    assert_eq!(provider.pin_requests, [(node, 2)]);
    assert!(provider.released.is_empty());
    assert!(provider.fs.has_shared_pages(node));
    assert_eq!(m.shared.used, 1);
    assert!(!m.shared.pending);
    assert!(!m.mapped(&space, VA));
    assert!(!m.mapped(&space, old + PAGE));
    for (_, slot) in plan.fresh(3) {
        let mut page = [0xff; PAGE];
        m.mmu.load_cache(slot, &mut page);
        assert_eq!(page, [0; PAGE]);
    }
    let mut got = [0; 4];
    m.read(&space, old, &mut got).unwrap();
    assert_eq!(&got, b"live");
    m.write(&space, old, b"keep").unwrap();

    provider.pin_error = None;
    m.stage_aliases(&plan, 3, &mut staging, true, |_, _| unreachable!())
        .unwrap();
    m.publish_staged_aliases(&mut space, &mut provider, mapping(), &plan)
        .unwrap();
    assert_eq!(provider.pin_requests, [(node, 2), (node, 2)]);
    assert_eq!(space.resident(), 3);
    m.read(&space, old, &mut got).unwrap();
    assert_eq!(&got, b"keep");
    m.read(&space, VA, &mut got).unwrap();
    assert_eq!(got, [0x7a; 4]);
    m.read(&space, old + PAGE, &mut got).unwrap();
    assert_eq!(got, [0x7a; 4]);

    m.destroy(space);
    m.reap_with_backing(&mut provider).unwrap();
    assert_eq!(provider.released, [node, node, node]);
    assert!(!provider.fs.has_shared_pages(node));
    fs.release(node).unwrap();
    fs.assert_drained();
    m.assert_drained();
}
