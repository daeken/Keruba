//! Unnamed RAM files and inode-wide, monotonic file seals.
use super::{
    DirectoryEntry, EINVAL, ENOSPC, EOVERFLOW, EPERM, Inode, NAME_MAX, Name, Node, ROOT, Result,
    S_IFREG, Stat, Vfs,
};
use core::num::NonZeroU8;

pub const CLOEXEC: u32 = 1;
pub const ALLOW_SEALING: u32 = 2;
const HUGETLB: u32 = 4;
pub const NOEXEC_SEAL: u32 = 8;
const EXEC: u32 = 16;
const PREFIX: &[u8] = b"memfd:";
pub const MAX_NAME: usize = NAME_MAX - PREFIX.len();

pub const ADD_SEALS: i32 = 1033;
pub const GET_SEALS: i32 = 1034;
pub const SEAL_SEAL: u32 = 1;
pub const SEAL_SHRINK: u32 = 2;
pub const SEAL_GROW: u32 = 4;
pub const SEAL_WRITE: u32 = 8;
pub const SEAL_FUTURE_WRITE: u32 = 16;
pub const SEAL_EXEC: u32 = 32;
const SIZE_AND_DATA: u32 = SEAL_SHRINK | SEAL_GROW | SEAL_WRITE | SEAL_FUTURE_WRITE;
const ALL: u32 = SEAL_SEAL | SIZE_AND_DATA | SEAL_EXEC;

#[derive(Clone, Copy)]
pub(super) struct Seals(NonZeroU8);

impl Seals {
    fn new(mask: u32) -> Self {
        debug_assert!(mask & !ALL == 0);
        Self(NonZeroU8::new(0x80 | mask as u8).expect("memfd marker"))
    }

    fn mask(self) -> u32 {
        u32::from(self.0.get()) & ALL
    }

    pub(super) fn write_sealed(self) -> bool {
        self.mask() & (SEAL_WRITE | SEAL_FUTURE_WRITE) != 0
    }

    pub(super) fn allows_write(self, end: u64, size: u64) -> bool {
        !self.write_sealed() && (end <= size || self.mask() & SEAL_GROW == 0)
    }

    pub(super) fn allows_resize(self, len: u64, size: u64) -> bool {
        (len >= size || self.mask() & SEAL_SHRINK == 0)
            && (len <= size || self.mask() & SEAL_GROW == 0)
    }

    pub(super) fn allows_mode(self, mode: u32, old: u32) -> bool {
        self.mask() & SEAL_EXEC == 0 || (mode ^ old) & 0o111 == 0
    }
}

