//! Block and inode access for a bounded ext4 volume.
//!
//! The caller serializes access, supplies directory contents, and manages name
//! lookup and link counts. `begin` persists the dirty flag before mutation.
//! `sync` persists pending inode and allocation changes. `finish` publishes
//! the clean flag after the caller has written all directory and inode changes.

mod allocation;
mod checksum;
mod extents;
mod format;
mod free_search;
mod groups;
mod held;
mod index;
mod inode;
mod install_data;
mod journal;
mod range;
mod reserve;
mod resize;
mod xattr;

pub(crate) use allocation::Placements;
pub(crate) use xattr::Attributes;
#[cfg(test)]
pub(crate) mod tests;

#[cfg(keruba_dynamic_disk)]
extern crate alloc;
#[cfg(keruba_dynamic_disk)]
use self::alloc::vec::Vec;
use checksum::{Checksums, InodeSeed};
use extents::{Map, block_count};
use format::Format;
use groups::Groups;
use inode::Inode;
use journal::Journal;
pub(crate) use reserve::Reserve;

pub const BLOCK_SIZE: usize = 4096;
pub const ROOT_INO: u32 = 2;
pub const FIRST_INO: u32 = 11;
#[cfg(not(keruba_dynamic_disk))]
const MAX_GROUPS: usize = if cfg!(feature = "server-root") { 16 } else { 4 };
pub(crate) const MAX_ORPHANS: usize = 32;
const BITMAP_BITS: u32 = BLOCK_SIZE as u32 * 8;
// Fixed-profile import tables retain their independent inode limit.
#[cfg(not(keruba_dynamic_disk))]
pub const MAX_INODES: u32 = 131_072;

pub type Block = [u8; BLOCK_SIZE];

