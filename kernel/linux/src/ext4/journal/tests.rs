use super::*;
use crate::ext4::{SUPER, Volume, tests::Disk};
use std::{env, fs};

mod publication;
mod replay;

#[test]
fn super_checksum_zeroes_only_its_own_word() {
    let mut header = [0x5a; SUPER_SIZE];
    let sum = checksum(!0, &header, SUPER_SUM);
    header[SUPER_SUM..SUPER_SUM + 4].copy_from_slice(&sum.to_be_bytes());
    assert_eq!(checksum(!0, &header, SUPER_SUM), sum);
    for offset in [0, SUPER_SUM - 1, SUPER_SUM + 4, SUPER_SIZE - 1] {
        header[offset] ^= 1;
        assert_ne!(checksum(!0, &header, SUPER_SUM), sum);
        header[offset] ^= 1;
    }
}

#[test]
#[ignore = "requires clean mke2fs or Linux journal images"]
fn clean_internal_journals() {
    let images = env::var_os("KERUBA_EXT4_JOURNAL_IMAGES").expect("colon-separated paths");
    for path in env::split_paths(&images) {
        let mut disk = Disk::new(fs::read(&path).unwrap());
        let volume = Volume::open(&mut disk).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let log = volume.journal.unwrap();
        assert!(log.empty());
        assert_eq!(
            volume.blocks() - volume.data_blocks(),
            get32(&disk.bytes, SUPER + 0x248)
        );
        assert!(volume.stat(&mut disk, INO).is_err());
        let first = log.runs[0].physical;
        for field in [0, 4, 12, 16, 20, 28, 32, 40, 48, 64, SUPER_SUM] {
            disk.block(first)[field + 3] ^= 1;
            assert!(Volume::open(&mut disk).is_err(), "JBD2 field at {field}");
            disk.block(first)[field + 3] ^= 1;
        }
        assert!(disk.writes.is_empty());
        assert_eq!(disk.flushes, 0);
    }
}

use super::super::Block;
use crate::vfs::{OpenOptions, ROOT, Timespec, Vfs};
use std::{boxed::Box, io::Write, path::PathBuf, vec, vec::Vec};

const LOGGED: &[u8] = b"\xc0\x3b\x39\x98keruba-commit\n";

enum Event {
    Write(u32, Box<Block>),
    Flush,
}

struct Recording {
    disk: Disk,
    events: Vec<Event>,
}

impl Device for Recording {
    fn blocks(&self) -> u64 {
        self.disk.blocks()
    }

    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32> {
        self.disk.read(block, dst)
    }

    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        self.disk.write(block, src)?;
        self.events.push(Event::Write(block, Box::new(*src)));
        Ok(())
    }

    fn flush(&mut self) -> Result<(), i32> {
        self.disk.flush()?;
        self.events.push(Event::Flush);
        Ok(())
    }
}

fn record_create(bytes: &[u8], data: &[u8]) -> Recording {
    let mut recording = Recording {
        disk: Disk::new(bytes.to_vec()),
        events: Vec::new(),
    };
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; data.len().div_ceil(BLOCK_SIZE) + 64];
    vfs.mount_ext4(ROOT, &mut recording, false).unwrap();
    vfs.set_now(Timespec {
        sec: 1_700_000_100,
        nsec: 0,
    });
    let file = vfs
        .open(
            ROOT,
            b"root/logged",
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
    vfs.write(file, 0, data, false).unwrap();
    vfs.release(file).unwrap();
    vfs.sync_ext4(&mut recording, &mut staging).unwrap();
    vfs.finish_ext4(&mut recording, &mut staging).unwrap();
    recording
}

