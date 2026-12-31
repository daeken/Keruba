use super::*;
use crate::memory::{Perm, test_bank};
use keruba_linux::vfs::{OpenOptions, ROOT, tmpfs::Options};
use std::{vec, vec::Vec};

const VA: usize = 0x1800_0000;

#[derive(Default)]
struct RamWriteback {
    handled: Vec<Node>,
    attempts: Vec<(Node, Vec<usize>)>,
    saved: Vec<(Node, usize, [u8; PAGE])>,
    fail: Option<(Node, i32)>,
}

impl WritebackProvider for RamWriteback {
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

    let mut provider = RamWriteback {
        handled: vec![first, second, readonly],
        ..RamWriteback::default()
    };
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

    let mut provider = RamWriteback {
        handled: vec![first, second],
        fail: Some((first, 28)),
        ..RamWriteback::default()
    };
    let drain = |provider: &mut RamWriteback| {
        m.drain_matching(provider, |slot, _| m.shared.pages[slot].users == 0)
    };
    assert_eq!(drain(&mut provider), Err(28));
    assert_eq!(provider.attempts, [(first, vec![0])]);
    assert!(provider.saved.is_empty());
    assert!(m.shared.pending);
    assert_eq!(m.shared.used, 3);
    assert!(fs.has_shared_pages(first) && fs.has_shared_pages(second));

    provider.attempts.clear();
    provider.fail = Some((second, 5));
    assert_eq!(drain(&mut provider), Err(5));
    assert_eq!(provider.attempts, [(first, vec![0]), (second, vec![0])]);
    assert_eq!(provider.saved.len(), 1);
    assert_eq!(provider.saved[0].2[0], b'a');
    assert!(m.shared.pending);
    assert_eq!(m.shared.used, 3);
    assert!(fs.has_shared_pages(first) && fs.has_shared_pages(second));
    provider.fail = None;
    drain(&mut provider).unwrap();
    assert_eq!(provider.saved.len(), 2);
    assert_eq!(provider.saved[0].2[0], b'a');
    assert_eq!(provider.saved[1].2[0], b'c');

    m.release_idle(&mut fs);
    assert!(!m.shared.pending);
    assert_eq!(m.shared.used, 1);
    assert!(fs.has_shared_pages(first));
    assert!(!fs.has_shared_pages(second));
    m.destroy(space);
    m.release_idle(&mut fs);
    fs.release(first).unwrap();
    fs.release(second).unwrap();
    fs.assert_drained();
    m.assert_drained();
}