pub trait Device {
    fn blocks(&self) -> u64;
    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32>;
    /// Read consecutive physical blocks into the corresponding output blocks.
    #[cfg(feature = "server-root")]
    fn read_blocks(&mut self, first: u32, dst: &mut [Block]) -> Result<(), i32> {
        for (block, bytes) in (u64::from(first)..).zip(dst) {
            self.read(u32::try_from(block).map_err(|_| EINVAL)?, bytes)?;
        }
        Ok(())
    }
    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32>;
    /// Consecutive blocks within one write phase. A failure may leave a
    /// partial write, just as separate requests can. No flush is implied.
    #[cfg(feature = "server-root")]
    fn write_blocks(&mut self, first: u32, src: &[Block]) -> Result<(), i32> {
        for (block, bytes) in (u64::from(first)..).zip(src) {
            self.write(u32::try_from(block).map_err(|_| EINVAL)?, bytes)?;
        }
        Ok(())
    }
    /// A regular file retains the same physical block at the same offset.
    fn overwrite_data(&mut self, block: u32, src: &Block) -> Result<(), i32> {
        self.write(block, src)
    }
    fn flush(&mut self) -> Result<(), i32>;
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Time {
    pub sec: i64,
    pub nsec: u32,
}

impl Time {
    pub(crate) fn validate(self) -> Result<(), i32> {
        const MAX_SECONDS: i64 = i32::MAX as i64 + (3 << 32);
        if self.nsec >= 1_000_000_000 {
            return Err(EINVAL);
        }
        if !(i64::from(i32::MIN)..=MAX_SECONDS).contains(&self.sec) {
            return Err(EOVERFLOW);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Metadata {
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub links: u16,
    pub size: u64,
    pub atime: Time,
    pub mtime: Time,
    pub ctime: Time,
}

const ENOENT: i32 = 2;
const EIO: i32 = 5;
const EBUSY: i32 = 16;
const EINVAL: i32 = 22;
const EFBIG: i32 = 27;
const ENOSPC: i32 = 28;
const EROFS: i32 = 30;
const EOVERFLOW: i32 = 75;
const EOPNOTSUPP: i32 = 95;

const SUPER: usize = 1024;
const INODE_SIZE: usize = 256;
const INODES_PER_BLOCK: u32 = (BLOCK_SIZE / INODE_SIZE) as u32;
const MIN_BLOCKS: u32 = 8 * 1024 * 1024 / BLOCK_SIZE as u32;
#[cfg(not(keruba_dynamic_disk))]
pub(crate) const MAX_BLOCKS: u32 = BITMAP_BITS * MAX_GROUPS as u32;
// This layout has a zero high block count, and uses zero-based u32 block IDs.
#[cfg(keruba_dynamic_disk)]
pub(crate) const MAX_BLOCKS: u32 = u32::MAX;
#[cfg(all(test, keruba_dynamic_disk))]
pub(crate) const TEST_BLOCKS: u32 = 1 << 24;
#[cfg(all(test, not(keruba_dynamic_disk)))]
pub(crate) const TEST_BLOCKS: u32 = MAX_BLOCKS;
pub const MAX_FILE_BYTES: u64 = MAX_BLOCKS as u64 * BLOCK_SIZE as u64;
#[cfg(not(keruba_dynamic_disk))]
const MAP_BYTES: usize = MAX_BLOCKS as usize / 8;
#[cfg(not(keruba_dynamic_disk))]
pub(crate) type AllocationMap = [u8; MAP_BYTES];
#[cfg(keruba_dynamic_disk)]
pub(crate) type AllocationMap = Vec<u8>;
type ClaimedBlocks = AllocationMap;

#[cfg(keruba_dynamic_disk)]
fn heap_filled<T: Copy>(count: usize, value: T) -> Result<Vec<T>, i32> {
    let mut items = Vec::new();
    items.try_reserve_exact(count).map_err(|_| ENOSPC)?;
    items.resize(count, value);
    Ok(items)
}
#[cfg(keruba_dynamic_disk)]
fn heap_copy<T: Copy>(source: &[T]) -> Result<Vec<T>, i32> {
    let mut items = Vec::new();
    items.try_reserve_exact(source.len()).map_err(|_| ENOSPC)?;
    items.extend_from_slice(source);
    Ok(items)
}

pub(crate) fn new_bitmap(bytes: usize, fill: u8) -> Result<AllocationMap, i32> {
    #[cfg(keruba_dynamic_disk)]
    return heap_filled(bytes, fill);
    #[cfg(not(keruba_dynamic_disk))]
    {
        debug_assert!(bytes <= MAP_BYTES);
        Ok([fill; MAP_BYTES])
    }
}

const S_IFMT: u16 = 0xf000;
const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xa000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Clean,
    Dirty,
    Failed,
}

/// Directory encoders produce exactly one complete logical block per
/// call and return whether another follows. Shape and block count are
/// checked independently of the encoder by the extent installation path.
enum Contents<'a> {
    Bytes(&'a [u8]),
    Directory(&'a mut dyn FnMut(&mut Block) -> Result<bool, i32>),
}

struct Payload<'a> {
    meta: Metadata,
    contents: Contents<'a>,
}

impl<'a> Payload<'a> {
    fn bytes(meta: Metadata, data: &'a [u8]) -> Self {
        Self {
            meta,
            contents: Contents::Bytes(data),
        }
    }

    fn check(&self) -> Result<(), i32> {
        match &self.contents {
            Contents::Bytes(data) => Inode::check_data(self.meta, data),
            Contents::Directory(_) if self.meta.mode & S_IFMT == S_IFDIR => {
                Inode::check_shape(self.meta)
            }
            Contents::Directory(_) => Err(EINVAL),
        }
    }

    fn block(&self, logical: u32) -> Option<&'a [u8]> {
        let Contents::Bytes(bytes) = self.contents else {
            return None;
        };
        let start = u64::from(logical) * BLOCK_SIZE as u64;
        if start >= self.meta.size {
            return None;
        }
        let start = start as usize;
        bytes.get(start..(start + BLOCK_SIZE).min(bytes.len()))
    }
}

/// Only a preflight capacity error is retryable. A device can itself
/// return ENOSPC after writing part of a transaction.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum PublishError {
    LogFull,
    Failed(i32),
}

impl From<i32> for PublishError {
    fn from(error: i32) -> Self {
        Self::Failed(error)
    }
}

#[cfg_attr(any(test, not(keruba_dynamic_disk)), derive(Clone))]
pub struct Volume {
    format: Format,
    journal: Option<Journal>,
    // Only the VFS writeback copy may stage a journaled transaction.
    staged: bool,
    held: [u32; MAX_ORPHANS],
    fsid: u64,
    blocks: u32,
    reserved_blocks: u32,
    inodes: u32,
    groups: Groups,
    block_bitmap: AllocationMap,
    inode_bitmap: AllocationMap,
    free_blocks: u32,
    free_inodes: u32,
    extra_isize: u16,
    write_time: u32,
    updated: bool,
    state: State,
}

impl Volume {
    /// Check the complete inode and block allocation map before allowing writes.
    pub fn open(dev: &mut dyn Device) -> Result<Self, i32> {
        let (volume, claimed) = Self::load_layout(dev, 0)?;
        volume.validate_allocations(dev, claimed)?;
        Ok(volume)
    }

