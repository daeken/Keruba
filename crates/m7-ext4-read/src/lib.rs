//! Bounded, read-only ext4 root-filename slice.
//!
//! [`Fs::open`] validates one closed ext4 on-disk profile over an immutable,
//! caller-owned image and [`Fs::read_root_file`] resolves exactly one plain name
//! in the root directory and copies that regular file's whole content into a
//! caller buffer. Nothing else is implemented: no mount, no path walk below the
//! root, no VFS or inode-object API, no journal replay, no writes, no allocation,
//! no block-device driver and no kernel linkage.
//!
//! The library is `no_std`, safe Rust, uses only `core`, has no dependencies, no
//! heap allocation and no recursion. Every offset, length and multiplication is
//! checked; the image slice bounds every read. On refusal no byte of the output
//! buffer is modified, because the whole root directory, the target inode and
//! the target extent map are validated before the first copy.
//!
//! This is a **specified, host-tested, not proved** slice in the sense of
//! `docs/verification.md`. The contract in `README.md` is authoritative for
//! review, and `verification/inventory.json` makes no claim about it.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// Longest file name accepted, in bytes. ext4 itself allows at most 255.
pub const MAX_NAME: usize = 255;
/// Largest file accepted and copied, in bytes.
pub const MAX_FILE_BYTES: u64 = 65_536;
/// Largest root directory walked, in bytes.
pub const MAX_DIR_BYTES: u64 = 1_048_576;
/// Largest number of leaf extents one validated map may contain.
pub const MAX_SPANS: usize = 16;

/// `EXT4_SUPER_MAGIC`, at superblock offset `0x38`.
pub const SUPER_MAGIC: u16 = 0xEF53;
/// The only revision level accepted (1, "dynamic revision").
pub const DYNAMIC_REVISION: u32 = 1;

const SUPERBLOCK_OFFSET: usize = 1024;
const SUPERBLOCK_BYTES: usize = 1024;
const GROUP_DESC_BYTES: u32 = 32;
/// The root directory inode number is fixed by ext2/3/4.
const ROOT_INO: u32 = 2;
const DIR_ENTRY_MIN: usize = 8;
const INODE_MIN_BYTES: usize = 128;
/// Inline extent-tree root: a 12-byte header plus four 12-byte entries in the
/// 60-byte `i_block` array.
const INLINE_EXTENT_SLOTS: usize = 4;
const EXTENT_HEADER_BYTES: usize = 12;
const EXTENT_ENTRY_BYTES: usize = 12;
const EXTENTS_MAGIC: u16 = 0xF30A;
/// `ee_len` above this value marks an unwritten extent (len - 32768 blocks).
const EXTENT_MAX_INIT_LEN: u16 = 32_768;

const EXTENTS_FL: u32 = 0x0008_0000;
/// `EXT4_INDEX_FL`: the inode carries a hash-tree index. Directory blocks here
/// are read only as linear `rec_len` chains, so an inode that sets it is
/// refused rather than scanned as if it were linear.
const INDEX_FL: u32 = 0x0000_1000;
/// Inode flags this profile tolerates on the inodes it interprets: `EXTENTS` is
/// required, and the rest are advisory (`SYNC`, `IMMUTABLE`, `APPEND`, `NODUMP`,
/// `NOATIME`, `DIRSYNC`, `TOPDIR`). Every other bit can change how the inode's
/// data is represented (`INDEX`, `INLINE_DATA`, `ENCRYPT`, `HUGE_FILE`,
/// `VERITY`, `CASEFOLD`, ...) even when the matching superblock feature is
/// already outside the profile, so it is refused.
const INODE_FLAGS_ALLOWED: u32 = EXTENTS_FL
    | 0x0000_0008 // SYNC
    | 0x0000_0010 // IMMUTABLE
    | 0x0000_0020 // APPEND
    | 0x0000_0040 // NODUMP
    | 0x0000_0080 // NOATIME
    | 0x0001_0000 // DIRSYNC
    | 0x0002_0000; // TOPDIR
