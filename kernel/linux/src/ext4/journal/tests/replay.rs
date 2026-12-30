//! Positive replay cases with the checksummed Linux JBD2 wire layout.
use super::super::{
    COMMIT, CSUM_V3_64_REVOKE, DESCRIPTOR, ESCAPE, HEADER, Journal, LAST, MAGIC, RECOVER, REVOKE,
    SAME_UUID, TAG_SIZE, UUID_SIZE, be, crc32c, set,
};
use super::{record_create, recover};
use crate::ext4::{BLOCK_SIZE, Block, Checksums, SUPER, Volume, get32, put32, tests::Disk};
use crate::vfs::{ROOT, Vfs};
use std::{env, fs, vec};

const FILE_BLOCKS: usize = 3;

struct Fixture {
    disk: Disk,
    journal: Journal,
    home: [u32; FILE_BLOCKS],
    contents: [Block; FILE_BLOCKS],
}

fn clean_file() -> Fixture {
    let source = fs::read(env::var_os("KERUBA_EXT4_JOURNAL_SOURCE").unwrap()).unwrap();
    let contents = [[0x61; BLOCK_SIZE], [0x62; BLOCK_SIZE], [0x63; BLOCK_SIZE]];
    let mut disk = record_create(&source, contents.as_flattened()).disk;
    let volume = Volume::open(&mut disk).unwrap();
    let ino = {
        let mut ram = vec![0; 12 * 1024 * 1024];
        let mut vfs = Vfs::new(&mut ram);
        vfs.mount_ext4(ROOT, &mut disk, true).unwrap();
        let node = vfs.lookup(ROOT, b"root/logged", true).unwrap();
        u32::try_from(vfs.stat(node).unwrap().ino).unwrap()
    };
    let inode = volume.load_inode(&mut disk, ino).unwrap();
    let map = volume
        .map(&mut disk, ino, &inode, inode.metadata().unwrap())
        .unwrap();
    let home = core::array::from_fn(|i| {
        let (physical, unwritten) = map.physical(i as u32).unwrap();
        assert!(!unwritten);
        physical
    });
    disk.writes.clear();
    Fixture {
        disk,
        journal: volume.journal.unwrap(),
        home,
        contents,
    }
}

// Build a short Linux-format log over an already consistent home image.
// The synchronous writer cannot produce several outstanding transactions
// or revoke blocks, so use the v3/64-bit wire records directly.
struct Log<'a> {
    disk: &'a mut Disk,
    journal: Journal,
    cursor: u32,
}

impl<'a> Log<'a> {
    fn new(disk: &'a mut Disk, journal: Journal, start: u32, sequence: u32) -> Self {
        let sb = &mut disk.block(0)[SUPER..2 * SUPER];
        put32(sb, 0x60, get32(sb, 0x60) | RECOVER);
        assert!(Checksums::seal_super(sb));
        let header: &mut Block = disk.block(journal.block(0).unwrap()).try_into().unwrap();
        set(header, 40, CSUM_V3_64_REVOKE);
        Journal::update_header(header, sequence, start);
        Self {
            disk,
            journal,
            cursor: start,
        }
    }

    fn take_slot(&mut self) -> u32 {
        let physical = self.journal.block(self.cursor).unwrap();
        self.cursor += 1;
        if self.cursor == self.journal.len {
            self.cursor = 1;
        }
        physical
    }

    fn append(&mut self, bytes: &Block) {
        let block = self.take_slot();
        self.disk.block(block).copy_from_slice(bytes);
    }

