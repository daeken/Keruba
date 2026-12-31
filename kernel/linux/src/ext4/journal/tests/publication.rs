//! Interrupt a single sync that replaces a live file, transfers the orphan
//! head and exchanges a nonempty directory with a file across parents.
use super::*;
use crate::vfs::{Node, disk::FsStats};

const OLD: &[u8] = b"prior\n";
const NEW: &[u8] = b"next\n";

fn create(fs: &mut Vfs<'_>, parent: Node, name: &[u8], data: &[u8]) -> Node {
    let node = fs
        .open(
            parent,
            name,
            OpenOptions {
                read: true,
                write: true,
                create: true,
                exclusive: true,
                mode: 0o644,
                ..OpenOptions::default()
            },
        )
        .unwrap();
    fs.write(node, 0, data, false).unwrap();
    node
}

struct Publication {
    initial: Disk,
    recorded: Recording,
    held: FsStats,
    prior: u64,
    next: u64,
}

fn record(source: Disk) -> Publication {
    let mut dev = Recording {
        disk: source,
        events: Vec::new(),
    };
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    fs.mount_ext4(ROOT, &mut dev, false).unwrap();
    fs.set_now(Timespec {
        sec: 1_700_000_100,
        nsec: 0,
    });
    let root = fs.lookup(ROOT, b"root", true).unwrap();
    let old = create(&mut fs, root, b"current", OLD);
    let a = fs.mkdir(root, b"a", 0o755, 0).unwrap();
    let b = fs.mkdir(root, b"b", 0o755, 0).unwrap();
    let tree = fs.mkdir(a, b"tree", 0o755, 0).unwrap();
    let child = create(&mut fs, tree, b"child", b"child\n");
    let file = create(&mut fs, b, b"item", b"file\n");
    fs.release(child).unwrap();
    fs.release(file).unwrap();

    let tmp = fs
        .tmpfile(
            root,
            OpenOptions {
                write: true,
                directory: true,
                mode: 0o644,
                ..OpenOptions::default()
            },
        )
        .unwrap()
        .node();
    fs.write(tmp, 0, NEW, false).unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    let prior = fs.stat(old).unwrap().ino;
    let next = fs.stat(tmp).unwrap().ino;
    assert_ne!(prior, next);
    assert_eq!(get32(&dev.disk.bytes, SUPER + 0xe8), next as u32);
    let held = fs.statfs(root).unwrap();
    let initial = Disk::new(dev.disk.bytes.clone());
    dev.events.clear();

    fs.link(tmp, root, b"pending").unwrap();
    fs.rename(root, b"pending", root, b"current").unwrap();
    fs.exchange(a, b"tree", b, b"item").unwrap().unwrap();
    fs.sync_ext4(&mut dev, &mut staging).unwrap();
    assert_eq!(fs.statfs(root).unwrap(), held);
    assert_eq!(get32(&dev.disk.bytes, SUPER + 0xe8), prior as u32);
    assert_eq!(fs.stat(old).unwrap().nlink, 0);
    assert_eq!(fs.regular(old).unwrap(), OLD);
    fs.release(old).unwrap();
    fs.release(tmp).unwrap();
    fs.assert_drained();
    // Simulate power loss without flushing those final closes.
    Publication {
        initial,
        recorded: dev,
        held,
        prior,
        next,
    }
}

fn check(view: &Disk, state: &Publication, committed: bool) {
    let mut disk = Disk::new(view.bytes.clone());
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut fs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    fs.mount_ext4(ROOT, &mut disk, false).unwrap();
    let root = fs.lookup(ROOT, b"root", true).unwrap();
    let lookup = |path| fs.lookup(root, path, true).unwrap();
    assert_eq!(fs.lookup(root, b"pending", true), Err(crate::ext4::ENOENT));
    let current = lookup(b"current");
    let identity = fs.stat(current).unwrap();
    assert_eq!(identity.nlink, 1);
    let (ino, data, tree, file, parent) = if committed {
        (
            state.next,
            NEW,
            b"b/item".as_slice(),
            b"a/tree".as_slice(),
            b"b",
        )
    } else {
        (
            state.prior,
            OLD,
            b"a/tree".as_slice(),
            b"b/item".as_slice(),
            b"a",
        )
    };
    assert_eq!(identity.ino, ino);
    assert_eq!(fs.regular(current).unwrap(), data);
    assert_eq!(fs.regular(lookup(file)).unwrap(), b"file\n");
    let tree = lookup(tree);
    let child = fs.lookup(tree, b"child", true).unwrap();
    assert_eq!(fs.regular(child).unwrap(), b"child\n");
    assert_eq!(fs.lookup(tree, b"..", true).unwrap(), lookup(parent));
    assert_eq!(
        fs.stat(lookup(b"a")).unwrap().nlink,
        if committed { 2 } else { 3 }
    );
    assert_eq!(
        fs.stat(lookup(b"b")).unwrap().nlink,
        if committed { 3 } else { 2 }
    );
    let free = fs.statfs(root).unwrap();
    assert_eq!(free.free, state.held.free + 1);
    assert_eq!(free.free_files, state.held.free_files + 1);
    fs.finish_ext4(&mut disk, &mut staging).unwrap();
    assert_eq!(get32(&disk.bytes, SUPER + 0xe8), 0);
    Volume::open(&mut disk).unwrap();
}

#[test]
#[ignore = "requires KERUBA_EXT4_JOURNAL_SOURCE and empty KERUBA_EXT4_PUBLISH_OUTPUT"]
fn recover_publication_and_exchange() {
    let mut source =
        Disk::new(fs::read(env::var_os("KERUBA_EXT4_JOURNAL_SOURCE").unwrap()).unwrap());
    let out = PathBuf::from(env::var_os("KERUBA_EXT4_PUBLISH_OUTPUT").unwrap());
    assert!(out.read_dir().unwrap().next().is_none());
    let log = Volume::open(&mut source).unwrap().journal.unwrap();
    let state = record(source);
    let mut view = Disk::new(state.initial.bytes.clone());
    let export = |point, disk: &Disk| {
        assert_ne!(get32(&disk.bytes, SUPER + 0x60) & RECOVER, 0);
        let header = log.block(0).unwrap() as usize * BLOCK_SIZE;
        assert_eq!(be(&disk.bytes, header + 28), 1);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out.join(point))
            .unwrap();
        file.write_all(&disk.bytes).unwrap();
    };

    let mut barriers = 0;
    let mut committed = false;
    let mut homes = 0;
    let mut writes = 0;
    check(&view, &state, false);
    for event in &state.recorded.events {
        match event {
            Event::Write(block, data) => {
                view.write(*block, data).unwrap();
                writes += 1;
                if log.contains(*block)
                    && be(data.as_ref(), 0) == MAGIC
                    && be(data.as_ref(), 4) == COMMIT
                {
                    assert_eq!(barriers, 2);
                    assert!(!committed);
                    committed = true;
                }
                if !log.contains(*block) {
                    assert_eq!(barriers, 3);
                    homes += 1;
                    if homes == 1 {
                        export("mid-checkpoint.img", &view);
                    }
                }
                check(&view, &state, committed);
            }
            Event::Flush => {
                barriers += 1;
                match barriers {
                    2 => export("before-commit.img", &view),
                    3 => export("after-commit.img", &view),
                    _ => {}
                }
            }
        }
    }
    assert!(committed && homes >= 5);
    assert_eq!(barriers, 5);
    assert!(view.bytes == state.recorded.disk.bytes);
    std::println!("checked initial state and {writes} publication writes, {homes} home blocks");
}
