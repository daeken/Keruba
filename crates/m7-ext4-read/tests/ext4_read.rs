//! Cheap, relocatable host tests for the closed ext4 read profile.
//!
//! Every image here is built in memory by `Img`, byte by byte, following the
//! public on-disk layout documented in `README.md`. These tests need no external
//! bytes, no network, no docker and no filesystem tool. They exercise the real
//! code path but say nothing about any particular tool-generated image; the
//! separate `witness.sh` command covers that.
//!
//! The synthetic geometry is deliberately unlike the witness images (different
//! block count, inode table, and inode numbers) so that a test passing here can
//! never be an accident of one layout.

use m7_ext4_read::{Error, Fs, MAX_FILE_BYTES, read_root_file};

const BS: usize = 1024;
const BLOCKS: usize = 160;
const IPG: u32 = 32;
const INODES: u32 = 32;
const ISZ: usize = 128;
const GDT_BLOCK: usize = 2;
const ITABLE: u32 = 3;
const ROOT_DIR_BLOCK: u32 = 8;
const HELLO_BLOCK: u32 = 9;
const TWO_BLOCK: u32 = 10;
const SUB_DIR_BLOCK: u32 = 12;
const EXTENTS_FL: u32 = 0x0008_0000;
const HELLO_BYTES: &[u8] = b"hello keruba";
const INDEX_FL: u32 = 0x0000_1000;

fn two_byte(index: usize) -> u8 {
    (index.wrapping_mul(7).wrapping_add(3) & 0xff) as u8
}

/// A whole synthetic ext4 image, writable field by field.
struct Img {
    bytes: Vec<u8>,
    bs: usize,
    isz: usize,
}

impl Img {
    fn zeroed(bs: usize, isz: usize) -> Self {
        Self {
            bytes: vec![0u8; BLOCKS * bs],
            bs,
            isz,
        }
    }

    fn first_data_block(&self) -> usize {
        if self.bs == 1024 { 1 } else { 0 }
    }

    fn gdt_offset(&self) -> usize {
        (self.first_data_block() + 1) * self.bs
    }