    // A nonzero orphan head is permitted only in the journal recovery view.
    fn load_layout(dev: &mut dyn Device, orphan_head: u32) -> Result<(Self, ClaimedBlocks), i32> {
        if dev.blocks() < MIN_BLOCKS as u64 {
            return Err(EINVAL);
        }
        let mut buf = [0; BLOCK_SIZE];
        dev.read(0, &mut buf)?;
        let sb = &buf[SUPER..SUPER * 2];
        if get16(sb, 0x38) != 0xef53 {
            return Err(EINVAL);
        }
        if get32(sb, 0x4c) != 1
            || get32(sb, 0x48) != 0
            || get32(sb, 0x18) != 2
            || get32(sb, 0x1c) != 2
            || get32(sb, 0x54) != FIRST_INO
            || get16(sb, 0x58) != INODE_SIZE as u16
        {
            return Err(EOPNOTSUPP);
        }
        let format = Format::parse(sb)?;
        if get16(sb, 0x3a) != 1 || get32(sb, 0xe8) != orphan_head {
            return Err(EIO);
        }
        let blocks = get32(sb, 0x4);
        let reserved_blocks = get32(sb, 0x8);
        let free_blocks = get32(sb, 0xc);
        let inodes = get32(sb, 0);
        let free_inodes = get32(sb, 0x10);
        let min_extra = get16(sb, 0x15c);
        let extra_isize = get16(sb, 0x15e);
        let write_time = get32(sb, 0x30);
        // Linux folds the two little-endian halves of s_uuid for statfs.
        let fsid = u64::from_le_bytes(sb[0x68..0x70].try_into().unwrap())
            ^ u64::from_le_bytes(sb[0x70..0x78].try_into().unwrap());
        if !(MIN_BLOCKS..=MAX_BLOCKS).contains(&blocks)
            || u64::from(blocks) > dev.blocks()
            || reserved_blocks > blocks
            || free_blocks > blocks
            || inodes < 256
            || !inodes.is_multiple_of(INODES_PER_BLOCK)
            || free_inodes > inodes - (FIRST_INO - 1)
            || get32(sb, 0x14) != 0
            || get16(sb, 0x5a) != 0
            || get32(sb, 0x150) != 0
            || get32(sb, 0x154) != 0
            || get32(sb, 0x158) != 0
            || !(min_extra..=128).contains(&extra_isize)
            || !min_extra.is_multiple_of(4)
            || !extra_isize.is_multiple_of(4)
        {
            return Err(EIO);
        }
        #[cfg(not(keruba_dynamic_disk))]
        if inodes > MAX_INODES {
            return Err(EIO);
        }
        let journal = if format.journal {
            let log = Journal::load(dev, sb, blocks)?;
            if !log.empty() {
                return Err(EIO);
            }
            Some(log)
        } else {
            None
        };
        let (groups, descriptors) = Groups::read(format, sb, dev)?;
        let block_bitmap = new_bitmap(groups.block_map_bytes(), 0xff)?;
        let inode_bitmap = new_bitmap(inodes as usize / 8, 0xff)?;
        let mut volume = Self {
            format,
            journal,
            staged: false,
            held: [0; MAX_ORPHANS],
            fsid,
            blocks,
            reserved_blocks,
            inodes,
            groups,
            block_bitmap,
            inode_bitmap,
            free_blocks,
            free_inodes,
            extra_isize,
            write_time,
            updated: false,
            state: State::Clean,
        };
        let claimed = volume.load_maps(dev, &descriptors)?;
        Ok((volume, claimed))
    }

    fn validate_allocations(
        &self,
        dev: &mut dyn Device,
        mut claimed: ClaimedBlocks,
    ) -> Result<(), i32> {
        // Server's read transport can fetch up to 16 contiguous ext4 blocks.
        const SCAN_BLOCKS: u32 = if cfg!(feature = "server-root") { 16 } else { 1 };
        #[cfg(keruba_dynamic_disk)]
        let mut dirs = heap_filled(self.groups.count(), 0u16)?;
        #[cfg(not(keruba_dynamic_disk))]
        let mut dirs = [0u16; MAX_GROUPS];
        let mut tables = [[0; BLOCK_SIZE]; SCAN_BLOCKS as usize];
        let mut window = 0..0;
        let table_count = self.inodes / INODES_PER_BLOCK;
        let occupied = |index| {
            let first = index * INODES_PER_BLOCK;
            (first..first + INODES_PER_BLOCK).any(|bit| bit_set(&self.inode_bitmap, bit))
        };
        for table_index in 0..table_count {
            if !occupied(table_index) {
                continue;
            }
            if !window.contains(&table_index) {
                let block = self
                    .groups
                    .inode_block(table_index * INODES_PER_BLOCK + 1)?;
                let mut end = table_index + 1;
                // Skip empty table pages and stop where group tables are
                // physically disjoint. Validation still visits each inode.
                while end < table_count
                    && end - table_index < SCAN_BLOCKS
                    && occupied(end)
                    && self.groups.inode_block(end * INODES_PER_BLOCK + 1)?
                        == block + (end - table_index)
                {
                    end += 1;
                }
                #[cfg(feature = "server-root")]
                dev.read_blocks(block, &mut tables[..(end - table_index) as usize])?;
                #[cfg(not(feature = "server-root"))]
                dev.read(block, &mut tables[0])?;
                window = table_index..end;
            }
            let buf = &tables[(table_index - window.start) as usize];
            for (slot, bytes) in buf.as_chunks::<INODE_SIZE>().0.iter().enumerate() {
                let ino = table_index * INODES_PER_BLOCK + slot as u32 + 1;
                if !bit_set(&self.inode_bitmap, ino - 1) {
                    continue;
                }
                self.verify_inode(ino, bytes)?;
                let claim = |block| {
                    if !self.is_allocated_data(block) || bit_set(&claimed, block) {
                        return Err(EIO);
                    }
                    set_bit(&mut claimed, block, true);
                    Ok(())
                };
                if ino == resize::INO && self.format.resize {
                    resize::validate(
                        dev,
                        bytes,
                        self.format.reserved_gdt,
                        self.groups.descriptor_blocks(),
                        self.groups.backup_starts(),
                        claim,
                    )?;
                    continue;
                }
                let inode = Inode::from_bytes(bytes);
                if ino == journal::INO
                    && let Some(log) = self.journal
                {
                    log.validate(&inode, claim)?;
                    continue;
                }
                if ino < FIRST_INO && ino != ROOT_INO {
                    inode.check_reserved()?;
                    continue;
                }
                let meta = inode.metadata()?;
                self.checked_attributes(&inode, meta.mode)?;
                let kind = meta.mode & S_IFMT;
                if ino == ROOT_INO && kind != S_IFDIR {
                    return Err(EIO);
                }
                dirs[self.groups.inode_group(ino)?] += u16::from(kind == S_IFDIR);
                let map = self.map(dev, ino, &inode, meta)?;
                if inode.indexed() {
                    let Some((root, false)) = map.physical(0) else {
                        return Err(EIO);
                    };
                    let mut block = [0; BLOCK_SIZE];
                    dev.read(root, &mut block)?;
                    index::verify(
                        &block,
                        ino,
                        meta.size,
                        self.seed(ino, &inode).ok_or(EOPNOTSUPP)?,
                    )?;
                }
                map.visit_blocks(claim)?;
            }
        }
        if !self.groups.check_dirs(&dirs) || count_free(&claimed, self.blocks) != self.free_blocks {
            return Err(EIO);
        }
        for block in 0..self.blocks {
            if bit_set(&claimed, block) != bit_set(&self.block_bitmap, block) {
                return Err(EIO);
            }
        }
        Ok(())
    }

