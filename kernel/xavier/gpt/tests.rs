extern crate std;

use self::std::{collections::BTreeMap, vec, vec::Vec};
use super::*;

const DISK: u64 = 8_000_000_000;
const PRIMARY_ARRAY: u64 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ReadError {
    Missing,
}

struct Disk {
    sectors: u64,
    blocks: BTreeMap<u64, Sector>,
    reads: Vec<u64>,
}

impl Disk {
    fn new(sectors: u64) -> Self {
        Self {
            sectors,
            blocks: BTreeMap::new(),
            reads: Vec::new(),
        }
    }

    fn install(&mut self, source: Source, entry_size: usize, entries: &[u8]) {
        let last = self.sectors - 1;
        let array_sectors = entries.len().div_ceil(SECTOR_BYTES) as u64;
        let backup_array = last - array_sectors - 3;
        let (header_at, other, array_at) = match source {
            Source::Primary => (1, last, PRIMARY_ARRAY),
            Source::Backup => (last, 1, backup_array),
        };
        let mut header = [0; SECTOR_BYTES];
        header[..8].copy_from_slice(b"EFI PART");
        put32(&mut header, 8, 0x0001_0000);
        put32(&mut header, 12, HEADER_BYTES as u32);
        put64(&mut header, 24, header_at);
        put64(&mut header, 32, other);
        put64(&mut header, 40, PRIMARY_ARRAY + array_sectors + 3);
        put64(&mut header, 48, backup_array - 1);
        header[56] = 0x42;
        put64(&mut header, 72, array_at);
        put32(&mut header, 80, (entries.len() / entry_size) as u32);
        put32(&mut header, 84, entry_size as u32);
        put32(&mut header, 88, crc32(entries));
        seal(&mut header);
        self.blocks.insert(header_at, header);
        for (index, bytes) in entries.chunks(SECTOR_BYTES).enumerate() {
            let mut sector = [0xa6; SECTOR_BYTES];
            sector[..bytes.len()].copy_from_slice(bytes);
            self.blocks.insert(array_at + index as u64, sector);
        }
    }

    fn both(&mut self, entry_size: usize, entries: &[u8]) {
        self.install(Source::Primary, entry_size, entries);
        self.install(Source::Backup, entry_size, entries);
    }

    fn parse(&mut self, out: &mut [Partition]) -> Result<Table, Error<ReadError>> {
        read(self.sectors, out, |lba, buffer| {
            assert!(lba < self.sectors);
            self.reads.push(lba);
            *buffer = *self.blocks.get(&lba).ok_or(ReadError::Missing)?;
            Ok(())
        })
    }
}