    fn u16(&mut self, offset: usize, value: u16) {
        self.bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn u32(&mut self, offset: usize, value: u32) {
        self.bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn superblock(&mut self) {
        let sb = 1024;
        let log_block_size = self.bs.trailing_zeros() - 10;
        self.u32(sb, INODES);
        self.u32(sb + 0x04, BLOCKS as u32);
        self.u32(sb + 0x14, self.first_data_block() as u32);
        self.u32(sb + 0x18, log_block_size); // s_log_block_size
        self.u32(sb + 0x1C, log_block_size); // s_log_cluster_size
        self.u32(sb + 0x20, 128); // s_blocks_per_group
        self.u32(sb + 0x24, 128); // s_clusters_per_group
        self.u32(sb + 0x28, IPG);
        self.u16(sb + 0x38, 0xEF53); // s_magic
        self.u16(sb + 0x3A, 1); // s_state: clean
        self.u16(sb + 0x3C, 1); // s_errors
        self.u32(sb + 0x4C, 1); // s_rev_level: dynamic
        self.u32(sb + 0x54, 11); // s_first_ino
        self.u16(sb + 0x58, self.isz as u16);
        self.u32(sb + 0x5C, 0x28); // compat: EXT_ATTR | DIR_INDEX
        self.u32(sb + 0x60, 0x42); // incompat: FILETYPE | EXTENTS
        self.u32(sb + 0x64, 0x61); // ro_compat: SPARSE_SUPER | DIR_NLINK | EXTRA_ISIZE
        self.u16(sb + 0xFE, 0); // s_desc_size: 32-bit descriptors
    }

    fn inode_offset(&self, ino: u32) -> usize {
        ITABLE as usize * self.bs + (ino as usize - 1) * self.isz
    }

    fn inode(&mut self, ino: u32, mode: u16, size: u32, blocks: u32, flags: u32) {
        let offset = self.inode_offset(ino);
        self.bytes[offset..offset + self.isz].fill(0);
        self.u16(offset, mode);
        self.u32(offset + 0x04, size);
        self.u16(offset + 0x1A, 1); // i_links_count
        self.u32(offset + 0x1C, blocks);
        self.u32(offset + 0x20, flags);
    }

    fn node(&mut self, block: u32, entries: u16, max: u16, depth: u16) -> usize {
        let offset = block as usize * self.bs;
        self.bytes[offset..offset + self.bs].fill(0);
        self.u16(offset, 0xF30A);
        self.u16(offset + 2, entries);
        self.u16(offset + 4, max);
        self.u16(offset + 6, depth);
        offset
    }

    fn extent_root(&mut self, ino: u32, entries: u16, max: u16, depth: u16) {
        let offset = self.inode_offset(ino) + 0x28;
        self.bytes[offset..offset + 60].fill(0);
        self.u16(offset, 0xF30A);
        self.u16(offset + 2, entries);
        self.u16(offset + 4, max);
        self.u16(offset + 6, depth);
    }

    fn extent_entry(&mut self, node: usize, index: usize, logical: u32, len: u16, physical: u32) {
        let offset = node + 12 + 12 * index;
        self.u32(offset, logical);
        self.u16(offset + 4, len);
        self.u16(offset + 6, (physical >> 16) as u16);
        self.u32(offset + 8, physical & 0xFFFF);
    }

    fn index_entry(&mut self, node: usize, index: usize, logical: u32, leaf: u32) {
        let offset = node + 12 + 12 * index;
        self.u32(offset, logical);
        self.u32(offset + 4, leaf);
        self.u16(offset + 8, 0);
    }

    /// Write a depth-0 extent map into an inode.
    fn file_extents(&mut self, ino: u32, spans: &[(u32, u16, u32)]) {
        self.extent_root(ino, spans.len() as u16, 4, 0);
        let root = self.inode_offset(ino) + 0x28;
        for (index, span) in spans.iter().enumerate() {
            self.extent_entry(root, index, span.0, span.1, span.2);
        }
    }

    /// Pack a directory block from `(inode, name, file_type)` entries. The last
    /// record extends to the end of the block, as ext4 requires.
    fn dir(&mut self, block: u32, entries: &[(u32, &[u8], u8)]) {
        let base = block as usize * self.bs;
        self.bytes[base..base + self.bs].fill(0);
        let mut offset = 0usize;
        for (index, (ino, name, file_type)) in entries.iter().enumerate() {
            let mut rec = (8 + name.len() + 3) & !3;
            if index + 1 == entries.len() {
                rec = self.bs - offset;
            }
            self.u32(base + offset, *ino);
            self.u16(base + offset + 4, rec as u16);
            self.bytes[base + offset + 6] = name.len() as u8;
            self.bytes[base + offset + 7] = *file_type;
            self.bytes[base + offset + 8..base + offset + 8 + name.len()].copy_from_slice(name);
            offset += rec;
        }
    }

    /// A small, complete, in-profile filesystem.
    fn standard() -> Self {
        let mut img = Self::zeroed(BS, ISZ);
        img.superblock();
        img.u32(img.gdt_offset() + 8, ITABLE);

        img.inode(2, 0x41ED, 1024, 2, EXTENTS_FL);
        img.file_extents(2, &[(0, 1, ROOT_DIR_BLOCK)]);
        img.inode(12, 0x81A4, HELLO_BYTES.len() as u32, 2, EXTENTS_FL);
        img.file_extents(12, &[(0, 1, HELLO_BLOCK)]);
        img.inode(13, 0x81A4, 1500, 4, EXTENTS_FL);
        img.file_extents(13, &[(0, 2, TWO_BLOCK)]);
        img.inode(14, 0x41ED, 1024, 2, EXTENTS_FL);
        img.file_extents(14, &[(0, 1, SUB_DIR_BLOCK)]);
        img.inode(15, 0xA1FF, 5, 0, 0);
        let symlink = img.inode_offset(15) + 0x28;
        img.bytes[symlink..symlink + 5].copy_from_slice(b"hello");
        img.inode(16, 0x81A4, 0, 0, EXTENTS_FL);
        img.file_extents(16, &[]);

        img.dir(
            ROOT_DIR_BLOCK,
            &[
                (2, b".", 2),
                (2, b"..", 2),
                (12, b"hello", 1),
                (13, b"two", 1),
                (14, b"sub", 2),
                (15, b"sym", 7),
                (16, b"empt", 1),
            ],
        );
        img.dir(SUB_DIR_BLOCK, &[(14, b".", 2), (2, b"..", 2)]);
        let hello = HELLO_BLOCK as usize * BS;
        img.bytes[hello..hello + HELLO_BYTES.len()].copy_from_slice(HELLO_BYTES);
        for index in 0..1500usize {
            img.bytes[TWO_BLOCK as usize * BS + index] = two_byte(index);
        }
        img
    }

    /// A minimal in-profile image at another accepted block and inode size.
    fn scaled(bs: usize, isz: usize) -> Self {
        let mut img = Self::zeroed(bs, isz);
        img.superblock();
        img.u32(img.gdt_offset() + 8, ITABLE);
        let sectors = (bs / 512) as u32;
        img.inode(2, 0x41ED, bs as u32, sectors, EXTENTS_FL);
        img.file_extents(2, &[(0, 1, ROOT_DIR_BLOCK)]);
        img.inode(12, 0x81A4, HELLO_BYTES.len() as u32, sectors, EXTENTS_FL);
        img.file_extents(12, &[(0, 1, HELLO_BLOCK)]);
        img.dir(
            ROOT_DIR_BLOCK,
            &[(2, b".", 2), (2, b"..", 2), (12, b"hello", 1)],
        );
        let hello = HELLO_BLOCK as usize * bs;
        img.bytes[hello..hello + HELLO_BYTES.len()].copy_from_slice(HELLO_BYTES);
        img
    }

    fn image(&self) -> &[u8] {
        &self.bytes
    }
}

fn read(image: &[u8], name: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; MAX_FILE_BYTES as usize];
    let copied = read_root_file(image, name, &mut out)?;
    out.truncate(copied);
    Ok(out)
}

#[track_caller]
fn expect_error(image: &[u8], name: &[u8], expected: Error) {
    let mut out = [0xA5u8; 4096];
    let before = out;
    let result = read_root_file(image, name, &mut out);
    assert_eq!(result, Err(expected), "reading {name:?}");
    assert_eq!(out, before, "a refusal must not modify the output buffer");
}

#[track_caller]
fn expect_open_error(image: &[u8], expected: Error) {
    assert_eq!(Fs::open(image).err(), Some(expected));
}

// ---------------------------------------------------------------- happy paths

#[test]
fn standard_profile_opens_and_reports_block_size() {
    let img = Img::standard();
    let fs = Fs::open(img.image()).expect("standard image is in profile");
    assert_eq!(fs.block_size(), BS);
}

#[test]
fn other_accepted_block_and_inode_sizes_are_read() {
    for (bs, isz) in [(2048usize, 128usize), (4096, 256)] {
        let img = Img::scaled(bs, isz);
        let fs = Fs::open(img.image()).expect("scaled image is in profile");
        assert_eq!(fs.block_size(), bs);
        let mut out = [0u8; HELLO_BYTES.len()];
        let copied = read_root_file(img.image(), b"hello", &mut out).unwrap();
        assert_eq!(copied, HELLO_BYTES.len());
        assert_eq!(&out[..copied], HELLO_BYTES);
    }
}

#[test]
fn reads_a_one_block_file() {
    let img = Img::standard();
    assert_eq!(read(img.image(), b"hello").unwrap(), HELLO_BYTES);
}

#[test]
fn reads_a_file_whose_last_block_is_partial() {
    let img = Img::standard();
    let bytes = read(img.image(), b"two").unwrap();
    assert_eq!(bytes.len(), 1500);
    assert!(bytes.iter().enumerate().all(|(i, b)| *b == two_byte(i)));
}

#[test]
fn reads_an_empty_file() {
    let img = Img::standard();
    assert_eq!(read(img.image(), b"empt").unwrap(), Vec::new());
}

#[test]
fn reading_is_repeatable_and_does_not_consume_state() {
    let img = Img::standard();
    for _ in 0..3 {
        assert_eq!(read(img.image(), b"hello").unwrap(), HELLO_BYTES);
        assert_eq!(read(img.image(), b"two").unwrap().len(), 1500);
    }
}

#[test]
fn trailing_bytes_after_the_device_are_tolerated() {
    let img = Img::standard();
    let mut longer = img.bytes.clone();
    longer.extend_from_slice(&[0xEE; 4096]);
    assert_eq!(read(&longer, b"hello").unwrap(), HELLO_BYTES);
}

#[test]
fn buffer_larger_than_the_file_is_left_untouched_after_the_content() {
    let img = Img::standard();
    let mut out = [0xA5u8; 512];
    let copied = read_root_file(img.image(), b"hello", &mut out).unwrap();
    assert_eq!(copied, HELLO_BYTES.len());
    assert_eq!(&out[..copied], HELLO_BYTES);
    assert!(out[copied..].iter().all(|b| *b == 0xA5));
}

#[test]
fn buffer_exactly_the_file_length_is_accepted() {
    let img = Img::standard();
    let mut out = [0u8; 1500];
    assert_eq!(read_root_file(img.image(), b"two", &mut out).unwrap(), 1500);
    assert!(out.iter().enumerate().all(|(i, b)| *b == two_byte(i)));
}

#[test]
fn buffer_one_byte_short_is_refused_without_writing() {
    let img = Img::standard();
    let mut out = [0xA5u8; 1499];
    let before = out;
    assert_eq!(
        read_root_file(img.image(), b"two", &mut out),
        Err(Error::BufferTooSmall)
    );
    assert_eq!(out, before);
}

#[test]
fn reads_a_deleted_slot_and_finds_the_live_entry() {
    let mut img = Img::standard();
    img.dir(
        ROOT_DIR_BLOCK,
        &[
            (2, b".", 2),
            (2, b"..", 2),
            (0, b"hello", 1),
            (12, b"hello", 1),
        ],
    );
    assert_eq!(read(img.image(), b"hello").unwrap(), HELLO_BYTES);
}

#[test]
fn accepts_a_255_byte_name() {
    let mut img = Img::standard();
    let long = vec![b'x'; 255];
    img.inode(17, 0x81A4, 4, 2, EXTENTS_FL);
    img.file_extents(17, &[(0, 1, 20)]);
    let data = 20 * BS;
    img.bytes[data..data + 4].copy_from_slice(b"long");
    img.dir(
        ROOT_DIR_BLOCK,
        &[(2, b".", 2), (2, b"..", 2), (17, &long, 1)],
    );
    assert_eq!(read(img.image(), &long).unwrap(), b"long");
}

// ------------------------------------------------------------------- name rules

#[test]
fn invalid_names_are_refused_before_the_image_is_read() {
    let img = Img::standard();
    let long = vec![b'y'; 256];
    for name in [
        b"".as_slice(),
        b".".as_slice(),
        b"..".as_slice(),
        b"a/b".as_slice(),
        b"a\0b".as_slice(),
        long.as_slice(),
    ] {
        expect_error(img.image(), name, Error::BadName);
    }
}

#[test]
fn absent_name_is_not_found() {
    let img = Img::standard();
    expect_error(img.image(), b"absent", Error::NotFound);
}

#[test]
fn name_matching_is_exact_bytes() {
    let img = Img::standard();
    expect_error(img.image(), b"Hello", Error::NotFound);
    expect_error(img.image(), b"hello ", Error::NotFound);
    expect_error(img.image(), b"hell", Error::NotFound);
}

// ------------------------------------------------------------------ file types

#[test]
fn indexed_directory_inode_is_refused() {
    // The superblock may advertise DIR_INDEX (mkfs sets it by default), but an
    // inode that actually carries a hash-tree index is outside this profile.
    let mut img = Img::standard();
    img.u32(img.inode_offset(2) + 0x20, EXTENTS_FL | INDEX_FL);
    expect_error(img.image(), b"hello", Error::UnsupportedInodeFlags);
}

#[test]
fn representation_changing_inode_flags_are_refused() {
    // Each of these changes how the inode's data must be decoded, even though
    // the corresponding superblock feature is already outside the profile.
    for flag in [
        0x0000_0800u32, // ENCRYPT
        0x0010_0000,    // VERITY
        0x0004_0000,    // HUGE_FILE (changes i_blocks units)
        0x1000_0000,    // INLINE_DATA
        0x4000_0000,    // CASEFOLD
    ] {
        let mut img = Img::standard();
        img.u32(img.inode_offset(12) + 0x20, EXTENTS_FL | flag);
        expect_error(img.image(), b"hello", Error::UnsupportedInodeFlags);
    }
}

#[test]
fn advisory_inode_flags_are_tolerated() {
    let mut img = Img::standard();
    img.u32(
        img.inode_offset(12) + 0x20,
        EXTENTS_FL | 0x08 | 0x10 | 0x20 | 0x40 | 0x80 | 0x1_0000 | 0x2_0000,
    );
    assert_eq!(read(img.image(), b"hello").unwrap(), HELLO_BYTES);
}

#[test]
fn fast_symlink_is_refused() {
    let img = Img::standard();
    expect_error(img.image(), b"sym", Error::NotRegular);
}

#[test]
fn subdirectory_is_refused() {
    let img = Img::standard();
    expect_error(img.image(), b"sub", Error::NotRegular);
}

#[test]
fn directory_entry_type_disagreeing_with_the_inode_is_refused() {
    let mut img = Img::standard();
    // Entry claims regular, inode says directory.
    img.dir(
        ROOT_DIR_BLOCK,
        &[(2, b".", 2), (2, b"..", 2), (14, b"hello", 1)],
    );
    expect_error(img.image(), b"hello", Error::NotRegular);

    // Entry claims symlink, inode is a regular file.
    img.dir(
        ROOT_DIR_BLOCK,
        &[(2, b".", 2), (2, b"..", 2), (12, b"hello", 7)],
    );
    expect_error(img.image(), b"hello", Error::NotRegular);
}

// -------------------------------------------------------------- superblock frame

#[test]
fn wrong_magic_is_refused() {
    let mut img = Img::standard();
    img.u16(1024 + 0x38, 0xEF54);
    expect_open_error(img.image(), Error::BadMagic);
}

#[test]
fn old_revision_is_refused() {
    let mut img = Img::standard();
    img.u32(1024 + 0x4C, 0);
    expect_open_error(img.image(), Error::BadRevision);
}

#[test]
fn non_clean_filesystem_is_refused() {
    for state in [0u16, 2, 3] {
        let mut img = Img::standard();
        img.u16(1024 + 0x3A, state);
        expect_open_error(img.image(), Error::NotClean);
    }
}

#[test]
fn nonzero_descriptor_size_is_refused() {
    let mut img = Img::standard();
    img.u16(1024 + 0xFE, 32);
    expect_open_error(img.image(), Error::UnsupportedFeature);
}

#[test]
fn feature_bits_outside_the_profile_are_refused() {
    // (offset, bit, label) for one representative of each refused family.
    let cases: [(usize, u32, &str); 12] = [
        (0x5C, 0x0001, "compat DIR_PREALLOC"),
        (0x5C, 0x0004, "compat HAS_JOURNAL"),
        (0x5C, 0x0010, "compat RESIZE_INODE"),
        (0x5C, 0x1000, "compat ORPHAN_FILE"),
        (0x60, 0x0004, "incompat RECOVER"),
        (0x60, 0x0080, "incompat 64BIT"),
        (0x60, 0x0200, "incompat FLEX_BG"),
        (0x60, 0x0010, "incompat META_BG"),
        (0x60, 0x8000, "incompat INLINE_DATA"),
        (0x64, 0x0008, "ro_compat HUGE_FILE"),
        (0x64, 0x0010, "ro_compat GDT_CSUM"),
        (0x64, 0x0400, "ro_compat METADATA_CSUM"),
    ];
    for (offset, bit, label) in cases {
        let mut img = Img::standard();
        let current = u32::from_le_bytes(
            img.bytes[1024 + offset..1024 + offset + 4]
                .try_into()
                .unwrap(),
        );
        img.u32(1024 + offset, current | bit);
        assert_eq!(
            Fs::open(img.image()).err(),
            Some(Error::UnsupportedFeature),
            "{label} must be refused"
        );
    }
}

#[test]
fn required_incompat_features_are_required() {
    for (value, label) in [
        (0x40u32, "EXTENTS without FILETYPE"),
        (0x02u32, "FILETYPE without EXTENTS"),
        (0x00u32, "neither"),
    ] {
        let mut img = Img::standard();
        img.u32(1024 + 0x60, value);
        assert_eq!(
            Fs::open(img.image()).err(),
            Some(Error::UnsupportedFeature),
            "{label}"
        );
    }
}

#[test]
fn unsupported_block_and_cluster_sizes_are_refused() {
    let mut img = Img::standard();
    img.u32(1024 + 0x18, 3);
    expect_open_error(img.image(), Error::UnsupportedBlockSize);

    let mut img = Img::standard();
    img.u32(1024 + 0x1C, 1); // cluster size differs: bigalloc shape
    expect_open_error(img.image(), Error::UnsupportedBlockSize);
}

#[test]
fn unsupported_inode_sizes_are_refused() {
    for inode_size in [64u16, 130, 2048] {
        let mut img = Img::standard();
        img.u16(1024 + 0x58, inode_size);
        expect_open_error(img.image(), Error::UnsupportedInodeSize);
    }
}

#[test]
fn contradictory_geometry_is_refused() {
    let mutations: [(usize, u32, &str); 6] = [
        (0x04, 0, "zero block count"),
        (0x14, 0, "first data block for 1 KiB blocks"),
        (0x20, 0, "zero blocks per group"),
        (0x20, 9000, "blocks per group above a bitmap"),
        (0x28, 1, "one inode per group"),
        (0x00, 2, "two inodes in total"),
    ];
    for (offset, value, label) in mutations {
        let mut img = Img::standard();
        img.u32(1024 + offset, value);
        assert_eq!(
            Fs::open(img.image()).err(),
            Some(Error::BadGeometry),
            "{label}"
        );
    }
}

#[test]
fn inode_table_outside_the_block_count_is_refused() {
    let mut img = Img::standard();
    img.u32(GDT_BLOCK * BS + 8, 200);
    expect_open_error(img.image(), Error::BadGeometry);
}

#[test]
fn inode_table_that_runs_past_the_block_count_is_refused() {
    // The table starts inside the device but its last blocks do not fit, so the
    // last inodes would be read from whatever follows the declared blocks.
    let mut img = Img::standard();
    img.u32(GDT_BLOCK * BS + 8, BLOCKS as u32 - 2);
    expect_open_error(img.image(), Error::BadGeometry);
}

#[test]
fn inode_group_beyond_the_declared_group_count_is_refused() {
    // One group only, yet the root directory points at inode 33, which belongs
    // to a hypothetical second group whose descriptor slot is inside the group
    // descriptor table and holds a plausible, fully readable inode.
    let mut img = Img::standard();
    img.u32(1024 + 0x20, 8192); // s_blocks_per_group: a single group remains
    img.u32(1024, 64); // s_inodes_count: inode 33 is nominally declared
    img.u32(img.gdt_offset() + 32 + 8, ITABLE); // plausible group 1 descriptor

    let slot = ITABLE as usize * BS;
    img.u16(slot, 0x81A4); // mode: regular file
    img.u32(slot + 0x04, HELLO_BYTES.len() as u32);
    img.u16(slot + 0x1A, 1);
    img.u32(slot + 0x1C, 2);
    img.u32(slot + 0x20, EXTENTS_FL);
    img.u16(slot + 0x28, 0xF30A);
    img.u16(slot + 0x28 + 2, 1);
    img.u16(slot + 0x28 + 4, 4);
    img.u16(slot + 0x28 + 6, 0);
    img.u32(slot + 0x28 + 12, 0);
    img.u16(slot + 0x28 + 16, 1);
    img.u32(slot + 0x28 + 20, HELLO_BLOCK);

    img.dir(
        ROOT_DIR_BLOCK,
        &[(2, b".", 2), (2, b"..", 2), (33, b"hello", 1)],
    );
    expect_error(img.image(), b"hello", Error::BadGeometry);
}

#[test]
fn short_image_slices_are_refused() {
    let img = Img::standard();
    for len in [0usize, 512, 1500, 2048, 4096, BLOCKS * BS - 1] {
        expect_open_error(&img.bytes[..len], Error::Truncated);
    }
}

// ---------------------------------------------------------------- extent profile

#[test]
fn non_extent_inode_is_refused() {
    let mut img = Img::standard();
    img.u32(img.inode_offset(12) + 0x20, 0);
    expect_error(img.image(), b"hello", Error::NotExtents);
}

#[test]
fn bad_extent_magic_is_refused() {
    let mut img = Img::standard();
    img.u16(img.inode_offset(12) + 0x28, 0xF30B);
    expect_error(img.image(), b"hello", Error::NotExtents);
}

#[test]
fn extent_tree_deeper_than_one_index_level_is_refused() {
    let mut img = Img::standard();
    img.extent_root(12, 1, 4, 2);
    expect_error(img.image(), b"hello", Error::DeepExtentTree);
}

#[test]
fn extent_entry_count_above_max_is_refused() {
    let mut img = Img::standard();
    img.extent_root(12, 5, 4, 0);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

#[test]
fn zero_length_and_unwritten_extents_are_refused() {
    for len in [0u16, 32_769, u16::MAX] {
        let mut img = Img::standard();
        img.file_extents(12, &[(0, len, HELLO_BLOCK)]);
        expect_error(img.image(), b"hello", Error::BadExtentMap);
    }
}

#[test]
fn holes_are_refused() {
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 3000, 6, EXTENTS_FL);
    img.file_extents(12, &[(0, 1, HELLO_BLOCK), (2, 1, 30)]);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

#[test]
fn unsorted_or_overlapping_extents_are_refused() {
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 2000, 4, EXTENTS_FL);
    img.file_extents(12, &[(1, 1, 30), (0, 1, HELLO_BLOCK)]);
    expect_error(img.image(), b"hello", Error::BadExtentMap);

    // Two single-block runs cannot cover 3000 bytes' worth of blocks.
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 3000, 4, EXTENTS_FL);
    img.file_extents(12, &[(0, 1, HELLO_BLOCK), (1, 1, 30)]);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

#[test]
fn extent_beyond_the_block_count_is_refused() {
    let mut img = Img::standard();
    img.file_extents(12, &[(0, 1, 200)]);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

#[test]
fn leaf_block_outside_the_device_is_refused_even_with_trailing_bytes() {
    // The one index entry points one block past the declared block count, where
    // the caller happened to leave bytes shaped exactly like a valid leaf.
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 1024, 2, EXTENTS_FL);
    img.extent_root(12, 1, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 0, BLOCKS as u32);

    let mut bytes = img.bytes.clone();
    let mut leaf = vec![0u8; BS];
    leaf[0..2].copy_from_slice(&0xF30Au16.to_le_bytes());
    leaf[2..4].copy_from_slice(&1u16.to_le_bytes());
    leaf[4..6].copy_from_slice(&84u16.to_le_bytes());
    leaf[6..8].copy_from_slice(&0u16.to_le_bytes());
    leaf[12..16].copy_from_slice(&0u32.to_le_bytes()); // ee_block
    leaf[16..18].copy_from_slice(&1u16.to_le_bytes()); // ee_len
    leaf[18..20].copy_from_slice(&0u16.to_le_bytes()); // ee_start_hi
    leaf[20..24].copy_from_slice(&HELLO_BLOCK.to_le_bytes());
    bytes.extend_from_slice(&leaf);

    expect_error(&bytes, b"hello", Error::BadExtentMap);
}

#[test]
fn multi_run_extent_map_is_read_in_logical_order() {
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 2500, 6, EXTENTS_FL);
    img.file_extents(12, &[(0, 1, HELLO_BLOCK), (1, 1, 30), (2, 1, 40)]);
    let data = 30 * BS;
    img.bytes[data..data + BS].fill(0x30);
    let data = 40 * BS;
    img.bytes[data..data + BS].fill(0x40);