    pub fn fsid(&self) -> u64 {
        self.fsid
    }

    pub fn dir_limit(&self) -> usize {
        if self.format.checksums.is_some() {
            checksum::DIR_DATA_LEN
        } else {
            BLOCK_SIZE
        }
    }

    pub fn data_blocks(&self) -> u32 {
        // Static metadata, growth reservations and the internal journal.
        self.blocks
            - self.groups.overhead(self.format.reserved_gdt)
            - self.journal.map_or(0, |log| log.len)
    }

    pub fn blocks(&self) -> u32 {
        self.blocks
    }
    pub fn free_blocks(&self) -> u32 {
        self.free_blocks
    }
    pub fn reserved_blocks(&self) -> u32 {
        self.reserved_blocks
    }
    pub fn inodes(&self) -> u32 {
        self.inodes
    }
    pub(crate) fn inodes_per_group(&self) -> u32 {
        self.groups.inodes_per_group()
    }

    pub fn free_inodes(&self) -> u32 {
        self.free_inodes
    }

    pub fn inode_allocated(&self, ino: u32) -> bool {
        (1..=self.inodes).contains(&ino) && bit_set(&self.inode_bitmap, ino - 1)
    }

    fn is_data_block(&self, block: u32) -> bool {
        block < self.blocks && !self.groups.metadata_block(block)
    }

    fn is_allocated_data(&self, block: u32) -> bool {
        self.is_data_block(block) && bit_set(&self.block_bitmap, block)
    }

    fn inode_address(&self, ino: u32) -> Result<(u32, usize), i32> {
        if ino == 0 || ino > self.inodes {
            return Err(ENOENT);
        }
        let slot = ino - 1;
        Ok((
            self.groups.inode_block(ino)?,
            (slot % INODES_PER_BLOCK) as usize * INODE_SIZE,
        ))
    }

    fn verify_inode(&self, ino: u32, bytes: &[u8]) -> Result<(), i32> {
        if self
            .format
            .checksums
            .is_some_and(|cs| !cs.verify_inode(ino, bytes))
        {
            return Err(EIO);
        }
        Ok(())
    }

    fn seed(&self, ino: u32, inode: &Inode) -> Option<InodeSeed> {
        self.format
            .checksums
            .map(|cs| cs.inode_seed(ino, inode.generation()))
    }

    fn load_inode(&self, dev: &mut dyn Device, ino: u32) -> Result<Inode, i32> {
        let (block, offset) = self.inode_address(ino)?;
        let mut buf = [0; BLOCK_SIZE];
        dev.read(block, &mut buf)?;
        let bytes = &buf[offset..offset + INODE_SIZE];
        if self.inode_allocated(ino) {
            self.verify_inode(ino, bytes)?
        }
        Ok(Inode::from_bytes(bytes))
    }

    fn inode(&self, dev: &mut dyn Device, ino: u32) -> Result<Inode, i32> {
        if (ino < FIRST_INO && ino != ROOT_INO) || !self.inode_allocated(ino) {
            return Err(ENOENT);
        }
        let mut inode = self.load_inode(dev, ino)?;
        self.restore_held(ino, &mut inode)?;
        Ok(inode)
    }

    fn write_inode(&self, dev: &mut dyn Device, ino: u32, inode: &Inode) -> Result<(), i32> {
        let (block, offset) = self.inode_address(ino)?;
        let mut buf = [0; BLOCK_SIZE];
        dev.read(block, &mut buf)?;
        let slot = &mut buf[offset..offset + INODE_SIZE];
        if slot != inode.bytes() {
            slot.copy_from_slice(inode.bytes());
            if self
                .format
                .checksums
                .is_some_and(|cs| !cs.seal_inode(ino, slot))
            {
                return Err(EIO);
            }
            dev.write(block, &buf)?;
        }
        Ok(())
    }

