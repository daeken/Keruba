//! Block and inode access for a clean, single-group ext4 volume.
//!
//! The caller serializes access, supplies directory contents, and manages name
//! lookup and link counts. `begin` persists the dirty flag before mutation.
//! `sync` persists pending inode and allocation changes. `finish` publishes
//! the clean flag after the caller has written all directory and inode changes.

mod checksum;
mod extents;
mod format;
mod index;
mod inode;
mod journal;
mod resize;
mod xattr;

pub(crate) use xattr::Attributes;
#[cfg(test)]
pub(crate) mod tests;

use checksum::{Checksums, InodeSeed};
use extents::{Map, block_count};
use format::Format;
use inode::Inode;
use journal::Journal;

pub const BLOCK_SIZE: usize = 4096;
pub const ROOT_INO: u32 = 2;
pub const FIRST_INO: u32 = 11;
pub const MAX_INODES: u32 = BLOCK_SIZE as u32 * 8;

pub type Block = [u8; BLOCK_SIZE];

pub trait Device {
    fn blocks(&self) -> u64;
    fn read(&mut self, block: u32, dst: &mut Block) -> Result<(), i32>;
    fn write(&mut self, block: u32, src: &Block) -> Result<(), i32>;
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
const MAX_BLOCKS: u32 = (BLOCK_SIZE * 8) as u32;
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

struct Payload<'a> {
    meta: Metadata,
    bytes: &'a [u8],
}