// `INDEX` must never be tolerated: the profile scans linear records only.
const _: () = assert!(INDEX_FL & INODE_FLAGS_ALLOWED == 0);
const S_IFMT: u16 = 0xF000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const STATE_VALID_FS: u16 = 0x0001;
const STATE_ERROR_FS: u16 = 0x0002;
const DIR_FT_REG_FILE: u8 = 1;
const DIR_FT_SYMLINK: u8 = 7;

// Closed feature profile. See `README.md` for the per-bit justification.
const COMPAT_ALLOWED: u32 = 0x0008 | 0x0020; // EXT_ATTR | DIR_INDEX
const INCOMPAT_REQUIRED: u32 = 0x0002 | 0x0040; // FILETYPE | EXTENTS
const INCOMPAT_ALLOWED: u32 = INCOMPAT_REQUIRED; // nothing else
const RO_COMPAT_ALLOWED: u32 = 0x0001 | 0x0002 | 0x0020 | 0x0040; // SPARSE_SUPER | LARGE_FILE | DIR_NLINK | EXTRA_ISIZE

/// Closed refusal reason. A refusal is never accompanied by copied bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The image slice is shorter than the metadata the superblock names.
    Truncated,
    /// `s_magic` is not [`SUPER_MAGIC`].
    BadMagic,
    /// `s_rev_level` is not [`DYNAMIC_REVISION`].
    BadRevision,
    /// A compat/incompat/ro_compat bit outside the closed profile is set, a
    /// required incompat bit is clear, or `s_desc_size` is not 0.
    UnsupportedFeature,
    /// `s_log_block_size` is outside 0..=2, or the cluster size differs from the
    /// block size (bigalloc).
    UnsupportedBlockSize,
    /// `s_inode_size` is below 128, not a multiple of 4, or larger than a block.
    UnsupportedInodeSize,
    /// An interpreted inode sets an inode flag outside the small tolerated set:
    /// a representation-changing bit such as `INLINE_DATA`, `ENCRYPT`,
    /// `HUGE_FILE` or `VERITY`, or the `INDEX` bit that would make a directory
    /// a hash tree this profile does not read.
    UnsupportedInodeFlags,
    /// Superblock geometry is self-contradictory or names metadata that cannot
    /// be laid out inside `s_blocks_count`.
    BadGeometry,
    /// The filesystem is not marked cleanly unmounted, or is marked as having
    /// errors.
    NotClean,
    /// Inode 2 is not an extent-mapped directory, or records a nonzero high
    /// size half.
    BadRoot,
    /// The name is empty, longer than [`MAX_NAME`], contains `/` or NUL, or is
    /// `.` or `..`.
    BadName,
    /// A root-directory block is malformed (entry alignment, `rec_len` chain,
    /// `name_len`, file type, or block coverage), or the directory size is zero,
    /// not a whole number of blocks, or above [`MAX_DIR_BYTES`].
    BadDirectory,
    /// The name appears more than once in the root directory.
    AmbiguousName,
    /// No root-directory entry carries that name.
    NotFound,
    /// The directory entry or its inode is not a regular file.
    NotRegular,
    /// An inode that must be extent-mapped is not: `EXTENTS_FL` clear or a bad
    /// extent header magic.
    NotExtents,
    /// The extent tree is deeper than the one index level this profile allows.
    DeepExtentTree,
    /// The extent map is out of range, unordered, overlapping, has a hole, has
    /// an unwritten or zero-length extent, exceeds [`MAX_SPANS`], or points
    /// outside `s_blocks_count`.
    BadExtentMap,
    /// The inode contradicts itself: `i_size_high` is nonzero, the link count is
    /// zero, or `i_blocks` does not account for the mapped data blocks.
    BadInode,
    /// The file is larger than [`MAX_FILE_BYTES`].
    FileTooLarge,
    /// The output buffer is smaller than the file.
    BufferTooSmall,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let text = match self {
            Error::Truncated => "image slice shorter than the named metadata",
            Error::BadMagic => "not an ext2/3/4 superblock",
            Error::BadRevision => "unsupported superblock revision",
            Error::UnsupportedFeature => "feature bit outside the closed profile",
            Error::UnsupportedBlockSize => "unsupported block or cluster size",
            Error::UnsupportedInodeSize => "unsupported inode size",
            Error::UnsupportedInodeFlags => "inode flag outside the closed profile",
            Error::BadGeometry => "inconsistent superblock or group descriptor geometry",
            Error::NotClean => "filesystem not marked cleanly unmounted",
            Error::BadRoot => "root inode is not an extent-mapped directory",
            Error::BadName => "invalid name",
            Error::BadDirectory => "malformed root directory",
            Error::AmbiguousName => "name occurs more than once in the root directory",
            Error::NotFound => "name absent from the root directory",
            Error::NotRegular => "target is not a regular file",
            Error::NotExtents => "inode is not extent-mapped",
            Error::DeepExtentTree => "extent tree deeper than the profile allows",
            Error::BadExtentMap => "extent map outside the profile",
            Error::BadInode => "self-contradictory inode",
            Error::FileTooLarge => "file larger than MAX_FILE_BYTES",
            Error::BufferTooSmall => "output buffer smaller than the file",
        };
        f.write_str(text)
    }
}