    pub fn stat(&self, dev: &mut dyn Device, ino: u32) -> Result<Metadata, i32> {
        self.inode(dev, ino)?.metadata()
    }

    pub(crate) fn new_attributes(&self) -> Option<Attributes> {
        (self.format.checksums.is_some() && self.extra_isize == 32).then_some(Attributes::EMPTY)
    }

    fn checked_attributes(&self, inode: &Inode, mode: u16) -> Result<Option<Attributes>, i32> {
        let attributes = inode.attributes()?;
        // The classic profile lacks EXT_ATTR. Linux stores user attributes
        // on regular files and directories only.
        if self.format.checksums.is_none() || mode & S_IFMT == S_IFLNK {
            if attributes.is_some_and(|a| !a.is_empty()) {
                return Err(EOPNOTSUPP);
            }
            return Ok(None);
        }
        #[cfg(feature = "server-root")]
        if let Some(attrs) = &attributes {
            attrs.check_inode_kind(mode)?;
        }
        Ok(attributes)
    }

    pub(crate) fn cached_inode(
        &self,
        dev: &mut dyn Device,
        ino: u32,
    ) -> Result<(Metadata, u32, Option<Attributes>), i32> {
        let inode = self.inode(dev, ino)?;
        let meta = inode.metadata()?;
        Ok((
            meta,
            inode.sectors(),
            self.checked_attributes(&inode, meta.mode)?,
        ))
    }

    pub fn allocated_sectors(&self, dev: &mut dyn Device, ino: u32) -> Result<u32, i32> {
        let inode = self.inode(dev, ino)?;
        inode.metadata()?;
        Ok(inode.sectors())
    }

    /// Visit file block ranges with initialized on-disk data, in file order.
    pub fn initialized_blocks(
        &self,
        dev: &mut dyn Device,
        ino: u32,
        visit: impl FnMut(u32, u32) -> Result<(), i32>,
    ) -> Result<(), i32> {
        let inode = self.inode(dev, ino)?;
        self.map(dev, ino, &inode, inode.metadata()?)?
            .initialized_blocks(visit)
    }

    fn map(
        &self,
        dev: &mut dyn Device,
        ino: u32,
        inode: &Inode,
        meta: Metadata,
    ) -> Result<Map, i32> {
        if inode.fast_symlink(meta) {
            return Ok(Map::new());
        }
        let map = Map::load(dev, inode.payload(), self.seed(ino, inode), |block| {
            self.is_allocated_data(block)
        })?;
        map.check(meta, inode.sectors())?;
        Ok(map)
    }