#[test]
#[ignore = "requires KERUBA_EXT4_JOURNAL_SOURCE and empty KERUBA_EXT4_JOURNAL_OUTPUT"]
fn checkpoint_images() {
    let source = env::var_os("KERUBA_EXT4_JOURNAL_SOURCE").unwrap();
    let out = PathBuf::from(env::var_os("KERUBA_EXT4_JOURNAL_OUTPUT").unwrap());
    assert!(out.read_dir().unwrap().next().is_none());
    let mut view = Disk::new(fs::read(source).unwrap());
    let log = Volume::open(&mut view).unwrap().journal.unwrap();
    let recording = record_create(&view.bytes, LOGGED);
    let export = |name: &str, disk: &Disk| {
        assert_ne!(get32(&disk.bytes, SUPER + 0x60) & 4, 0);
        let header = log.block(0).unwrap() as usize * BLOCK_SIZE;
        assert_eq!(be(&disk.bytes, header + 28), 1);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out.join(name))
            .unwrap();
        file.write_all(&disk.bytes).unwrap();
    };
    let mut barriers = 0;
    let mut checkpointed = 0;
    for event in &recording.events {
        match event {
            Event::Write(block, data) => {
                view.write(*block, data).unwrap();
                if barriers == 4 {
                    assert!(!log.contains(*block));
                    checkpointed += 1;
                    if checkpointed == 1 {
                        export("mid-checkpoint.img", &view);
                    }
                }
            }
            Event::Flush => {
                barriers += 1;
                match barriers {
                    3 => export("before-commit.img", &view),
                    4 => export("after-commit.img", &view),
                    _ => {}
                }
            }
        }
    }
    assert!(checkpointed > 1);
    assert!(barriers >= 7);
    assert!(view.bytes == recording.disk.bytes);
    Volume::open(&mut view).unwrap();
}

fn recover(disk: &mut Disk, expected: Option<&[u8]>) {
    let mut ram = vec![0; 12 * 1024 * 1024];
    let mut vfs = Vfs::new(&mut ram);
    let mut staging = vec![[0; BLOCK_SIZE]; 64];
    vfs.mount_ext4(ROOT, disk, false).unwrap();
    let name = vfs.lookup(ROOT, b"root/logged", true);
    if let Some(bytes) = expected {
        assert!(vfs.regular(name.unwrap()).unwrap() == bytes);
    } else {
        assert_eq!(name, Err(crate::ext4::ENOENT));
    }
    vfs.finish_ext4(disk, &mut staging).unwrap();
    assert_eq!(get32(&disk.bytes, SUPER + 0x60) & RECOVER, 0);
    Volume::open(disk).unwrap();
}

#[test]
#[ignore = "requires a fresh KERUBA_EXT4_JOURNAL_SOURCE boot image"]
fn recover_every_write_prefix() {
    let mut prefix =
        Disk::new(fs::read(env::var_os("KERUBA_EXT4_JOURNAL_SOURCE").unwrap()).unwrap());
    let log = Volume::open(&mut prefix).unwrap().journal.unwrap();
    let recorded = record_create(&prefix.bytes, LOGGED);
    let mut committed = false;
    let mut tested = 0;
    for event in &recorded.events {
        if let Event::Write(block, bytes) = event {
            if log.contains(*block)
                && be(bytes.as_ref(), 0) == MAGIC
                && be(bytes.as_ref(), 4) == COMMIT
            {
                assert!(!committed);
                committed = true;
            }
            prefix.write(*block, bytes).unwrap();
            let mut copy = Disk::new(prefix.bytes.clone());
            if get32(&copy.bytes, SUPER + 0x60) & RECOVER != 0 {
                assert!(matches!(
                    Volume::mount_with(&mut copy, true, |_, _| Ok(())),
                    Err(crate::ext4::EROFS)
                ));
                assert!(copy.writes.is_empty());
            }
            recover(&mut copy, committed.then_some(LOGGED));
            tested += 1;
        }
    }
    assert!(committed);
    assert!(tested > 12);
    std::println!("recovered {tested} disk-write prefixes");
}

#[test]
#[ignore = "requires Linux KERUBA_EXT4_JOURNAL_FORCED images"]
fn recover_linux_journal() {
    let images = env::var_os("KERUBA_EXT4_JOURNAL_FORCED").unwrap();
    for path in env::split_paths(&images) {
        let mut disk = Disk::new(fs::read(&path).unwrap());
        assert_ne!(get32(&disk.bytes, SUPER + 0x60) & RECOVER, 0);
        let mut ram = vec![0; 8 * 1024 * 1024];
        let mut vfs = Vfs::new(&mut ram);
        vfs.mount_ext4(ROOT, &mut disk, false)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let file = vfs.lookup(ROOT, b"root/journal/content", true).unwrap();
        assert_eq!(vfs.regular(file).unwrap(), b"journal-linux-write\n");
        assert_eq!(vfs.lookup(ROOT, b"root/journal/hard", true), Ok(file));
        assert_eq!(vfs.stat(file).unwrap().mode & 0o777, 0o640);
        vfs.finish_ext4(&mut disk, &mut [[0; BLOCK_SIZE]; 16])
            .unwrap();
        Volume::open(&mut disk).unwrap();
    }
}