impl<'a> Payload<'a> {
    fn block(&self, logical: u32) -> Option<&'a [u8]> {
        let start = u64::from(logical) * BLOCK_SIZE as u64;
        if start >= self.meta.size {
            return None;
        }
        let start = start as usize;
        Some(&self.bytes[start..(start + BLOCK_SIZE).min(self.bytes.len())])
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

#[derive(Clone)]
pub struct Volume {
    format: Format,
    journal: Option<Journal>,
    // Only the VFS writeback copy may stage a journaled transaction.
    staged: bool,
    fsid: u64,
    blocks: u32,
    reserved_blocks: u32,
    inodes: u32,
    block_bitmap_at: u32,
    inode_bitmap_at: u32,
    inode_table_at: u32,
    block_bitmap: Block,
    inode_bitmap: Block,
    free_blocks: u32,
    free_inodes: u32,
    dirs: u16,
    extra_isize: u16,
    write_time: u32,
    updated: bool,
    state: State,
}

impl Volume {
    /// Check the complete inode and block allocation map before allowing writes.
    pub fn open(dev: &mut dyn Device) -> Result<Self, i32> {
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
        if get16(sb, 0x3a) != 1 || get32(sb, 0xe8) != 0 {
            return Err(EIO);
        }
        let blocks = get32(sb, 0x4);
        let reserved_blocks = get32(sb, 0x8);
        let free_blocks = get32(sb, 0xc);
        let inodes = get32(sb, 0);
        let free_inodes = get32(sb, 0x10);
        let per_group = get32(sb, 0x20);
        let min_extra = get16(sb, 0x15c);
        let extra_isize = get16(sb, 0x15e);
        let write_time = get32(sb, 0x30);
        // Linux folds the two little-endian halves of s_uuid for statfs.
        let fsid = u64::from_le_bytes(sb[0x68..0x70].try_into().unwrap())
            ^ u64::from_le_bytes(sb[0x70..0x78].try_into().unwrap());
        if !(MIN_BLOCKS..=MAX_BLOCKS).contains(&blocks)
            || u64::from(blocks) > dev.blocks()
            || blocks > per_group
            || per_group > MAX_BLOCKS
            || get32(sb, 0x24) != per_group
            || reserved_blocks > blocks
            || free_blocks > blocks
            || !(256..=MAX_INODES).contains(&inodes)
            || !inodes.is_multiple_of(INODES_PER_BLOCK)
            || free_inodes > inodes - (FIRST_INO - 1)
            || inodes != get32(sb, 0x28)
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
        let journal = if format.journal {
            let log = Journal::load(dev, sb, blocks)?;
            if !log.empty() {
                return Err(EIO);
            }
            Some(log)
        } else {
            None
        };
        dev.read(1, &mut buf)?;
        let desc: [u8; 64] = buf[..64].try_into().unwrap();
        format.check_group(&desc, inodes)?;
        let block_bitmap_at = get32(&buf, 0);
        let inode_bitmap_at = get32(&buf, 4);
        let inode_table_at = get32(&buf, 8);
        let dirs = get16(&buf, 16);
        let table_end = inode_table_at
            .checked_add(inodes / INODES_PER_BLOCK)
            .ok_or(EIO)?;
        let table = inode_table_at..table_end;
        if block_bitmap_at == inode_bitmap_at
            || !(2..blocks).contains(&block_bitmap_at)
            || !(2..blocks).contains(&inode_bitmap_at)
            || inode_table_at < 2
            || table_end > blocks
            || table.contains(&block_bitmap_at)
            || table.contains(&inode_bitmap_at)
            || u32::from(get16(&buf, 12)) != free_blocks
            || u32::from(get16(&buf, 14)) != free_inodes
            || get16(&buf, 18) & !4 != 0
        {
            return Err(EIO);
        }
        let mut block_bitmap = [0; BLOCK_SIZE];
        dev.read(block_bitmap_at, &mut block_bitmap)?;
        dev.read(inode_bitmap_at, &mut buf)?;
        format.check_bitmaps(&desc, &block_bitmap, &buf, inodes)?;
        if (0..FIRST_INO - 1).any(|bit| !bit_set(&buf, bit))
            || (inodes..MAX_BLOCKS).any(|bit| !bit_set(&buf, bit))
            || (blocks..MAX_BLOCKS).any(|bit| !bit_set(&block_bitmap, bit))
            || count_free(&buf, inodes) != free_inodes
            || count_free(&block_bitmap, blocks) != free_blocks
        {
            return Err(EIO);
        }
        let inode_bitmap = buf;
        let volume = Self {
            format,
            journal,
            staged: false,
            fsid,
            blocks,
            reserved_blocks,
            inodes,
            block_bitmap_at,
            inode_bitmap_at,
            inode_table_at,
            block_bitmap,
            inode_bitmap,
            free_blocks,
            free_inodes,
            dirs,
            extra_isize,
            write_time,
            updated: false,
            state: State::Clean,
        };
        volume.validate_allocations(dev)?;
        Ok(volume)
    }