fn rd16(data: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let bytes = data.get(offset..end)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn rd32(data: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let bytes = data.get(offset..end)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// One leaf extent: `len` blocks starting at filesystem block `physical`, whose
/// first file block is `logical`.
#[derive(Clone, Copy)]
struct Span {
    logical: u64,
    physical: u64,
    len: u64,
}

/// At most [`MAX_SPANS`] leaf extents, in on-disk order.
struct Map {
    spans: [Span; MAX_SPANS],
    count: usize,
}

impl Map {
    const fn new() -> Self {
        Self {
            spans: [Span {
                logical: 0,
                physical: 0,
                len: 0,
            }; MAX_SPANS],
            count: 0,
        }
    }

    fn push(&mut self, span: Span) -> Result<(), Error> {
        if self.count >= MAX_SPANS {
            return Err(Error::BadExtentMap);
        }
        self.spans[self.count] = span;
        self.count += 1;
        Ok(())
    }

    fn physical(&self, logical: u64) -> Option<u64> {
        let mut index = 0;
        while index < self.count {
            let span = self.spans[index];
            if logical >= span.logical {
                let delta = logical - span.logical;
                if delta < span.len {
                    return span.physical.checked_add(delta);
                }
            }
            index += 1;
        }
        None
    }
}

/// The inode fields this slice reads. `block` is the 60-byte `i_block` array.
struct Inode {
    mode: u16,
    size_lo: u32,
    size_high: u32,
    links_count: u16,
    blocks_lo: u32,
    flags: u32,
    block: [u8; 60],
}

/// A validated ext4 image view for one closed profile.
#[derive(Clone, Copy)]
pub struct Fs<'a> {
    /// Only `[..s_blocks_count * block_size]` of the caller's slice: every read
    /// below is bounded by this, so bytes after the declared device are never
    /// reachable, whatever the caller passed in.
    image: &'a [u8],
    block_size: usize,
    blocks_count: u64,
    /// Number of block groups implied by `s_blocks_count` and `s_blocks_per_group`.
    groups: u64,
    inodes_count: u32,
    inodes_per_group: u32,
    inode_size: usize,
    /// Blocks occupied by one group's inode table.
    inode_table_blocks: u64,
    gdt_offset: usize,
}

impl<'a> Fs<'a> {
    /// Validate the closed profile over `image` and return a read-only view.
    ///
    /// The image is the whole filesystem as a byte slice, in filesystem block
    /// order from block 0. Only the declared device is read: the view keeps
    /// `image[..s_blocks_count * block_size]`, so trailing bytes are tolerated
    /// and cannot be reached by any block, inode table or descriptor pointer;
    /// a slice shorter than the declared device is refused.
    pub fn open(image: &'a [u8]) -> Result<Self, Error> {
        let sb = image
            .get(SUPERBLOCK_OFFSET..SUPERBLOCK_OFFSET + SUPERBLOCK_BYTES)
            .ok_or(Error::Truncated)?;

        if rd16(sb, 0x38).ok_or(Error::Truncated)? != SUPER_MAGIC {
            return Err(Error::BadMagic);
        }
        if rd32(sb, 0x4C).ok_or(Error::Truncated)? != DYNAMIC_REVISION {
            return Err(Error::BadRevision);
        }

        let compat = rd32(sb, 0x5C).ok_or(Error::Truncated)?;
        let incompat = rd32(sb, 0x60).ok_or(Error::Truncated)?;
        let ro_compat = rd32(sb, 0x64).ok_or(Error::Truncated)?;
        if compat & !COMPAT_ALLOWED != 0
            || incompat & !INCOMPAT_ALLOWED != 0
            || ro_compat & !RO_COMPAT_ALLOWED != 0
            || incompat & INCOMPAT_REQUIRED != INCOMPAT_REQUIRED
            || rd16(sb, 0xFE).ok_or(Error::Truncated)? != 0
        {
            return Err(Error::UnsupportedFeature);
        }

        let state = rd16(sb, 0x3A).ok_or(Error::Truncated)?;
        if state & STATE_VALID_FS == 0 || state & STATE_ERROR_FS != 0 {
            return Err(Error::NotClean);
        }

        let log_block_size = rd32(sb, 0x18).ok_or(Error::Truncated)?;
        let log_cluster_size = rd32(sb, 0x1C).ok_or(Error::Truncated)?;
        if log_block_size > 2 || log_cluster_size != log_block_size {
            return Err(Error::UnsupportedBlockSize);
        }
        let block_size = 1024usize << log_block_size;

        let inode_size = rd16(sb, 0x58).ok_or(Error::Truncated)? as usize;
        if inode_size < INODE_MIN_BYTES || !inode_size.is_multiple_of(4) || inode_size > block_size
        {
            return Err(Error::UnsupportedInodeSize);
        }

        let blocks_count = rd32(sb, 0x4).ok_or(Error::Truncated)? as u64;
        let first_data_block = rd32(sb, 0x14).ok_or(Error::Truncated)? as u64;
        let blocks_per_group = rd32(sb, 0x20).ok_or(Error::Truncated)? as u64;
        let inodes_per_group = rd32(sb, 0x28).ok_or(Error::Truncated)?;
        let inodes_count = rd32(sb, 0x0).ok_or(Error::Truncated)?;

        let expected_first = if block_size == 1024 { 1 } else { 0 };
        if blocks_count == 0
            || first_data_block != expected_first
            || blocks_per_group == 0
            || blocks_per_group > (block_size as u64) * 8
            || inodes_per_group < 2
            || inodes_count < 3
        {
            return Err(Error::BadGeometry);
        }

        let device_bytes = blocks_count
            .checked_mul(block_size as u64)
            .ok_or(Error::BadGeometry)?;
        if device_bytes > image.len() as u64 {
            return Err(Error::Truncated);
        }
        // Everything below works on the declared device only. Keeping the
        // caller's slice would let a crafted block or inode table pointer
        // resolve into bytes that are not part of the filesystem.
        let device_bytes = usize::try_from(device_bytes).map_err(|_| Error::Truncated)?;
        let image = image.get(..device_bytes).ok_or(Error::Truncated)?;

        let data_blocks = blocks_count
            .checked_sub(first_data_block)
            .ok_or(Error::BadGeometry)?;
        if data_blocks == 0 {
            return Err(Error::BadGeometry);
        }
        let groups = data_blocks.div_ceil(blocks_per_group);

        let gdt_block = first_data_block.checked_add(1).ok_or(Error::BadGeometry)?;
        let gdt_bytes = gdt_block
            .checked_mul(block_size as u64)
            .ok_or(Error::BadGeometry)?;
        let gdt_offset = usize::try_from(gdt_bytes).map_err(|_| Error::BadGeometry)?;

        // The group descriptor table must hold one 32-byte descriptor per
        // declared group inside the declared device.
        let gdt_descriptors = groups
            .checked_mul(GROUP_DESC_BYTES as u64)
            .and_then(|bytes| bytes.checked_add(gdt_offset as u64))
            .ok_or(Error::BadGeometry)?;
        if gdt_descriptors > device_bytes as u64 {
            return Err(Error::BadGeometry);
        }

        let table_bytes = (inodes_per_group as u64)
            .checked_mul(inode_size as u64)
            .ok_or(Error::BadGeometry)?;
        let inode_table_blocks = table_bytes.div_ceil(block_size as u64);

        let fs = Self {
            image,
            block_size,
            blocks_count,
            groups,
            inodes_count,
            inodes_per_group,
            inode_size,
            inode_table_blocks,
            gdt_offset,
        };

        // Group 0 must be addressable and its inode table must fit in the
        // declared block count; otherwise nothing later can be trusted.
        fs.inode_table_block(0)?;

        Ok(fs)
    }

    /// The filesystem block size this view was opened with.
    pub fn block_size(&self) -> usize {
        self.block_size
    }

    /// Resolve `name` in the root directory and copy that regular file's whole
    /// content into `out`, returning the number of bytes copied.
    ///
    /// `out` must be at least as long as the file; otherwise nothing is copied
    /// and [`Error::BufferTooSmall`] is returned. The whole root directory is
    /// validated before the target inode is consulted, so a malformed directory
    /// is reported even when the target name appears before the damage.
    pub fn read_root_file(&self, name: &[u8], out: &mut [u8]) -> Result<usize, Error> {
        check_name(name)?;

        let root = self.read_inode(ROOT_INO)?;
        if root.mode & S_IFMT != S_IFDIR || root.flags & EXTENTS_FL == 0 || root.size_high != 0 {
            return Err(Error::BadRoot);
        }
        if root.flags & !INODE_FLAGS_ALLOWED != 0 {
            return Err(Error::UnsupportedInodeFlags);
        }
        let block_size = self.block_size as u64;
        let dir_size = root.size_lo as u64;
        if dir_size == 0 || !dir_size.is_multiple_of(block_size) || dir_size > MAX_DIR_BYTES {
            return Err(Error::BadDirectory);
        }
        let dir_blocks = dir_size / block_size;
        let dir_map = self.data_map(&root, dir_blocks)?;

        // Scan every directory block, not just up to the match: the result must
        // not depend on where a malformed entry sits, and a second occurrence of
        // the name must be refused rather than silently preferred.
        let mut found: Option<(u32, u8)> = None;
        let mut logical = 0u64;
        while logical < dir_blocks {
            let physical = dir_map.physical(logical).ok_or(Error::BadExtentMap)?;
            let block = self.block(physical)?;
            let mut offset = 0usize;
            while offset < block.len() {
                let remaining = block.len() - offset;
                let inode_no = rd32(block, offset).ok_or(Error::BadDirectory)?;
                let rec_len = rd16(block, offset + 4).ok_or(Error::BadDirectory)? as usize;
                let name_len = *block.get(offset + 6).ok_or(Error::BadDirectory)? as usize;
                let file_type = *block.get(offset + 7).ok_or(Error::BadDirectory)?;
                if rec_len < DIR_ENTRY_MIN || !rec_len.is_multiple_of(4) || rec_len > remaining {
                    return Err(Error::BadDirectory);
                }
                if name_len > rec_len - DIR_ENTRY_MIN {
                    return Err(Error::BadDirectory);
                }
                if inode_no != 0 {
                    if name_len == 0 || file_type > DIR_FT_SYMLINK {
                        return Err(Error::BadDirectory);
                    }
                    let entry_name = block
                        .get(offset + DIR_ENTRY_MIN..offset + DIR_ENTRY_MIN + name_len)
                        .ok_or(Error::BadDirectory)?;
                    if entry_name == name {
                        if found.is_some() {
                            return Err(Error::AmbiguousName);
                        }
                        found = Some((inode_no, file_type));
                    }
                }
                offset += rec_len;
            }
            logical += 1;
        }

        let (inode_no, file_type) = found.ok_or(Error::NotFound)?;
        if file_type != DIR_FT_REG_FILE {
            return Err(Error::NotRegular);
        }

        let inode = self.read_inode(inode_no)?;
        if inode.mode & S_IFMT != S_IFREG {
            return Err(Error::NotRegular);
        }
        if inode.flags & !INODE_FLAGS_ALLOWED != 0 {
            return Err(Error::UnsupportedInodeFlags);
        }
        if inode.links_count == 0 || inode.size_high != 0 {
            return Err(Error::BadInode);
        }

        let len = inode.size_lo as u64;
        if len > MAX_FILE_BYTES {
            return Err(Error::FileTooLarge);
        }
        let blocks = len.div_ceil(block_size);
        let map = self.data_map(&inode, blocks)?;

        // `i_blocks` counts 512-byte sectors when the huge_file feature is off,
        // which the profile requires. It may exceed the data blocks (an xattr
        // block, for instance), so only the lower bound is checked.
        let needed_sectors = blocks
            .checked_mul((self.block_size / 512) as u64)
            .ok_or(Error::BadInode)?;
        if (inode.blocks_lo as u64) < needed_sectors {
            return Err(Error::BadInode);
        }

        if len > out.len() as u64 {
            return Err(Error::BufferTooSmall);
        }

        let mut copied = 0usize;
        while copied < len as usize {
            let logical = (copied / self.block_size) as u64;
            let physical = map.physical(logical).ok_or(Error::BadExtentMap)?;
            let block = self.block(physical)?;
            let remaining = len as usize - copied;
            let take = core::cmp::min(remaining, self.block_size);
            let source = block.get(..take).ok_or(Error::BadExtentMap)?;
            let target = out
                .get_mut(copied..copied + take)
                .ok_or(Error::BufferTooSmall)?;
            target.copy_from_slice(source);
            copied += take;
        }
        Ok(copied)
    }

    /// The block number of the inode table for `group`.
    ///
    /// The group must be one the superblock actually declares, so a descriptor
    /// slot past the table cannot resolve to unrelated in-image bytes, and the
    /// whole table must lie inside the declared block count.
    fn inode_table_block(&self, group: u32) -> Result<u64, Error> {
        if group as u64 >= self.groups {
            return Err(Error::BadGeometry);
        }
        let offset = (group as u64)
            .checked_mul(GROUP_DESC_BYTES as u64)
            .and_then(|group_bytes| group_bytes.checked_add(self.gdt_offset as u64))
            .ok_or(Error::BadGeometry)?;
        let offset = usize::try_from(offset).map_err(|_| Error::BadGeometry)?;
        let end = offset
            .checked_add(GROUP_DESC_BYTES as usize)
            .ok_or(Error::BadGeometry)?;
        let descriptor = self.image.get(offset..end).ok_or(Error::Truncated)?;
        let table = rd32(descriptor, 8).ok_or(Error::Truncated)? as u64;
        if table == 0
            || table
                .checked_add(self.inode_table_blocks)
                .ok_or(Error::BadGeometry)?
                > self.blocks_count
        {
            return Err(Error::BadGeometry);
        }
        Ok(table)
    }

    /// Decode one inode by number, including its raw 60-byte `i_block` array.
    fn read_inode(&self, ino: u32) -> Result<Inode, Error> {
        if ino == 0 || ino > self.inodes_count {
            return Err(Error::BadInode);
        }
        let group = (ino - 1) / self.inodes_per_group;
        let table_block = self.inode_table_block(group)?;
        let index = ((ino - 1) % self.inodes_per_group) as u64;
        let offset = table_block
            .checked_mul(self.block_size as u64)
            .and_then(|base| {
                index
                    .checked_mul(self.inode_size as u64)
                    .and_then(|within| base.checked_add(within))
            })
            .ok_or(Error::BadGeometry)?;
        let end = offset
            .checked_add(self.inode_size as u64)
            .ok_or(Error::BadGeometry)?;
        let offset = usize::try_from(offset).map_err(|_| Error::BadGeometry)?;
        let end = usize::try_from(end).map_err(|_| Error::BadGeometry)?;
        let raw = self.image.get(offset..end).ok_or(Error::Truncated)?;

        let extent_bytes = raw
            .get(0x28..0x28 + 60)
            .ok_or(Error::UnsupportedInodeSize)?;
        let mut block = [0u8; 60];
        block.copy_from_slice(extent_bytes);
        Ok(Inode {
            mode: rd16(raw, 0x0).ok_or(Error::Truncated)?,
            size_lo: rd32(raw, 0x4).ok_or(Error::Truncated)?,
            links_count: rd16(raw, 0x1A).ok_or(Error::Truncated)?,
            blocks_lo: rd32(raw, 0x1C).ok_or(Error::Truncated)?,
            flags: rd32(raw, 0x20).ok_or(Error::Truncated)?,
            size_high: rd32(raw, 0x6C).ok_or(Error::Truncated)?,
            block,
        })
    }

    /// Decode and fully validate the inode's extent map against `blocks`, the
    /// number of file blocks the recorded size requires.
    fn data_map(&self, inode: &Inode, blocks: u64) -> Result<Map, Error> {
        if inode.flags & EXTENTS_FL == 0 {
            return Err(Error::NotExtents);
        }
        let root = &inode.block;
        if rd16(root, 0).ok_or(Error::NotExtents)? != EXTENTS_MAGIC {
            return Err(Error::NotExtents);
        }
        let entries = rd16(root, 2).ok_or(Error::BadExtentMap)?;
        let max = rd16(root, 4).ok_or(Error::BadExtentMap)?;
        let depth = rd16(root, 6).ok_or(Error::BadExtentMap)?;
        if depth > 1 {
            return Err(Error::DeepExtentTree);
        }
        if max as usize > INLINE_EXTENT_SLOTS || entries > max {
            return Err(Error::BadExtentMap);
        }

        let mut map = Map::new();
        if depth == 0 {
            collect_leaf(&mut map, root, entries)?;
        } else {
            if entries == 0 {
                return Err(Error::BadExtentMap);
            }
            let mut previous: Option<u64> = None;
            let mut index = 0usize;
            while index < entries as usize {
                let offset = EXTENT_HEADER_BYTES + EXTENT_ENTRY_BYTES * index;
                let first = rd32(root, offset).ok_or(Error::BadExtentMap)? as u64;
                let leaf_lo = rd32(root, offset + 4).ok_or(Error::BadExtentMap)? as u64;
                let leaf_hi = rd16(root, offset + 8).ok_or(Error::BadExtentMap)? as u64;
                if let Some(previous) = previous {
                    if first <= previous {
                        return Err(Error::BadExtentMap);
                    }
                } else if first != 0 {
                    return Err(Error::BadExtentMap);
                }
                previous = Some(first);

                let leaf_block = (leaf_hi << 32) | leaf_lo;
                let leaf = self.block(leaf_block)?;
                if rd16(leaf, 0).ok_or(Error::BadExtentMap)? != EXTENTS_MAGIC {
                    return Err(Error::BadExtentMap);
                }
                let leaf_entries = rd16(leaf, 2).ok_or(Error::BadExtentMap)?;
                let leaf_max = rd16(leaf, 4).ok_or(Error::BadExtentMap)?;
                let leaf_depth = rd16(leaf, 6).ok_or(Error::BadExtentMap)?;
                if leaf_depth != 0 {
                    return Err(Error::DeepExtentTree);
                }
                let node_slots = (self.block_size - EXTENT_HEADER_BYTES) / EXTENT_ENTRY_BYTES;
                if leaf_max as usize > node_slots || leaf_entries == 0 || leaf_entries > leaf_max {
                    return Err(Error::BadExtentMap);
                }
                // The index key is the first file block of the subtree, so it
                // must equal the leaf's own first logical block. Ascending keys
                // plus exact tiling of the file do not imply this.
                let leaf_first = rd32(leaf, EXTENT_HEADER_BYTES).ok_or(Error::BadExtentMap)? as u64;
                if leaf_first != first {
                    return Err(Error::BadExtentMap);
                }
                collect_leaf(&mut map, leaf, leaf_entries)?;
                index += 1;
            }
        }

        self.check_coverage(&map, blocks)?;
        Ok(map)
    }

    /// Require the spans to tile file blocks `0..blocks` exactly, in order, with
    /// every physical run inside the declared block count.
    fn check_coverage(&self, map: &Map, blocks: u64) -> Result<(), Error> {
        let mut cursor = 0u64;
        for span in map.spans.iter().take(map.count) {
            if span.logical != cursor {
                return Err(Error::BadExtentMap);
            }
            let end = span
                .physical
                .checked_add(span.len)
                .ok_or(Error::BadExtentMap)?;
            if end > self.blocks_count {
                return Err(Error::BadExtentMap);
            }
            cursor = cursor.checked_add(span.len).ok_or(Error::BadExtentMap)?;
        }
        if cursor != blocks {
            return Err(Error::BadExtentMap);
        }
        Ok(())
    }

    /// The image bytes of one whole filesystem block.
    fn block(&self, physical: u64) -> Result<&'a [u8], Error> {
        let offset = physical
            .checked_mul(self.block_size as u64)
            .ok_or(Error::BadExtentMap)?;
        let offset = usize::try_from(offset).map_err(|_| Error::BadExtentMap)?;
        let end = offset
            .checked_add(self.block_size)
            .ok_or(Error::BadExtentMap)?;
        self.image.get(offset..end).ok_or(Error::BadExtentMap)
    }
}