fn committed_copy(source: &[u8], data: &[u8]) -> Disk {
    let recording = record_create(source, data);
    let mut disk = Disk::new(source.to_vec());
    let mut flushed = 0;
    for event in recording.events {
        match event {
            Event::Write(block, bytes) => disk.write(block, &bytes).unwrap(),
            Event::Flush => {
                flushed += 1;
                if flushed == 4 {
                    disk.writes.clear();
                    return disk;
                }
            }
        }
    }
    panic!("missing commit barrier");
}

#[test]
#[ignore = "requires a fresh KERUBA_EXT4_JOURNAL_SOURCE boot image"]
fn recover_multiple_descriptors_and_ordered_data() {
    let source = fs::read(env::var_os("KERUBA_EXT4_JOURNAL_SOURCE").unwrap()).unwrap();
    for n in [260, 1100] {
        let mut bytes = vec![0; n * BLOCK_SIZE];
        for (i, block) in bytes.as_chunks_mut::<BLOCK_SIZE>().0.iter_mut().enumerate() {
            block.fill(i as u8);
            set(block, 0, MAGIC);
            set(block, 4, i as u32);
        }
        let mut copy = committed_copy(&source, &bytes);
        let log = Journal::load(
            &mut copy,
            &source[SUPER..2 * SUPER],
            get32(&source, SUPER + 4),
        )
        .unwrap();
        let second = log.block(1 + 1 + 254).unwrap();
        if n == 260 {
            assert_eq!(be(copy.block(second), 4), DESCRIPTOR);
        } else {
            assert!(u32::try_from(n).unwrap() > log.len);
        }
        recover(&mut copy, Some(&bytes));
    }
}

#[test]
#[ignore = "requires a fresh KERUBA_EXT4_JOURNAL_SOURCE boot image"]
fn recover_checkpoint_can_be_interrupted_again() {
    let source = fs::read(env::var_os("KERUBA_EXT4_JOURNAL_SOURCE").unwrap()).unwrap();
    let mut partial = committed_copy(&source, LOGGED);
    let mut replay = Recording {
        disk: Disk::new(partial.bytes.clone()),
        events: Vec::new(),
    };
    Volume::mount_with(&mut replay, false, |_, _| Ok(())).unwrap();
    assert!(replay.events.len() > 3);
    for event in replay.events {
        if let Event::Write(block, bytes) = event {
            partial.write(block, &bytes).unwrap();
            recover(&mut Disk::new(partial.bytes.clone()), Some(LOGGED));
        }
    }
}

#[test]
#[ignore = "requires a fresh KERUBA_EXT4_JOURNAL_SOURCE boot image"]
fn recover_checks_before_checkpointing() {
    let source = fs::read(env::var_os("KERUBA_EXT4_JOURNAL_SOURCE").unwrap()).unwrap();
    let mut disk = committed_copy(&source, LOGGED);
    let log = Journal::load(
        &mut disk,
        &source[SUPER..2 * SUPER],
        get32(&source, SUPER + 4),
    )
    .unwrap();
    let commit = (1..log.len)
        .map(|n| log.block(n).unwrap())
        .find(|&block| be(disk.block(block), 0) == MAGIC && be(disk.block(block), 4) == COMMIT)
        .unwrap();
    // A failed namespace import also leaves the log available to a later boot.
    let rejected = Volume::mount_with(&mut disk, false, |_, _| Err(crate::ext4::ENOSPC));
    assert!(matches!(rejected, Err(crate::ext4::ENOSPC)));
    assert!(disk.writes.is_empty());
    for block in [
        log.block(0).unwrap(),
        log.block(1).unwrap(),
        log.block(2).unwrap(),
        commit,
    ] {
        disk.block(block)[120] ^= 1;
        assert!(matches!(
            Volume::mount_with(&mut disk, false, |_, _| Ok(())),
            Err(EIO)
        ));
        assert!(disk.writes.is_empty());
        disk.block(block)[120] ^= 1;
    }
    recover(&mut disk, Some(LOGGED));
}
