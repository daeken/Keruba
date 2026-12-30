use super::{
    BLOCK_SIZE, EFBIG, EINVAL, EIO, EOPNOTSUPP, INODE_SIZE, Metadata, S_IFDIR, S_IFLNK, S_IFMT,
    S_IFREG,
    extents::{MAX_FILE_SIZE, Map},
    get16, get32, put16, put32,
};

pub(super) const PAYLOAD_SIZE: usize = 60;
const I_BLOCK: usize = 0x28;
const EXTENTS: u32 = 0x0008_0000;
const ADVISORY_FLAGS: u32 = 0x0000_0008 | 0x0000_0040 | 0x0000_0080 | 0x0001_0000 | 0x0002_0000;

pub(super) struct Inode([u8; INODE_SIZE]);

impl Inode {
    pub(super) fn from_bytes(bytes: &[u8]) -> Self {
        let mut raw = [0; INODE_SIZE];
        raw.copy_from_slice(bytes);
        Self(raw)
    }

    pub(super) fn new(meta: Metadata, extra_isize: u16, generation: u32) -> Self {
        let mut inode = Self([0; INODE_SIZE]);
        put16(&mut inode.0, 0x80, extra_isize.max(32));
        put32(&mut inode.0, 0x64, generation);
        inode.set_time(0x90, 0x94, meta.ctime);
        inode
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

    pub(super) fn metadata(&self) -> Result<Metadata, i32> {
        let raw = &self.0;
        let flags = get32(raw, 0x20);
        let extra = get16(raw, 0x80) as usize;
        if flags & !(EXTENTS | ADVISORY_FLAGS) != 0
            || get32(raw, 0x68) != 0
            || get32(raw, 0x74) != 0
            || extra > INODE_SIZE - 0x80
            || !extra.is_multiple_of(4)
        {
            return Err(EOPNOTSUPP);
        }
        let inode_tail = if extra == 0 { 0x84 } else { 0x80 + extra };
        if raw[inode_tail..].iter().any(|&byte| byte != 0) {
            return Err(EOPNOTSUPP);
        }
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

    fn check_shape(meta: Metadata) -> Result<(), i32> {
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

    pub(super) fn set_metadata(&mut self, meta: Metadata) {
        if (meta.atime | meta.ctime | meta.mtime) > i32::MAX as u32 && !self.has_extra(0x8c) {
            put16(&mut self.0, 0x80, 32);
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
    }

    fn has_extra(&self, offset: usize) -> bool {
        0x80 + usize::from(get16(&self.0, 0x80)) >= offset + 4
    }

    fn time(&self, offset: usize, extra_offset: usize) -> Result<u32, i32> {
        let raw = get32(&self.0, offset) as i32;
        let epoch = if self.has_extra(extra_offset) {
            get32(&self.0, extra_offset) & 3
        } else {
            0
        };
        let full = i64::from(raw) + (i64::from(epoch) << 32);
        u32::try_from(full).map_err(|_| EOPNOTSUPP)
    }

    fn set_time(&mut self, offset: usize, extra_offset: usize, time: u32) {
        if self.time(offset, extra_offset) != Ok(time) {
            put32(&mut self.0, offset, time);
            if self.has_extra(extra_offset) {
                put32(&mut self.0, extra_offset, time >> 31);
            }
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
        let flags = get32(&self.0, 0x20) | EXTENTS;
        put32(&mut self.0, 0x20, flags);
        put32(&mut self.0, 0x1c, map.sectors());
        map.encode_root(&mut self.0[I_BLOCK..I_BLOCK + PAYLOAD_SIZE]);
    }
}