fn check_name(name: &[u8]) -> Result<(), Error> {
    if name.is_empty()
        || name.len() > MAX_NAME
        || name == b"."
        || name == b".."
        || name.contains(&b'/')
        || name.contains(&0)
    {
        return Err(Error::BadName);
    }
    Ok(())
}

/// Append the leaf extents of one extent-node block to `map`.
fn collect_leaf(map: &mut Map, node: &[u8], entries: u16) -> Result<(), Error> {
    let entries = entries as usize;
    let needed = EXTENT_HEADER_BYTES
        .checked_add(
            entries
                .checked_mul(EXTENT_ENTRY_BYTES)
                .ok_or(Error::BadExtentMap)?,
        )
        .ok_or(Error::BadExtentMap)?;
    if needed > node.len() {
        return Err(Error::BadExtentMap);
    }
    let mut index = 0usize;
    while index < entries {
        let offset = EXTENT_HEADER_BYTES + EXTENT_ENTRY_BYTES * index;
        let logical = rd32(node, offset).ok_or(Error::BadExtentMap)? as u64;
        let raw_len = rd16(node, offset + 4).ok_or(Error::BadExtentMap)?;
        if raw_len == 0 || raw_len > EXTENT_MAX_INIT_LEN {
            return Err(Error::BadExtentMap);
        }
        let start_hi = rd16(node, offset + 6).ok_or(Error::BadExtentMap)? as u64;
        let start_lo = rd32(node, offset + 8).ok_or(Error::BadExtentMap)? as u64;
        map.push(Span {
            logical,
            physical: (start_hi << 32) | start_lo,
            len: raw_len as u64,
        })?;
        index += 1;
    }
    Ok(())
}

/// Open `image`, resolve `name` in the root directory, and copy that regular
/// file's whole content into `out`. Equivalent to [`Fs::open`] followed by
/// [`Fs::read_root_file`].
pub fn read_root_file(image: &[u8], name: &[u8], out: &mut [u8]) -> Result<usize, Error> {
    Fs::open(image)?.read_root_file(name, out)
}