    fn descriptor(&mut self, sequence: u32, updates: &[(u32, &Block)]) {
        assert!(!updates.is_empty());
        let slot = self.take_slot();
        let mut desc = record(DESCRIPTOR, sequence);
        let seed = self.journal.seed();
        let payload_seed = crc32c(seed, &sequence.to_be_bytes());
        let mut offset = HEADER;
        for (i, &(home, original)) in updates.iter().enumerate() {
            let mut payload = *original;
            let mut flags = if i == 0 { 0 } else { SAME_UUID };
            if i + 1 == updates.len() {
                flags |= LAST;
            }
            if be(&payload, 0) == MAGIC {
                flags |= ESCAPE;
                set(&mut payload, 0, 0);
            }
            set(&mut desc, offset, home);
            set(&mut desc, offset + 4, flags);
            set(&mut desc, offset + 12, crc32c(payload_seed, &payload));
            offset += TAG_SIZE;
            if i == 0 {
                // Linux's internal-journal tag carries a zero owner UUID.
                offset += UUID_SIZE;
            }
            self.append(&payload);
        }
        let sum = crc32c(seed, &desc);
        set(&mut desc, BLOCK_SIZE - 4, sum);
        self.disk.block(slot).copy_from_slice(&desc);
    }

    fn revoke(&mut self, sequence: u32, homes: &[u32]) {
        let mut revoke = record(REVOKE, sequence);
        let mut offset = HEADER + 4;
        for &home in homes {
            set(&mut revoke, offset + 4, home);
            offset += 8;
        }
        set(&mut revoke, HEADER, offset as u32);
        let sum = crc32c(self.journal.seed(), &revoke);
        set(&mut revoke, BLOCK_SIZE - 4, sum);
        self.append(&revoke);
    }

    fn commit(&mut self, sequence: u32) {
        let mut commit = record(COMMIT, sequence);
        set(&mut commit, 52, 1_700_000_100);
        let sum = crc32c(self.journal.seed(), &commit);
        set(&mut commit, 16, sum);
        self.append(&commit);
    }
}

fn record(kind: u32, sequence: u32) -> Block {
    let mut record = [0; BLOCK_SIZE];
    set(&mut record, 0, MAGIC);
    set(&mut record, 4, kind);
    set(&mut record, 8, sequence);
    record
}

#[test]
#[ignore = "requires a fresh KERUBA_EXT4_JOURNAL_SOURCE boot image"]
fn recover_wrapped_transactions_through_sequence_rollover() {
    let mut fixture = clean_file();
    let mut log = Log::new(
        &mut fixture.disk,
        fixture.journal,
        fixture.journal.len - 1,
        u32::MAX,
    );
    // The last ring block holds the first descriptor. Its escaped data
    // starts at slot 1, and slot 0 remains the journal superblock.
    fixture.contents[0].fill(0x81);
    set(&mut fixture.contents[0], 0, MAGIC);
    log.descriptor(u32::MAX, &[(fixture.home[0], &fixture.contents[0])]);
    log.commit(u32::MAX);
    fixture.contents[1].fill(0x82);
    log.descriptor(0, &[(fixture.home[1], &fixture.contents[1])]);
    log.commit(0);
    log.append(&[0; BLOCK_SIZE]);
    recover(&mut fixture.disk, Some(fixture.contents.as_flattened()));
}

#[test]
#[ignore = "requires a fresh KERUBA_EXT4_JOURNAL_SOURCE boot image"]
fn recover_committed_revokes_without_discarding_later_redo() {
    let mut fixture = clean_file();
    let mut log = Log::new(&mut fixture.disk, fixture.journal, 1, 41);
    // The first two home blocks hold ordered file data after reuse. The
    // previous allocation's logged writes must stay revoked on replay.
    fixture.contents[2].fill(0x83);
    log.descriptor(
        41,
        &[
            (fixture.home[0], &[0x91; BLOCK_SIZE]),
            (fixture.home[1], &[0x92; BLOCK_SIZE]),
            (fixture.home[2], &fixture.contents[2]),
        ],
    );
    log.commit(41);
    log.revoke(42, &fixture.home[..2]);
    log.commit(42);

    fixture.contents[1].fill(0x84);
    log.descriptor(43, &[(fixture.home[1], &fixture.contents[1])]);
    log.commit(43);
    // A crash after writing the next revoke without its commit leaves the
    // previously committed third block visible.
    log.revoke(44, &fixture.home[2..]);
    log.append(&[0; BLOCK_SIZE]);
    recover(&mut fixture.disk, Some(fixture.contents.as_flattened()));
    assert!(!fixture.disk.writes.contains(&fixture.home[0]));
}