impl Vfs<'_> {
    pub fn memfd(&mut self, name: &[u8], flags: u32) -> Result<DirectoryEntry> {
        if flags & (EXEC | NOEXEC_SEAL) == (EXEC | NOEXEC_SEAL)
            || name.len() > MAX_NAME
            || name.contains(&0)
        {
            return Err(EINVAL);
        }
        // This profile admits ordinary RAM pages and non-executable memfds.
        if flags & (HUGETLB | EXEC) != 0 {
            return Err(95);
        }
        if flags & !(CLOEXEC | ALLOW_SEALING | NOEXEC_SEAL) != 0 {
            return Err(EINVAL);
        }
        let mask = if flags & NOEXEC_SEAL != 0 {
            SEAL_EXEC
        } else if flags & ALLOW_SEALING != 0 {
            0
        } else {
            SEAL_SEAL
        };
        let mut bytes = [0; NAME_MAX];
        let end = PREFIX.len() + name.len();
        bytes[..PREFIX.len()].copy_from_slice(PREFIX);
        bytes[PREFIX.len()..end].copy_from_slice(name);
        let name = Name::new(&bytes[..end])?;
        let (index, node) = self.vacant_inode()?;
        let serial = self.last_entry.checked_add(1).ok_or(EOVERFLOW)?;
        let generation = node.generation.get();
        self.publish_inode(
            index,
            Inode {
                generation,
                refs: 1,
                metadata: Stat {
                    ino: Self::ram_inode_number(node),
                    mode: S_IFREG | 0o666,
                    atime: self.now,
                    ctime: self.now,
                    mtime: self.now,
                    ..Stat::default()
                },
                memfd_seals: Some(Seals::new(mask)),
                ..Inode::EMPTY
            },
        );
        self.last_entry = serial;
        Ok(DirectoryEntry {
            serial,
            parent: ROOT,
            node,
            name,
        })
    }

    pub fn memfd_seals(&self, node: Node) -> Result<u32> {
        self.inode(node)?.memfd_seals.map(Seals::mask).ok_or(EINVAL)
    }

    /// The memory service supplies the live MAP_SHARED write rights for
    /// this inode. F_SEAL_FUTURE_WRITE preserves existing rights, whereas
    /// F_SEAL_WRITE requires the last such mapping to have gone away.
    pub fn add_memfd_seals(
        &mut self,
        node: Node,
        mut seals: u32,
        mapped_writer: bool,
    ) -> Result<()> {
        if seals & !ALL != 0 {
            return Err(EINVAL);
        }
        let index = self.inode_index(node)?;
        let inode = &mut self.inodes[index];
        let old = inode.memfd_seals.ok_or(EINVAL)?.mask();
        if old & SEAL_SEAL != 0 {
            return Err(EPERM);
        }
        if seals & SEAL_EXEC != 0 && inode.metadata.mode & 0o111 != 0 {
            seals |= SIZE_AND_DATA;
        }
        if mapped_writer && seals & !old & SEAL_WRITE != 0 {
            return Err(super::EBUSY);
        }
        inode.memfd_seals = Some(Seals::new(old | seals));
        Ok(())
    }

    pub(super) fn check_memfd_write(&self, index: usize, offset: u64, len: usize) -> Result<()> {
        if let Some(seals) = self.inodes[index].memfd_seals {
            let end = offset.checked_add(len as u64).ok_or(ENOSPC)?;
            if !seals.allows_write(end, self.inodes[index].metadata.size) {
                return Err(EPERM);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::OpenOptions;

    #[test]
    fn credentials_memfd_is_anonymous_ram_with_shared_inode_seals() {
        let mut ram = [0; 32];
        let mut fs = Vfs::new(&mut ram);
        let entry = fs
            .memfd(b"credentials", CLOEXEC | ALLOW_SEALING | NOEXEC_SEAL)
            .unwrap();
        let node = entry.node();
        assert_eq!(fs.stat(node).unwrap().nlink, 0);
        assert!(fs.noexec(node));
        assert_eq!(fs.memfd_seals(node), Ok(SEAL_EXEC));
        assert_eq!(fs.chmod(node, 0o700), Err(EPERM));
        assert_eq!(fs.lookup(ROOT, b"memfd:credentials", false), Err(2));
        let mut label = [0; 64];
        let n = fs.path_of_entry(&entry, &mut label).unwrap();
        assert_eq!(&label[..n], b"/memfd:credentials (deleted)");
        assert_eq!(fs.write(node, 0, b"data", false), Ok((4, 4)));

        let second = fs
            .reopen(
                &entry,
                OpenOptions {
                    read: true,
                    ..OpenOptions::default()
                },
            )
            .unwrap();
        fs.add_memfd_seals(second, SEAL_SHRINK | SEAL_GROW, false)
            .unwrap();
        assert_eq!(fs.truncate(node, 3), Err(EPERM));
        assert_eq!(fs.truncate(node, 5), Err(EPERM));
        assert_eq!(fs.write(node, 4, b"x", false), Err(EPERM));
        assert_eq!(fs.write(node, 3, b"x", false), Ok((1, 4)));
        fs.add_memfd_seals(node, SEAL_WRITE | SEAL_SEAL, false)
            .unwrap();
        assert_eq!(fs.write(second, 0, b"x", false), Err(EPERM));
        assert_eq!(
            fs.add_memfd_seals(second, SEAL_FUTURE_WRITE, false),
            Err(EPERM)
        );
        assert_eq!(fs.regular(second), Ok(&b"datx"[..]));
        fs.release(node).unwrap();
        assert_eq!(fs.regular(second), Ok(&b"datx"[..]));
        fs.release(second).unwrap();
        assert_eq!(fs.stat(second), Err(2));
    }

    #[test]
    fn seals_and_creation_flags_reject_unsupported_requests() {
        let mut fs = Vfs::new(&mut []);
        assert_eq!(fs.memfd(b"exec", EXEC), Err(95));
        assert_eq!(fs.memfd(b"huge", HUGETLB), Err(95));
        assert_eq!(fs.memfd(b"unknown", 0x20), Err(EINVAL));
        assert_eq!(fs.memfd(&[b'a'; MAX_NAME + 1], 0), Err(EINVAL));
        let locked = fs.memfd(b"", 0).unwrap().node();
        assert_eq!(fs.memfd_seals(locked), Ok(SEAL_SEAL));
        assert_eq!(fs.add_memfd_seals(locked, SEAL_WRITE, false), Err(EPERM));
        let noexec = fs.memfd(b"", NOEXEC_SEAL).unwrap().node();
        assert_eq!(fs.memfd_seals(noexec), Ok(SEAL_EXEC));
        assert_eq!(fs.add_memfd_seals(noexec, 64, false), Err(EINVAL));
        assert_eq!(fs.add_memfd_seals(noexec, SEAL_FUTURE_WRITE, false), Ok(()));
        assert_eq!(fs.write(noexec, 0, b"x", false), Err(EPERM));
    }
}