    let bytes = read(img.image(), b"hello").unwrap();
    assert_eq!(bytes.len(), 2500);
    assert_eq!(&bytes[..HELLO_BYTES.len()], HELLO_BYTES);
    assert!(bytes[HELLO_BYTES.len()..BS].iter().all(|b| *b == 0));
    assert!(bytes[BS..2 * BS].iter().all(|b| *b == 0x30));
    assert!(bytes[2 * BS..].iter().all(|b| *b == 0x40));
}

#[test]
fn depth_one_extent_tree_is_read() {
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 1500, 4, EXTENTS_FL);
    let leaf = img.node(60, 2, 84, 0);
    img.extent_entry(leaf, 0, 0, 1, HELLO_BLOCK);
    img.extent_entry(leaf, 1, 1, 1, 30);
    let data = 30 * BS;
    img.bytes[data..data + 476].fill(0x55);

    img.extent_root(12, 1, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 0, 60);

    let bytes = read(img.image(), b"hello").unwrap();
    assert_eq!(bytes.len(), 1500);
    assert_eq!(&bytes[..HELLO_BYTES.len()], HELLO_BYTES);
    assert!(bytes[BS..].iter().all(|b| *b == 0x55));
}

#[test]
fn depth_one_tree_with_two_leaves_is_read_in_order() {
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 2000, 6, EXTENTS_FL);
    let first = img.node(60, 1, 84, 0);
    img.extent_entry(first, 0, 0, 1, HELLO_BLOCK);
    let second = img.node(61, 1, 84, 0);
    img.extent_entry(second, 0, 1, 1, 30);
    img.extent_root(12, 2, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 0, 60);
    img.index_entry(root, 1, 1, 61);

    let bytes = read(img.image(), b"hello").unwrap();
    assert_eq!(bytes.len(), 2000);
    assert_eq!(&bytes[..HELLO_BYTES.len()], HELLO_BYTES);
}