fn put32(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn seal(header: &mut Sector) {
    let size = word32(header, 12) as usize;
    put32(header, 16, 0);
    let sum = crc32(&header[..size]);
    put32(header, 16, sum);
}

fn entry(entries: &mut [u8], size: usize, slot: usize, first: u64, last: u64, name: &str) {
    let out = &mut entries[slot * size..(slot + 1) * size];
    out[..16].copy_from_slice(&[0x52; 16]);
    put32(out, 16, slot as u32 + 1);
    put64(out, 32, first);
    put64(out, 40, last);
    put64(out, 48, 1 << 60);
    for (dst, unit) in out[56..128].chunks_exact_mut(2).zip(name.encode_utf16()) {
        dst.copy_from_slice(&unit.to_le_bytes());
    }
}

#[test]
fn crc_matches_ieee_reference_vectors_and_streaming_updates() {
    assert_eq!(crc32(&[]), 0);
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(crc32(&[0; 32]), 0x190a_55ad);
    let state = crc_update(CRC_INIT, b"1234");
    assert_eq!(!crc_update(state, b"56789"), 0xcbf4_3926);
}

#[test]
fn prefers_primary_and_keeps_large_lbas_and_slot_order() {
    let mut disk = Disk::new(DISK);
    let mut array = [0; 3 * ENTRY_BYTES];
    entry(
        &mut array,
        ENTRY_BYTES,
        0,
        7_000_000_000,
        7_000_000_200,
        "high",
    );
    entry(&mut array, ENTRY_BYTES, 2, 1_048_576, 1_048_600, "second");
    disk.install(Source::Primary, ENTRY_BYTES, &array);
    entry(
        &mut array,
        ENTRY_BYTES,
        0,
        6_000_000_000,
        6_000_000_200,
        "backup",
    );
    disk.install(Source::Backup, ENTRY_BYTES, &array);
    let mut out = [Partition::EMPTY; 3];
    let table = disk.parse(&mut out).unwrap();
    assert_eq!(
        table,
        Table {
            source: Source::Primary,
            count: 2,
            written: 2
        }
    );
    assert!(!table.truncated());
    assert_eq!(out[0].first_lba, 7_000_000_000);
    assert_eq!(out[0].last_lba, 7_000_000_200);
    assert_eq!(out[0].type_guid, [0x52; 16]);
    assert_eq!(&out[0].unique_guid[..4], &[1, 0, 0, 0]);
    assert_eq!(out[0].attributes, 1 << 60);
    assert_eq!(
        out[0].name(),
        ['h' as u16, 'i' as u16, 'g' as u16, 'h' as u16]
    );
    assert_eq!(out[1].index, 3);
    assert_eq!(out[2], Partition::EMPTY);
    // Three 128-byte entries leave sector padding excluded from the CRC.
    assert_eq!(disk.reads, [1, PRIMARY_ARRAY]);
}

#[test]
fn backs_up_on_bad_primary_checksum_or_sector_io() {
    let mut disk = Disk::new(DISK);
    let mut array = vec![0; 8 * ENTRY_BYTES];
    entry(&mut array, ENTRY_BYTES, 0, 256, 511, "first");
    entry(&mut array, ENTRY_BYTES, 7, 512, 767, "last");
    disk.both(ENTRY_BYTES, &array);
    let good = disk.blocks[&1];
    let mut out = [Partition::EMPTY; 4];

    disk.blocks.get_mut(&1).unwrap()[16] ^= 1;
    assert_eq!(disk.parse(&mut out).unwrap().source, Source::Backup);
    assert_eq!(out[0].first_lba, 256);
    assert_eq!(out[1].index, 8);

    disk.blocks.insert(1, good);
    disk.blocks.get_mut(&(PRIMARY_ARRAY + 1)).unwrap()[3 * ENTRY_BYTES + 48] ^= 1;
    disk.reads.clear();
    assert_eq!(disk.parse(&mut out).unwrap().source, Source::Backup);
    assert_eq!(
        &disk.reads[..4],
        &[1, PRIMARY_ARRAY, PRIMARY_ARRAY + 1, DISK - 1]
    );

    disk.blocks.remove(&(PRIMARY_ARRAY + 1));
    assert_eq!(disk.parse(&mut out).unwrap().source, Source::Backup);
    assert_eq!(out[2..], [Partition::EMPTY; 2]);
}

#[test]
fn supports_extended_entries_and_high_backup_offsets() {
    let mut disk = Disk::new(u64::MAX);
    let size = 1024;
    let mut array = vec![0; 2 * size];
    let end = disk.sectors;
    entry(&mut array, size, 1, end - 600, end - 500, "extended");
    array[size + 639] = 0x9e;
    disk.install(Source::Backup, size, &array);
    let mut out = [Partition::EMPTY];
    let table = disk.parse(&mut out).unwrap();
    assert_eq!(
        table,
        Table {
            source: Source::Backup,
            count: 1,
            written: 1
        }
    );
    assert_eq!(out[0].index, 2);
    assert_eq!(out[0].first_lba, u64::MAX - 600);
    assert_eq!(out[0].last_lba, u64::MAX - 500);
    assert_eq!(disk.reads.len(), 6);
    assert_eq!(disk.reads[1], u64::MAX - 1);
}

#[test]
fn counts_all_entries_even_with_a_small_or_empty_output_slice() {
    let mut disk = Disk::new(DISK);
    let mut array = vec![0; 193 * ENTRY_BYTES];
    for i in 0..193 {
        let first = 5000 + 32 * (192 - i as u64);
        entry(&mut array, ENTRY_BYTES, i, first, first + 31, "part");
    }
    disk.both(ENTRY_BYTES, &array);
    let mut out = [Partition::EMPTY; 7];
    let table = disk.parse(&mut out).unwrap();
    assert_eq!(
        table,
        Table {
            source: Source::Primary,
            count: 193,
            written: 7
        }
    );
    assert!(table.truncated());
    assert_eq!(out.map(|entry| entry.index), [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(out[0].first_lba, 5000 + 32 * 192);
    assert_eq!(disk.parse(&mut []).unwrap().count, 193);
}

#[test]
fn refuses_late_entries_outside_the_usable_range() {
    let mut disk = Disk::new(DISK);
    let mut array = vec![0; 128 * ENTRY_BYTES];
    entry(&mut array, ENTRY_BYTES, 0, 300, 400, "okay");
    entry(
        &mut array,
        ENTRY_BYTES,
        127,
        DISK - 2,
        DISK - 2,
        "over the limit",
    );
    disk.both(ENTRY_BYTES, &array);
    let mut out = [Partition::EMPTY; 1];
    assert_eq!(
        disk.parse(&mut out),
        Err(Error {
            primary: Problem::Entry(128),
            backup: Problem::Entry(128)
        })
    );
    assert_eq!(out, [Partition::EMPTY]);
}

#[test]
fn detects_conflicts_between_omitted_entries_in_different_batches() {
    let mut disk = Disk::new(DISK);
    let mut array = vec![0; 22 * ENTRY_BYTES];
    for i in 0..22 {
        let first = 1000 + 40 * i as u64;
        entry(&mut array, ENTRY_BYTES, i, first, first + 39, "p");
    }
    // Entries 13 and 22 are outside the output slice and across validation batches.
    put64(&mut array[21 * ENTRY_BYTES..], 32, 1_519);
    disk.both(ENTRY_BYTES, &array);
    let mut out = [Partition::EMPTY; 2];
    assert_eq!(
        disk.parse(&mut out),
        Err(Error {
            primary: Problem::Conflict {
                first: 13,
                second: 22
            },
            backup: Problem::Conflict {
                first: 13,
                second: 22
            },
        })
    );
    assert_eq!(out, [Partition::EMPTY; 2]);

    entry(&mut array, ENTRY_BYTES, 21, 1_840, 1_879, "p");
    put32(&mut array[21 * ENTRY_BYTES..], 16, 13);
    disk.both(ENTRY_BYTES, &array);
    assert_eq!(
        disk.parse(&mut out),
        Err(Error {
            primary: Problem::Conflict {
                first: 13,
                second: 22
            },
            backup: Problem::Conflict {
                first: 13,
                second: 22
            },
        })
    );
}

#[test]
fn rejects_inconsistent_headers_without_following_invalid_lbas() {
    let mut disk = Disk::new(DISK);
    let mut array = [0; ENTRY_BYTES];
    entry(&mut array, ENTRY_BYTES, 0, 256, 511, "first");
    disk.both(ENTRY_BYTES, &array);
    let good = disk.blocks[&1];
    let backup = disk.blocks[&(DISK - 1)];
    let mut out = [Partition::EMPTY];

    for (offset, bad) in [
        (24, 2),
        (32, DISK - 2),
        (40, DISK - 2),
        (48, DISK - 1),
        (72, 1),
        (72, u64::MAX),
        (72, 1024),
    ] {
        let mut header = good;
        put64(&mut header, offset, bad);
        seal(&mut header);
        disk.blocks.insert(1, header);
        disk.reads.clear();
        assert_eq!(disk.parse(&mut out).unwrap().source, Source::Backup);
        assert_eq!(&disk.reads[..2], &[1, DISK - 1]);
    }

    let mut primary = good;
    put32(&mut primary, 84, 384);
    seal(&mut primary);
    disk.blocks.insert(1, primary);
    let mut wrong_side = backup;
    put64(&mut wrong_side, 72, PRIMARY_ARRAY);
    seal(&mut wrong_side);
    disk.blocks.insert(DISK - 1, wrong_side);
    assert_eq!(
        disk.parse(&mut out),
        Err(Error {
            primary: Problem::Header,
            backup: Problem::Header
        })
    );
}

#[test]
fn reports_both_read_errors_and_can_return_an_empty_valid_table() {
    let mut disk = Disk::new(100);
    let mut out = [Partition::EMPTY];
    assert_eq!(
        disk.parse(&mut out),
        Err(Error {
            primary: Problem::Read {
                lba: 1,
                error: ReadError::Missing
            },
            backup: Problem::Read {
                lba: 99,
                error: ReadError::Missing
            },
        })
    );
    disk.install(Source::Primary, ENTRY_BYTES, &[0; ENTRY_BYTES]);
    assert_eq!(
        disk.parse(&mut out).unwrap(),
        Table {
            source: Source::Primary,
            count: 0,
            written: 0
        }
    );
    let mut too_short = Disk::new(5);
    assert_eq!(
        too_short.parse(&mut out),
        Err(Error {
            primary: Problem::Header,
            backup: Problem::Header
        })
    );
    assert!(too_short.reads.is_empty());
}

#[test]
fn xavier_emmc_never_returns_the_first_backup_array_sector() {
    const CAPACITY: u64 = 61_079_552;
    const ARRAY: u64 = CAPACITY - 33;
    let mut disk = Disk::new(CAPACITY);
    let mut entries = vec![0; 128 * ENTRY_BYTES];
    entry(&mut entries, ENTRY_BYTES, 0, 40, 58_720_295, "APP");
    for end in [ARRAY - 1, ARRAY] {
        entry(&mut entries, ENTRY_BYTES, 41, 60_414_640, end, "last");
        disk.both(ENTRY_BYTES, &entries);
        for i in 0..32 {
            disk.blocks
                .insert(ARRAY + i, disk.blocks[&(PRIMARY_ARRAY + i)]);
        }
        for lba in [1, CAPACITY - 1] {
            let h = disk.blocks.get_mut(&lba).unwrap();
            put64(h, 40, 40);
            put64(h, 48, ARRAY);
            if lba != 1 {
                put64(h, 72, ARRAY);
            }
            seal(h);
        }
        let mut out = [Partition::EMPTY; 2];
        if end == ARRAY {
            assert_eq!(
                disk.parse(&mut out),
                Err(Error {
                    primary: Problem::Entry(42),
                    backup: Problem::Entry(42)
                })
            );
            assert_eq!(out, [Partition::EMPTY; 2]);
        } else {
            assert_eq!(disk.parse(&mut out).unwrap().source, Source::Primary);
            assert_eq!(out[1].last_lba, ARRAY - 1);
            disk.blocks.remove(&1);
            assert_eq!(disk.parse(&mut out).unwrap().source, Source::Backup);
            assert_eq!(out[1].last_lba, ARRAY - 1);
        }
    }
}
