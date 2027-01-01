use super::{
    BLOCK_SIZE, EFBIG, EINVAL, EIO, EOPNOTSUPP, INODE_SIZE, Metadata, S_IFDIR, S_IFLNK, S_IFMT,
    S_IFREG, Time,
    extents::{MAX_FILE_SIZE, Map},
    get16, get32, put16, put32,
};

pub(super) const PAYLOAD_SIZE: usize = 60;
const I_BLOCK: usize = 0x28;
const EXTENTS: u32 = 0x0008_0000;
const INDEX: u32 = 0x0000_1000;
const ADVISORY_FLAGS: u32 = 0x0000_0008 | 0x0000_0040 | 0x0000_0080 | 0x0001_0000 | 0x0002_0000;
const EXTRA_ISIZE: usize = 0x80;
const EPOCH_BITS: u32 = 2;
const EPOCH_MASK: u32 = (1 << EPOCH_BITS) - 1;

pub(super) struct Inode([u8; INODE_SIZE]);

impl Inode {
    pub(super) fn from_bytes(bytes: &[u8]) -> Self {
        let mut raw = [0; INODE_SIZE];
        raw.copy_from_slice(bytes);
        Self(raw)
    }

    pub(super) fn new(crtime: Time, extra_isize: u16, generation: u32) -> Result<Self, i32> {
        crtime.validate()?;
        let mut inode = Self([0; INODE_SIZE]);
        put16(&mut inode.0, EXTRA_ISIZE, extra_isize.max(32));
        put32(&mut inode.0, 0x64, generation);
        inode.set_time(0x90, 0x94, crtime);
        Ok(inode)
    }

    pub(super) fn deleted(generation: u32, time: u32) -> Self {
        let mut raw = [0; INODE_SIZE];
        put32(&mut raw, 0x14, time);
        put32(&mut raw, 0x64, generation);
        Self(raw)
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.0
    }

    pub(super) fn sectors(&self) -> u32 {
        get32(&self.0, 0x1c)
    }

    pub(super) fn generation(&self) -> u32 {
        get32(&self.0, 0x64)
    }

    pub(super) fn payload(&self) -> &[u8] {
        &self.0[I_BLOCK..I_BLOCK + PAYLOAD_SIZE]
    }

    pub(super) fn check_reserved(&self) -> Result<(), i32> {
        if get16(&self.0, 0) != 0
            || get32(&self.0, 0x4) != 0
            || get16(&self.0, 0x1a) != 0
            || get32(&self.0, 0x20) != 0
            || get32(&self.0, 0x68) != 0
            || get32(&self.0, 0x6c) != 0
            || get32(&self.0, 0x74) != 0
            || self.sectors() != 0
            || self.payload().iter().any(|&byte| byte != 0)
        {
            return Err(EOPNOTSUPP);
        }
        Ok(())
    }

    pub(super) fn fast_symlink(&self, meta: Metadata) -> bool {
        meta.mode & S_IFMT == S_IFLNK && meta.size < PAYLOAD_SIZE as u64
    }

    pub(super) fn indexed(&self) -> bool {
        get32(&self.0, 0x20) & INDEX != 0
    }

    pub(super) fn attributes(&self) -> Result<Option<super::Attributes>, i32> {
        let extra = usize::from(get16(&self.0, EXTRA_ISIZE));
        if EXTRA_ISIZE + extra == super::xattr::TAIL_OFFSET {
            return super::Attributes::decode(&self.0[EXTRA_ISIZE + extra..]).map(Some);
        }
        // Other supported extra-inode geometries must have an empty tail.
        let tail = self.0.get(EXTRA_ISIZE + extra.max(4)..).ok_or(EIO)?;
        if tail.iter().any(|&byte| byte != 0) {
            return Err(EOPNOTSUPP);
        }
        Ok(None)
    }

    pub(super) fn set_attributes(&mut self, attrs: &super::Attributes) -> Result<(), i32> {
        if get16(&self.0, EXTRA_ISIZE) != 32 {
            return Err(EOPNOTSUPP);
        }
        attrs.encode(&mut self.0[super::xattr::TAIL_OFFSET..])
    }

    /// Encode the next member of the legacy list in i_dtime. VFS holds
    /// the final reference and the directory update is in the same batch.
    pub(super) fn mark_unlinked(&mut self, next: u32) -> Result<(), i32> {
        let meta = self.metadata()?;
        if meta.mode & S_IFMT != S_IFREG || meta.links != 1 {
            return Err(EIO);
        }
        put16(&mut self.0, 0x1a, 0);
        put32(&mut self.0, 0x14, next);
        Ok(())
    }

    /// Present a live in-memory view to file I/O and orphan recovery.
    pub(super) fn prepare_unlinked(&mut self) -> Result<u32, i32> {
        if get16(&self.0, 0x1a) != 0 || get16(&self.0, 0) & S_IFMT != S_IFREG {
            return Err(EOPNOTSUPP);
        }
        let next = get32(&self.0, 0x14);
        put32(&mut self.0, 0x14, 0);
        put16(&mut self.0, 0x1a, 1);
        self.metadata()?;
        Ok(next)
    }