    /// Read at most `out.len()` bytes, with zeroes for holes and unwritten extents.
    pub fn read(
        &self,
        dev: &mut dyn Device,
        ino: u32,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize, i32> {
        let inode = self.inode(dev, ino)?;
        self.read_bytes(dev, ino, &inode, offset, out)
    }

    /// Return the dirent payload limit. The index root has a full-length
    /// dotdot entry, while its leaves carry ordinary directory trailers.
    pub(crate) fn read_directory_block(
        &self,
        dev: &mut dyn Device,
        ino: u32,
        offset: u64,
        out: &mut Block,
    ) -> Result<usize, i32> {
        let inode = self.inode(dev, ino)?;
        if !offset.is_multiple_of(BLOCK_SIZE as u64)
            || inode.metadata()?.mode & S_IFMT != S_IFDIR
            || self.read_bytes(dev, ino, &inode, offset, out)? != BLOCK_SIZE
        {
            return Err(EIO);
        }
        Ok(if offset == 0 && inode.indexed() {
            BLOCK_SIZE
        } else {
            self.dir_limit()
        })
    }

    fn read_bytes(
        &self,
        dev: &mut dyn Device,
        ino: u32,
        inode: &Inode,
        offset: u64,
        out: &mut [u8],
    ) -> Result<usize, i32> {
        let meta = inode.metadata()?;
        let remaining = usize::try_from(meta.size.saturating_sub(offset)).unwrap_or(usize::MAX);
        let len = out.len().min(remaining);
        if len == 0 {
            return Ok(0);
        }
        if inode.fast_symlink(meta) {
            let offset = offset as usize;
            out[..len].copy_from_slice(&inode.payload()[offset..offset + len]);
            return Ok(len);
        }
        let map = self.map(dev, ino, inode, meta)?;
        let mut buf = [0; BLOCK_SIZE];
        let mut done = 0;
        while done < len {
            let pos = offset + done as u64;
            let file_block = (pos / BLOCK_SIZE as u64) as u32;
            let within = (pos % BLOCK_SIZE as u64) as usize;
            let take = (len - done).min(BLOCK_SIZE - within);
            #[cfg(feature = "server-root")]
            if within == 0
                && take == BLOCK_SIZE
                && meta.mode & S_IFMT == S_IFREG
                && let Some((physical, blocks)) =
                    map.initialized_run(file_block, (len - done) / BLOCK_SIZE)
            {
                let end = done + blocks * BLOCK_SIZE;
                let (dst, _) = out[done..end].as_chunks_mut::<BLOCK_SIZE>();
                dev.read_blocks(physical, dst)?;
                done = end;
                continue;
            }
            let dst = &mut out[done..done + take];
            match map.physical(file_block) {
                Some((physical, false)) => {
                    dev.read(physical, &mut buf)?;
                    if meta.mode & S_IFMT == S_IFDIR {
                        let seed = self.seed(ino, inode);
                        if file_block == 0 && inode.indexed() {
                            index::verify(&buf, ino, meta.size, seed.ok_or(EOPNOTSUPP)?)?;
                        } else if seed.is_some_and(|s| !s.verify_dir(&buf)) {
                            return Err(EIO);
                        }
                    }
                    dst.copy_from_slice(&buf[within..within + take]);
                }
                _ => dst.fill(0),
            }
            done += take;
        }
        Ok(len)
    }

    pub fn begin(&mut self, dev: &mut dyn Device) -> Result<(), i32> {
        match self.state {
            State::Clean => {}
            State::Dirty => return Ok(()),
            State::Failed => return Err(EIO),
        }
        self.state = State::Failed;
        self.write_super(dev, false)?;
        dev.flush()?;
        self.state = State::Dirty;
        Ok(())
    }

    fn copy_block_bitmap(&self) -> Result<AllocationMap, i32> {
        #[cfg(keruba_dynamic_disk)]
        return heap_copy(&self.block_bitmap);
        #[cfg(not(keruba_dynamic_disk))]
        Ok(self.block_bitmap)
    }

    pub(crate) fn stage(&self) -> Result<(Self, AllocationMap), i32> {
        // Previously free blocks can be submitted ahead of the commit.
        // Keep this scratch bitmap in the batch, outside the mounted VFS.
        let mut ordered = self.copy_block_bitmap()?;
        for byte in &mut ordered {
            *byte = !*byte;
        }
        #[cfg(not(keruba_dynamic_disk))]
        let mut next = self.clone();
        #[cfg(keruba_dynamic_disk)]
        let mut next = Self {
            format: self.format,
            journal: self.journal,
            staged: self.staged,
            held: self.held,
            fsid: self.fsid,
            blocks: self.blocks,
            reserved_blocks: self.reserved_blocks,
            inodes: self.inodes,
            groups: self.groups.try_copy()?,
            block_bitmap: self.copy_block_bitmap()?,
            inode_bitmap: heap_copy(&self.inode_bitmap)?,
            free_blocks: self.free_blocks,
            free_inodes: self.free_inodes,
            extra_isize: self.extra_isize,
            write_time: self.write_time,
            updated: self.updated,
            state: self.state,
        };
        next.staged = true;
        Ok((next, ordered))
    }

    pub(crate) fn publish(
        &mut self,
        dev: &mut dyn Device,
        keys: &[u32],
        data: &[Block],
        ordered: &AllocationMap,
    ) -> Result<(), PublishError> {
        if !self.staged || keys.len() != data.len() {
            return Err(EIO.into());
        }
        self.staged = false;
        if let Some(log) = self.journal.as_mut() {
            log.publish(dev, keys, data, ordered, self.write_time)?;
        } else {
            for (&key, bytes) in keys.iter().zip(data) {
                dev.write(key, bytes)?;
            }
            dev.flush()?;
        }
        Ok(())
    }

    fn writable(&self) -> Result<(), i32> {
        match self.state {
            State::Dirty if self.journal.is_some() && !self.staged => Err(EROFS),
            State::Dirty => Ok(()),
            State::Clean => Err(EROFS),
            State::Failed => Err(EIO),
        }
    }

    pub fn create(
        &mut self,
        dev: &mut dyn Device,
        meta: Metadata,
        data: &[u8],
    ) -> Result<u32, i32> {
        self.writable()?;
        let ino = (FIRST_INO..=self.inodes)
            .find(|&ino| !self.inode_allocated(ino))
            .ok_or(ENOSPC)?;
        self.create_at(dev, ino, meta, data)?;
        Ok(ino)
    }

    /// Allocate a caller-selected inode number at or above the first freeable inode.
    pub fn create_at(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        data: &[u8],
    ) -> Result<(), i32> {
        self.create_at_with_blocks(dev, ino, meta, data, |_| false)
    }

    /// Create an inode and store regular-file zero blocks selected by `is_initialized`.
    pub fn create_at_with_blocks(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        data: &[u8],
        is_initialized: impl Fn(u32) -> bool,
    ) -> Result<(), i32> {
        self.create_payload(dev, ino, Payload::bytes(meta, data), is_initialized)
    }

    /// The VFS has already measured the packed directory. Keep the
    /// normal allocation, checksum, staging and publication paths.
    pub(crate) fn store_directory(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        on_disk: bool,
        meta: Metadata,
        mut encode: impl FnMut(&mut Block) -> Result<bool, i32>,
    ) -> Result<(), i32> {
        let payload = Payload {
            meta,
            contents: Contents::Directory(&mut encode),
        };
        if on_disk {
            self.replace_payload(dev, ino, payload, |_, _| true)
        } else {
            self.create_payload(dev, ino, payload, |_| true)
        }
    }

    fn create_payload(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        payload: Payload<'_>,
        is_initialized: impl Fn(u32) -> bool,
    ) -> Result<(), i32> {
        self.writable()?;
        payload.check()?;
        let meta = payload.meta;
        if !(FIRST_INO..=self.inodes).contains(&ino) {
            return Err(EINVAL);
        }
        if self.inode_allocated(ino) {
            return Err(EBUSY);
        }
        let generation = self.load_inode(dev, ino)?.generation().wrapping_add(1);
        let inode = Inode::new(meta.ctime, self.extra_isize, generation)?;
        self.install(dev, ino, inode, payload, &Map::new(), |logical, _| {
            is_initialized(logical)
        })?;
        #[cfg(keruba_dynamic_disk)]
        self.groups.mark_inode_changed(ino)?;
        set_bit(&mut self.inode_bitmap, ino - 1, true);
        self.free_inodes -= 1;
        if meta.mode & S_IFMT == S_IFDIR {
            *self.groups.dirs_mut(ino)? += 1;
        }
        self.updated = true;
        Ok(())
    }

    pub fn replace(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        data: &[u8],
    ) -> Result<(), i32> {
        self.replace_payload(dev, ino, Payload::bytes(meta, data), |_, initialized| {
            initialized
        })
    }

    /// Replace an inode's payload and the set of materialized regular-file zero blocks.
    pub fn replace_with_blocks(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        data: &[u8],
        is_initialized: impl Fn(u32) -> bool,
    ) -> Result<(), i32> {
        self.replace_payload(dev, ino, Payload::bytes(meta, data), |logical, _| {
            is_initialized(logical)
        })
    }

    fn replace_payload(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        payload: Payload<'_>,
        is_initialized: impl Fn(u32, bool) -> bool,
    ) -> Result<(), i32> {
        self.writable()?;
        payload.check()?;
        let meta = payload.meta;
        let inode = self.inode(dev, ino)?;
        let old = inode.metadata()?;
        if old.mode & S_IFMT != meta.mode & S_IFMT {
            return Err(EINVAL);
        }
        let map = self.map(dev, ino, &inode, old)?;
        self.install(dev, ino, inode, payload, &map, is_initialized)
    }

    /// Apply after creating or updating this inode in the same staged
    /// batch. The final checksum covers the inode and its attributes.
    pub(crate) fn set_attributes(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        attributes: &Attributes,
    ) -> Result<(), i32> {
        self.writable()?;
        let mut inode = self.inode(dev, ino)?;
        let meta = inode.metadata()?;
        self.checked_attributes(&inode, meta.mode)?
            .ok_or(EOPNOTSUPP)?;
        inode.set_attributes(attributes)?;
        self.state = State::Failed;
        self.write_inode(dev, ino, &inode)?;
        self.state = State::Dirty;
        Ok(())
    }

    pub fn set_metadata(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
    ) -> Result<(), i32> {
        self.writable()?;
        let mut inode = self.inode(dev, ino)?;
        let old = inode.metadata()?;
        if old.mode & S_IFMT != meta.mode & S_IFMT || old.size != meta.size || meta.links == 0 {
            return Err(EINVAL);
        }
        inode.set_metadata(meta)?;
        self.state = State::Failed;
        self.write_inode(dev, ino, &inode)?;
        self.state = State::Dirty;
        Ok(())
    }

    fn install(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        mut inode: Inode,
        mut payload: Payload<'_>,
        old: &Map,
        is_initialized: impl Fn(u32, bool) -> bool,
    ) -> Result<(), i32> {
        inode.set_metadata(payload.meta)?;
        let mut bitmap = self.copy_block_bitmap()?;
        let mut map = Map::new();
        let kind = payload.meta.mode & S_IFMT;
        let blocks = block_count(payload.meta.size);
        let fast = kind == S_IFLNK && payload.meta.size < inode::PAYLOAD_SIZE as u64;
        // Directories and non-inline symlinks are dense. Allocation can
        // ask about a logical block repeatedly without advancing a stream.
        let materialize = |logical: u32, already_initialized: bool| {
            !fast
                && u64::from(logical) < blocks
                && (kind != S_IFREG
                    || is_initialized(logical, already_initialized)
                    || payload
                        .block(logical)
                        .is_some_and(|bytes| bytes.iter().any(|&byte| byte != 0)))
        };
        self.assign(&mut bitmap, ino, old, blocks, materialize, &mut map)?;
        if fast {
            inode.set_fast_symlink(payload.block(0).ok_or(EINVAL)?);
        } else {
            inode.set_extent_payload(&map);
        }
        self.state = State::Failed;
        let seed = self.seed(ino, &inode);
        payload.write_data(dev, &map, old, seed, self.staged)?;
        self.finish_install(dev, ino, &inode, Some(&map), bitmap)
    }

    /// Both whole-file and range edits publish the same extent checksums,
    /// inode contents and allocation accounting after staging the data.
    fn finish_install(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        inode: &Inode,
        changed: Option<&Map>,
        bitmap: AllocationMap,
    ) -> Result<(), i32> {
        if let Some(map) = changed {
            let seed = self.seed(ino, inode);
            let mut old_block = [0; BLOCK_SIZE];
            let mut next_block = [0; BLOCK_SIZE];
            for (index, physical) in map.nodes().iter().copied().enumerate() {
                map.encode_leaf(index, &mut next_block);
                if seed.is_some_and(|s| !s.seal_extent(&mut next_block)) {
                    return Err(EIO);
                }
                dev.read(physical, &mut old_block)?;
                if old_block != next_block {
                    dev.write(physical, &next_block)?;
                }
            }
        }
        self.write_inode(dev, ino, inode)?;
        if self.block_bitmap != bitmap {
            #[cfg(keruba_dynamic_disk)]
            self.groups
                .mark_block_bitmap_changes(&self.block_bitmap, &bitmap);
            self.free_blocks = count_free(&bitmap, self.blocks);
            self.block_bitmap = bitmap;
            self.updated = true;
        }
        self.state = State::Dirty;
        Ok(())
    }

    /// Release a final inode after the caller has removed its last directory entry.
    pub fn remove(&mut self, dev: &mut dyn Device, ino: u32) -> Result<(), i32> {
        self.writable()?;
        if ino == ROOT_INO {
            return Err(EBUSY);
        }
        let inode = self.inode(dev, ino)?;
        let meta = inode.metadata()?;
        let map = self.map(dev, ino, &inode, meta)?;
        let deleted = Inode::deleted(inode.generation(), self.write_time.max(1));
        self.state = State::Failed;
        self.write_inode(dev, ino, &deleted)?;
        map.visit_blocks(|block| {
            #[cfg(keruba_dynamic_disk)]
            self.groups.mark_block_changed(block);
            set_bit(&mut self.block_bitmap, block, false);
            Ok(())
        })?;
        self.free_blocks += map.sectors() / (BLOCK_SIZE as u32 / 512);
        self.free_inodes += 1;
        if meta.mode & S_IFMT == S_IFDIR {
            *self.groups.dirs_mut(ino)? -= 1;
        }
        #[cfg(keruba_dynamic_disk)]
        self.groups.mark_inode_changed(ino)?;
        set_bit(&mut self.inode_bitmap, ino - 1, false);
        self.state = State::Dirty;
        self.updated = true;
        Ok(())
    }

    fn write_super(&self, dev: &mut dyn Device, clean: bool) -> Result<(), i32> {
        let mut buf = [0; BLOCK_SIZE];
        dev.read(0, &mut buf)?;
        let sb = &mut buf[SUPER..SUPER * 2];
        put32(sb, 0xc, self.free_blocks);
        put32(sb, 0x10, self.free_inodes);
        put32(sb, 0xe8, self.held[0]);
        if self.journal.is_some() {
            // Like ext4, leave VALID_FS set. NEEDS_RECOVERY, rather than
            // s_state alone, distinguishes a live journaled filesystem.
            let flags = get32(sb, 0x60);
            put32(
                sb,
                0x60,
                if clean {
                    flags & !journal::RECOVER
                } else {
                    flags | journal::RECOVER
                },
            );
        } else {
            put16(sb, 0x3a, u16::from(clean));
        }
        if self.format.checksums.is_some() && !Checksums::seal_super(sb) {
            return Err(EIO);
        }
        dev.write(0, &buf)
    }

    pub fn sync(&mut self, dev: &mut dyn Device) -> Result<(), i32> {
        if self.state == State::Clean {
            return Ok(());
        }
        if self.journal.is_some() && !self.staged && self.state == State::Dirty {
            return dev.flush();
        }
        self.writable()?;
        self.state = State::Failed;
        dev.flush()?;
        if self.updated {
            self.write_maps(dev)?;
            self.write_super(dev, false)?;
            dev.flush()?;
            #[cfg(keruba_dynamic_disk)]
            self.groups.clear_dirty_maps();
            self.updated = false;
        }
        self.state = State::Dirty;
        Ok(())
    }

    pub fn finish(&mut self, dev: &mut dyn Device) -> Result<(), i32> {
        if self.held[0] != 0 {
            return Err(EBUSY);
        }
        if self.state == State::Clean {
            return Ok(());
        }
        self.sync(dev)?;
        self.state = State::Failed;
        self.write_super(dev, true)?;
        dev.flush()?;
        self.state = State::Clean;
        Ok(())
    }
}

fn allocate(bits: &mut AllocationMap, blocks: u32, next: &mut u32) -> Result<u32, i32> {
    free_search::claim(bits, blocks, next).ok_or(ENOSPC)
}

fn count_free(bits: &[u8], end: u32) -> u32 {
    let complete = end as usize / 8;
    let whole: u32 = bits[..complete].iter().map(|b| b.count_zeros()).sum();
    whole
        + (end / 8 * 8..end)
            .filter(|&bit| !bit_set(bits, bit))
            .count() as u32
}

fn bit_set(bits: &[u8], bit: u32) -> bool {
    bits[bit as usize / 8] & (1 << (bit % 8)) != 0
}

fn set_bit(bits: &mut [u8], bit: u32, value: bool) {
    let byte = &mut bits[bit as usize / 8];
    let mask = 1 << (bit % 8);
    if value {
        *byte |= mask;
    } else {
        *byte &= !mask;
    }
}

fn get16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn get32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn put16(buf: &mut [u8], off: usize, val: u16) {
    buf[off..off + 2].copy_from_slice(&val.to_le_bytes());
}

fn put32(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}