    fn validate_allocations(&self, dev: &mut dyn Device) -> Result<(), i32> {
        let mut claimed = [0; BLOCK_SIZE];
        for block in [0, 1, self.block_bitmap_at, self.inode_bitmap_at] {
            set_bit(&mut claimed, block, true);
        }
        for block in self.inode_table_at..self.inode_table_end() {
            set_bit(&mut claimed, block, true);
        }
        let mut dirs = 0;
        let mut buf = [0; BLOCK_SIZE];
        for table_index in 0..self.inodes / INODES_PER_BLOCK {
            let first = table_index * INODES_PER_BLOCK;
            if !(first..first + INODES_PER_BLOCK).any(|bit| bit_set(&self.inode_bitmap, bit)) {
                continue;
            }
            dev.read(self.inode_table_at + table_index, &mut buf)?;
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
                    resize::validate(dev, bytes, self.format.reserved_gdt, claim)?;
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
                dirs += u16::from(kind == S_IFDIR);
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
        if dirs != self.dirs || count_free(&claimed, self.blocks) != self.free_blocks {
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
            - 4
            - self.inodes / INODES_PER_BLOCK
            - u32::from(self.format.reserved_gdt)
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
    pub fn free_inodes(&self) -> u32 {
        self.free_inodes
    }

    pub fn inode_allocated(&self, ino: u32) -> bool {
        (1..=self.inodes).contains(&ino) && bit_set(&self.inode_bitmap, ino - 1)
    }

    fn inode_table_end(&self) -> u32 {
        self.inode_table_at + self.inodes / INODES_PER_BLOCK
    }

    fn is_data_block(&self, block: u32) -> bool {
        (2..self.blocks).contains(&block)
            && block != self.block_bitmap_at
            && block != self.inode_bitmap_at
            && !(self.inode_table_at..self.inode_table_end()).contains(&block)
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
            self.inode_table_at + slot / INODES_PER_BLOCK,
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
        self.load_inode(dev, ino)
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

    pub(crate) fn stage(&self) -> (Self, Block) {
        let mut next = self.clone();
        next.staged = true;
        // Previously free blocks can be submitted ahead of the commit.
        // Keep this scratch bitmap in the batch, outside the mounted VFS.
        (next, self.block_bitmap.map(|byte| !byte))
    }

    pub(crate) fn publish(
        &mut self,
        dev: &mut dyn Device,
        keys: &[u32],
        data: &[Block],
        ordered: &Block,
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
        self.writable()?;
        Inode::check_data(meta, data)?;
        if !(FIRST_INO..=self.inodes).contains(&ino) {
            return Err(EINVAL);
        }
        if self.inode_allocated(ino) {
            return Err(EBUSY);
        }
        let generation = self.load_inode(dev, ino)?.generation().wrapping_add(1);
        let inode = Inode::new(meta.ctime, self.extra_isize, generation)?;
        self.install(
            dev,
            ino,
            inode,
            Payload { meta, bytes: data },
            &Map::new(),
            |logical, _| is_initialized(logical),
        )?;
        set_bit(&mut self.inode_bitmap, ino - 1, true);
        self.free_inodes -= 1;
        if meta.mode & S_IFMT == S_IFDIR {
            self.dirs += 1;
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
        self.replace_payload(dev, ino, meta, data, |_, initialized| initialized)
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
        self.replace_payload(dev, ino, meta, data, |logical, _| is_initialized(logical))
    }

    fn replace_payload(
        &mut self,
        dev: &mut dyn Device,
        ino: u32,
        meta: Metadata,
        data: &[u8],
        is_initialized: impl Fn(u32, bool) -> bool,
    ) -> Result<(), i32> {
        self.writable()?;
        Inode::check_data(meta, data)?;
        let inode = self.inode(dev, ino)?;
        let old = inode.metadata()?;
        if old.mode & S_IFMT != meta.mode & S_IFMT {
            return Err(EINVAL);
        }
        let map = self.map(dev, ino, &inode, old)?;
        self.install(
            dev,
            ino,
            inode,
            Payload { meta, bytes: data },
            &map,
            is_initialized,
        )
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
        payload: Payload<'_>,
        old: &Map,
        is_initialized: impl Fn(u32, bool) -> bool,
    ) -> Result<(), i32> {
        inode.set_metadata(payload.meta)?;
        let mut bitmap = self.block_bitmap;
        let mut map = Map::new();
        let mut next_free = 2;
        let kind = payload.meta.mode & S_IFMT;
        let fast = kind == S_IFLNK && payload.bytes.len() < inode::PAYLOAD_SIZE;
        let materialize = |logical: u32, already_initialized: bool| {
            !fast
                && payload.block(logical).is_some_and(|bytes| {
                    kind != S_IFREG
                        || is_initialized(logical, already_initialized)
                        || bytes.iter().any(|&byte| byte != 0)
                })
        };
        old.visit_data(|logical, physical| {
            if !materialize(logical, matches!(old.physical(logical), Some((_, false)))) {
                set_bit(&mut bitmap, physical, false);
            }
            Ok(())
        })?;
        for &physical in old.nodes() {
            set_bit(&mut bitmap, physical, false);
        }
        let retained = bitmap;
        for logical in 0..block_count(payload.meta.size) {
            let logical = logical as u32;
            let physical = match old.physical(logical) {
                Some((physical, _)) if bit_set(&retained, physical) => physical,
                None if materialize(logical, false) => {
                    allocate(&mut bitmap, self.blocks, &mut next_free)?
                }
                _ => continue,
            };
            map.add_block(logical, physical)?;
        }
        for index in 0..map.node_count() {
            let prior = old.nodes().get(index).copied();
            let physical = match prior.filter(|&block| !bit_set(&bitmap, block)) {
                Some(block) => {
                    set_bit(&mut bitmap, block, true);
                    block
                }
                None => allocate(&mut bitmap, self.blocks, &mut next_free)?,
            };
            map.set_node(index, physical);
        }
        if fast {
            inode.set_fast_symlink(payload.bytes);
        } else {
            inode.set_extent_payload(&map);
        }
        self.state = State::Failed;
        let seed = self.seed(ino, &inode);
        let mut old_block = [0; BLOCK_SIZE];
        let mut next_block = [0; BLOCK_SIZE];
        map.visit_data(|logical, physical| {
            let data = payload.block(logical).ok_or(EIO)?;
            next_block[..data.len()].copy_from_slice(data);
            next_block[data.len()..].fill(0);
            if kind == S_IFDIR && seed.is_some_and(|s| !s.seal_dir(&mut next_block)) {
                return Err(EIO);
            }
            dev.read(physical, &mut old_block)?;
            if old_block != next_block {
                if kind == S_IFREG && old.physical(logical).is_some_and(|(at, _)| at == physical) {
                    dev.overwrite_data(physical, &next_block)?;
                } else {
                    dev.write(physical, &next_block)?;
                }
            }
            Ok(())
        })?;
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
        self.write_inode(dev, ino, &inode)?;
        if self.block_bitmap != bitmap {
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
            set_bit(&mut self.block_bitmap, block, false);
            Ok(())
        })?;
        self.free_blocks += map.sectors() / (BLOCK_SIZE as u32 / 512);
        self.free_inodes += 1;
        if meta.mode & S_IFMT == S_IFDIR {
            self.dirs -= 1;
        }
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
            dev.write(self.block_bitmap_at, &self.block_bitmap)?;
            dev.write(self.inode_bitmap_at, &self.inode_bitmap)?;
            let mut buf = [0; BLOCK_SIZE];
            dev.read(1, &mut buf)?;
            put16(&mut buf, 12, self.free_blocks as u16);
            put16(&mut buf, 14, self.free_inodes as u16);
            put16(&mut buf, 16, self.dirs);
            if let Some(cs) = self.format.checksums {
                let desc = &mut buf[..64];
                let unused = (0..self.inodes)
                    .rev()
                    .take_while(|&i| !bit_set(&self.inode_bitmap, i))
                    .count() as u16;
                put16(desc, 28, unused.min(get16(desc, 28)));
                if !cs.seal_block_bitmap(desc, &self.block_bitmap)
                    || !cs.seal_inode_bitmap(desc, &self.inode_bitmap)
                    || !cs.seal_group(desc)
                {
                    return Err(EIO);
                }
            }
            dev.write(1, &buf)?;
            self.write_super(dev, false)?;
            dev.flush()?;
            self.updated = false;
        }
        self.state = State::Dirty;
        Ok(())
    }

    pub fn finish(&mut self, dev: &mut dyn Device) -> Result<(), i32> {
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

fn allocate(bits: &mut Block, blocks: u32, next: &mut u32) -> Result<u32, i32> {
    let block = (*next..blocks)
        .find(|&block| !bit_set(bits, block))
        .ok_or(ENOSPC)?;
    set_bit(bits, block, true);
    *next = block + 1;
    Ok(block)
}

fn count_free(bits: &[u8], end: u32) -> u32 {
    (0..end).filter(|&bit| !bit_set(bits, bit)).count() as u32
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