    pub(super) fn metadata(&self) -> Result<Metadata, i32> {
        let raw = &self.0;
        let flags = get32(raw, 0x20);
        let extra = get16(raw, EXTRA_ISIZE) as usize;
        if flags & !(EXTENTS | ADVISORY_FLAGS | INDEX) != 0
            || (self.indexed() && get16(raw, 0) & S_IFMT != S_IFDIR)
            || get32(raw, 0x68) != 0
            || get32(raw, 0x74) != 0
            || extra > INODE_SIZE - EXTRA_ISIZE
            || !extra.is_multiple_of(4)
        {
            return Err(EOPNOTSUPP);
        }
        // Import validates the optional inline attributes separately. Normal
        // file reads and metadata edits preserve the inode tail verbatim.
        let meta = Metadata {
            mode: get16(raw, 0),
            uid: u32::from(get16(raw, 0x2)) | u32::from(get16(raw, 0x78)) << 16,
            gid: u32::from(get16(raw, 0x18)) | u32::from(get16(raw, 0x7a)) << 16,
            links: get16(raw, 0x1a),
            size: u64::from(get32(raw, 0x4)) | u64::from(get32(raw, 0x6c)) << 32,
            atime: self.time(0x8, 0x8c)?,
            ctime: self.time(0xc, 0x84)?,
            mtime: self.time(0x10, 0x88)?,
        };
        if !matches!(meta.mode & S_IFMT, S_IFDIR | S_IFREG | S_IFLNK) {
            return Err(EOPNOTSUPP);
        }
        if get32(raw, 0x14) != 0 || Self::check_shape(meta).is_err() {
            return Err(EIO);
        }
        if self.fast_symlink(meta) {
            let size = meta.size as usize;
            if flags & EXTENTS != 0
                || self.sectors() != 0
                || self.payload()[..size].contains(&0)
                || self.payload()[size] != 0
            {
                return Err(EIO);
            }
        } else if flags & EXTENTS == 0 {
            return Err(EOPNOTSUPP);
        }
        Ok(meta)
    }

    pub(super) fn check_shape(meta: Metadata) -> Result<(), i32> {
        if meta.size > MAX_FILE_SIZE {
            return Err(EFBIG);
        }
        let kind = meta.mode & S_IFMT;
        if meta.links == 0
            || !matches!(kind, S_IFDIR | S_IFREG | S_IFLNK)
            || (kind == S_IFDIR && (meta.size == 0 || !meta.size.is_multiple_of(BLOCK_SIZE as u64)))
            || (kind == S_IFLNK && !(1..BLOCK_SIZE as u64).contains(&meta.size))
        {
            return Err(EINVAL);
        }
        Ok(())
    }

    pub(super) fn check_data(meta: Metadata, data: &[u8]) -> Result<(), i32> {
        Self::check_shape(meta)?;
        if meta.size != data.len() as u64 || (meta.mode & S_IFMT == S_IFLNK && data.contains(&0)) {
            return Err(EINVAL);
        }
        Ok(())
    }

    pub(super) fn set_metadata(&mut self, meta: Metadata) -> Result<(), i32> {
        for time in [meta.atime, meta.ctime, meta.mtime] {
            time.validate()?;
        }
        self.set_time(0x8, 0x8c, meta.atime);
        self.set_time(0xc, 0x84, meta.ctime);
        self.set_time(0x10, 0x88, meta.mtime);
        let raw = &mut self.0;
        put16(raw, 0, meta.mode);
        put16(raw, 0x2, meta.uid as u16);
        put32(raw, 0x4, meta.size as u32);
        put16(raw, 0x18, meta.gid as u16);
        put16(raw, 0x1a, meta.links);
        put32(raw, 0x6c, (meta.size >> 32) as u32);
        put16(raw, 0x78, (meta.uid >> 16) as u16);
        put16(raw, 0x7a, (meta.gid >> 16) as u16);
        Ok(())
    }

    fn has_extra(&self, offset: usize) -> bool {
        EXTRA_ISIZE + usize::from(get16(&self.0, EXTRA_ISIZE)) >= offset + 4
    }

    fn time(&self, offset: usize, extra_offset: usize) -> Result<Time, i32> {
        let base = i64::from(get32(&self.0, offset) as i32);
        let extra = if self.has_extra(extra_offset) {
            get32(&self.0, extra_offset)
        } else {
            0
        };
        let nsec = extra >> EPOCH_BITS;
        if nsec >= 1_000_000_000 {
            return Err(EIO);
        }
        let epoch = i64::from(extra & EPOCH_MASK);
        Ok(Time {
            sec: base + (epoch << 32),
            nsec,
        })
    }

    fn set_time(&mut self, offset: usize, extra_offset: usize, time: Time) {
        let base = time.sec as i32;
        // ext4 stores a signed base with a nonnegative epoch adjustment.
        let epoch = ((time.sec - i64::from(base)) >> 32) as u32;
        let extra = (time.nsec << EPOCH_BITS) | epoch;
        if extra != 0 && !self.has_extra(extra_offset) {
            // Admitted inodes have zero padding beyond i_extra_isize.
            let needed = (extra_offset + 4 - EXTRA_ISIZE) as u16;
            put16(&mut self.0, EXTRA_ISIZE, needed);
        }
        put32(&mut self.0, offset, base as u32);
        if self.has_extra(extra_offset) {
            put32(&mut self.0, extra_offset, extra);
        }
    }

    pub(super) fn set_fast_symlink(&mut self, data: &[u8]) {
        let flags = get32(&self.0, 0x20) & !EXTENTS;
        put32(&mut self.0, 0x20, flags);
        put32(&mut self.0, 0x1c, 0);
        let payload = &mut self.0[I_BLOCK..I_BLOCK + PAYLOAD_SIZE];
        payload.fill(0);
        payload[..data.len()].copy_from_slice(data);
    }

    pub(super) fn set_extent_payload(&mut self, map: &Map) {
        // Content replacement emits a complete linear directory. A
        // metadata-only update never enters this path and keeps the index.
        let flags = (get32(&self.0, 0x20) | EXTENTS) & !INDEX;
        put32(&mut self.0, 0x20, flags);
        put32(&mut self.0, 0x1c, map.sectors());
        map.encode_root(&mut self.0[I_BLOCK..I_BLOCK + PAYLOAD_SIZE]);
    }
}