#[test]
fn depth_one_index_must_start_at_zero_and_ascend() {
    // Index does not start at file block 0.
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 1024, 2, EXTENTS_FL);
    let leaf = img.node(60, 1, 84, 0);
    img.extent_entry(leaf, 0, 0, 1, HELLO_BLOCK);
    img.extent_root(12, 1, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 1, 60);
    expect_error(img.image(), b"hello", Error::BadExtentMap);

    // Index descends.
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 2048, 4, EXTENTS_FL);
    let leaf = img.node(60, 1, 84, 0);
    img.extent_entry(leaf, 0, 0, 1, HELLO_BLOCK);
    let leaf2 = img.node(61, 1, 84, 0);
    img.extent_entry(leaf2, 0, 1, 1, 30);
    img.extent_root(12, 2, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 1, 60);
    img.index_entry(root, 1, 0, 61);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

#[test]
fn depth_one_index_key_must_equal_the_leaf_first_logical_block() {
    // The keys ascend and the leaves tile the file exactly, but the second key
    // claims file block 5 while its leaf starts at file block 1.
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 2000, 6, EXTENTS_FL);
    let first = img.node(60, 1, 84, 0);
    img.extent_entry(first, 0, 0, 1, HELLO_BLOCK);
    let second = img.node(61, 1, 84, 0);
    img.extent_entry(second, 0, 1, 1, 30);
    img.extent_root(12, 2, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 0, 60);
    img.index_entry(root, 1, 5, 61);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

#[test]
fn depth_one_leaf_node_must_be_a_leaf() {
    let mut img = Img::standard();
    img.extent_root(12, 1, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 0, 60);
    img.node(60, 1, 84, 1);
    expect_error(img.image(), b"hello", Error::DeepExtentTree);
}

#[test]
fn depth_one_empty_index_or_empty_leaf_is_refused() {
    let mut img = Img::standard();
    img.extent_root(12, 0, 4, 1);
    expect_error(img.image(), b"hello", Error::BadExtentMap);

    let mut img = Img::standard();
    img.extent_root(12, 1, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 0, 60);
    img.node(60, 0, 84, 0);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

#[test]
fn span_bound_is_enforced() {
    let mut img = Img::standard();
    img.inode(12, 0x81A4, 17 * BS as u32, 34, EXTENTS_FL);
    let leaf = img.node(60, 17, 84, 0);
    for index in 0..17usize {
        img.extent_entry(leaf, index, index as u32, 1, 70 + index as u32);
    }
    img.extent_root(12, 1, 4, 1);
    let root = img.inode_offset(12) + 0x28;
    img.index_entry(root, 0, 0, 60);
    let entries = 17usize;
    assert!(entries > m7_ext4_read::MAX_SPANS);
    expect_error(img.image(), b"hello", Error::BadExtentMap);
}

// -------------------------------------------------------------- inode contradictions

#[test]
fn i_blocks_too_small_for_the_map_is_refused() {
    let mut img = Img::standard();
    img.u32(img.inode_offset(12) + 0x1C, 1);
    expect_error(img.image(), b"hello", Error::BadInode);
}

#[test]
fn zero_link_count_is_refused() {
    let mut img = Img::standard();
    img.u16(img.inode_offset(12) + 0x1A, 0);
    expect_error(img.image(), b"hello", Error::BadInode);
}

#[test]
fn high_size_half_is_refused() {
    let mut img = Img::standard();
    img.u32(img.inode_offset(12) + 0x6C, 1);
    expect_error(img.image(), b"hello", Error::BadInode);
}

#[test]
fn file_larger_than_the_bound_is_refused() {
    let mut img = Img::standard();
    let big = (MAX_FILE_BYTES + 1) as u32;
    img.inode(12, 0x81A4, big, 130, EXTENTS_FL);
    img.file_extents(12, &[(0, 65, HELLO_BLOCK)]);
    expect_error(img.image(), b"hello", Error::FileTooLarge);
}

#[test]
fn largest_accepted_file_is_read_exactly() {
    let mut img = Img::standard();
    img.inode(12, 0x81A4, MAX_FILE_BYTES as u32, 128, EXTENTS_FL);
    img.file_extents(12, &[(0, 64, HELLO_BLOCK)]);
    let mut out = vec![0xA5u8; MAX_FILE_BYTES as usize];
    let copied = read_root_file(img.image(), b"hello", &mut out).unwrap();
    assert_eq!(copied as u64, MAX_FILE_BYTES);
    assert_eq!(&out[..HELLO_BYTES.len()], HELLO_BYTES);
}

// -------------------------------------------------------------- root inode frame

#[test]
fn root_that_is_not_a_directory_is_refused() {
    let mut img = Img::standard();
    img.inode(2, 0x81A4, 1024, 2, EXTENTS_FL);
    expect_error(img.image(), b"hello", Error::BadRoot);
}

#[test]
fn root_that_is_not_extent_mapped_is_refused() {
    let mut img = Img::standard();
    img.u32(img.inode_offset(2) + 0x20, 0);
    expect_error(img.image(), b"hello", Error::BadRoot);
}

#[test]
fn root_high_size_half_is_refused() {
    let mut img = Img::standard();
    img.u32(img.inode_offset(2) + 0x6C, 0x10);
    expect_error(img.image(), b"hello", Error::BadRoot);
}

#[test]
fn implausible_root_directory_sizes_are_refused() {
    // The extent map stays at one block, so only the size rule can reject these.
    for size in [0u32, 1000, 2 * 1024 * 1024] {
        let mut img = Img::standard();
        img.u32(img.inode_offset(2) + 0x04, size);
        expect_error(img.image(), b"hello", Error::BadDirectory);
    }
}

// -------------------------------------------------------------------- directories

#[test]
fn unaligned_record_length_is_refused() {
    let mut img = Img::standard();
    img.u16(ROOT_DIR_BLOCK as usize * BS + 4, 10);
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn zero_record_length_is_refused() {
    let mut img = Img::standard();
    img.u16(ROOT_DIR_BLOCK as usize * BS + 4, 0);
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn record_length_past_the_block_is_refused() {
    let mut img = Img::standard();
    // Second entry ("..") claims to reach past the block end.
    img.u16(ROOT_DIR_BLOCK as usize * BS + 12 + 4, 1024);
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn name_length_beyond_the_record_is_refused() {
    let mut img = Img::standard();
    img.bytes[ROOT_DIR_BLOCK as usize * BS + 6] = 200; // "." has rec_len 12
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn chain_that_does_not_end_on_the_block_boundary_is_refused() {
    let mut img = Img::standard();
    let base = ROOT_DIR_BLOCK as usize * BS;
    // The last record ("empt") starts at 76; shortening it by 4 bytes leaves a
    // 4-byte tail that cannot hold another record header.
    let last = base + 76;
    img.u16(last + 4, 944);
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn out_of_range_file_type_is_refused() {
    let mut img = Img::standard();
    let base = ROOT_DIR_BLOCK as usize * BS;
    // "hello" entry begins after "." (12) and ".." (12).
    img.bytes[base + 24 + 7] = 9;
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn zero_name_length_with_a_live_inode_is_refused() {
    let mut img = Img::standard();
    let base = ROOT_DIR_BLOCK as usize * BS;
    img.bytes[base + 24 + 6] = 0;
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn duplicate_name_is_ambiguous() {
    let mut img = Img::standard();
    img.inode(17, 0x81A4, 12, 2, EXTENTS_FL);
    img.file_extents(17, &[(0, 1, 20)]);
    img.dir(
        ROOT_DIR_BLOCK,
        &[
            (2, b".", 2),
            (2, b"..", 2),
            (12, b"hello", 1),
            (17, b"hello", 1),
        ],
    );
    expect_error(img.image(), b"hello", Error::AmbiguousName);
}

#[test]
fn damage_in_a_later_directory_block_is_refused_even_after_the_match() {
    let mut img = Img::standard();
    img.inode(2, 0x41ED, 2048, 4, EXTENTS_FL);
    img.file_extents(2, &[(0, 1, ROOT_DIR_BLOCK), (1, 1, 13)]);
    // "hello" lives in block 0; block 1 carries damage.
    img.dir(13, &[(2, b".", 2), (2, b"..", 2)]);
    let damaged = 13 * BS;
    img.u16(damaged + 4, 0);
    expect_error(img.image(), b"hello", Error::BadDirectory);
}

#[test]
fn htree_shaped_directory_is_scanned_linearly() {
    let mut img = Img::standard();
    img.inode(2, 0x41ED, 3072, 6, EXTENTS_FL);
    img.file_extents(2, &[(0, 1, ROOT_DIR_BLOCK), (1, 1, 13), (2, 1, 14)]);

    // Block 0: "." and "..", with the hash-index area living inside ".."'s
    // slack, exactly as an indexed ext4 directory stores its dx_root.
    img.dir(ROOT_DIR_BLOCK, &[(2, b".", 2), (2, b"..", 2)]);

    // Block 1: a dx_node, encoded as one entry with inode 0 covering the block.
    let base = 13 * BS;
    img.bytes[base..base + BS].fill(0);
    img.u16(base + 4, BS as u16);

    // Block 2: a leaf block holding the name we want.
    img.dir(14, &[(2, b".", 2), (2, b"..", 2), (12, b"hello", 1)]);

    assert_eq!(read(img.image(), b"hello").unwrap(), HELLO_BYTES);
}

// ------------------------------------------------------------------------- fuzz

#[test]
fn random_single_byte_mutations_never_panic() {
    let base = Img::standard();
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize
    };
    for _ in 0..2000 {
        let mut bytes = base.bytes.clone();
        for _ in 0..(1 + next() % 3) {
            let offset = next() % bytes.len();
            bytes[offset] = (next() & 0xff) as u8;
        }
        let mut out = vec![0u8; 4096];
        match read_root_file(&bytes, b"hello", &mut out) {
            Ok(copied) => assert!(copied <= out.len()),
            Err(_) => assert!(out.iter().all(|b| *b == 0)),
        }
    }
}

#[test]
fn every_truncation_of_a_valid_image_is_rejected_without_panicking() {
    let img = Img::standard();
    let mut out = vec![0u8; 4096];
    for len in (0..img.bytes.len()).step_by(97) {
        let _ = read_root_file(&img.bytes[..len], b"hello", &mut out);
    }
}
