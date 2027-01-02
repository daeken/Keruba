//! PRIME shares one coherent allocation between render handles, KMS and dma-buf
//! descriptors. An anonymous inode carries the size and identity for fstat.
//! The pages themselves always belong to the GPU allocator, never the inode.
extern crate alloc;

use self::alloc::{rc::Rc, vec::Vec};
use super::{Fds, FileLimit, Files, Node, O_CLOEXEC, Result, Target, Vfs};
use crate::{nouveau::gem::Allocation, vfs::memfd};

mod nvmap;

pub const HANDLE_TO_FD: u32 = 0xc00c_642d;
pub const FD_TO_HANDLE: u32 = 0xc00c_642e;
pub const SYNC: u32 = 0x4008_6200;
pub const EXPORT_SYNC_FILE: u32 = 0xc008_6202;
pub const IMPORT_SYNC_FILE: u32 = 0x4008_6203;

#[derive(Clone)]
pub struct Buffer {
    pub layout: Allocation,
    pub pages: Rc<usize>,
}

impl Buffer {
    pub fn linear(&self) -> bool {
        self.layout.kind == 0 && self.layout.tile_mode == 0
    }
}

struct Lease {
    // Each independent open owns one VFS reference. Dup, SCM_RIGHTS and
    // fork retain that description. None is the single pin shared by all
    // KMS handles and framebuffer IDs for this inode.
    ofd: Option<usize>,
    node: Node,
    buffer: Buffer,
}

pub struct Prime {
    leases: Vec<Lease>,
    nvmap: Vec<nvmap::Handle>,
    reap: bool,
}

impl Prime {
    pub(super) const fn new() -> Self {
        Self {
            leases: Vec::new(),
            nvmap: Vec::new(),
            reap: false,
        }
    }

    pub fn take_reap(&mut self) -> bool {
        core::mem::take(&mut self.reap)
    }

    pub fn reserve(&mut self) -> Result<()> {
        self.leases.try_reserve(1).map_err(|_| 12)
    }

    pub fn get(&self, node: Node) -> Option<&Buffer> {
        self.leases
            .iter()
            .find(|l| l.node == node)
            .map(|l| &l.buffer)
    }

    #[cfg(feature = "xavier-kms")]
    pub fn pin_card(&mut self, node: Node, buffer: Buffer) {
        if !self
            .leases
            .iter()
            .any(|l| l.ofd.is_none() && l.node == node)
        {
            self.leases.push(Lease {
                ofd: None,
                node,
                buffer,
            });
        }
    }

    #[cfg(feature = "xavier-kms")]
    pub fn collect_card(&mut self, card: &crate::drm::Device) {
        let before = self.leases.len();
        self.leases
            .retain(|l| l.ofd.is_some() || card.owns_node(l.node));
        self.reap |= self.leases.len() != before;
    }

    pub(super) fn release(&mut self, index: usize) {
        if let Some(i) = self.nvmap.iter().position(|h| h.ofd == index) {
            self.nvmap.swap_remove(i);
        }
        if let Some(i) = self.leases.iter().position(|l| l.ofd == Some(index)) {
            self.leases.swap_remove(i);
            self.reap = true;
        }
    }

    fn acquire_inode(&self, fs: &mut Vfs<'_>, buffer: &Buffer) -> Result<Node> {
        if let Some(lease) = self
            .leases
            .iter()
            .find(|l| Rc::ptr_eq(&l.buffer.pages, &buffer.pages))
        {
            fs.retain(lease.node)?;
            return Ok(lease.node);
        }
        Self::dma_inode(fs, buffer.layout.size)
    }

    fn dma_inode(fs: &mut Vfs<'_>, bytes: u64) -> Result<Node> {
        let node = fs
            .memfd(b"dmabuf", memfd::ALLOW_SEALING | memfd::NOEXEC_SEAL)?
            .node();
        let seals = memfd::SEAL_SHRINK | memfd::SEAL_GROW | memfd::SEAL_SEAL | memfd::SEAL_WRITE;
        if let Err(error) = fs
            .truncate(node, bytes)
            .and_then(|()| fs.add_memfd_seals(node, seals, false))
        {
            fs.release(node)?;
            return Err(error);
        }
        Ok(node)
    }
}

impl Files {
    pub fn dma_buf(&self, fds: &Fds, fd: i32) -> Result<Option<(Node, &Buffer)>> {
        let ofd = Self::index(fds, fd)?;
        Ok(self
            .prime
            .leases
            .iter()
            .find(|l| l.ofd == Some(ofd))
            .map(|l| (l.node, &l.buffer)))
    }

    pub fn export_dma_buf(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        fs: &mut Vfs<'_>,
        flags: u32,
        buffer: Buffer,
    ) -> Result<i32> {
        if flags & !(O_CLOEXEC | 2) != 0 || buffer.layout.no_share {
            return Err(22);
        }
        self.prime.reserve()?;
        let node = self.prime.acquire_inode(fs, &buffer)?;
        match self.install(
            fds,
            limit,
            Target::File(node),
            flags & 2,
            flags & O_CLOEXEC != 0,
        ) {
            Ok(fd) => {
                let ofd = Self::index(fds, fd).expect("new dma-buf");
                self.prime.leases.push(Lease {
                    ofd: Some(ofd),
                    node,
                    buffer,
                });
                Ok(fd)
            }
            Err(error) => {
                fs.release(node)?;
                Err(error)
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::fd::FD_CLOEXEC;

    const LIMIT: FileLimit = FileLimit::INITIAL;

    fn sample() -> Buffer {
        Buffer {
            layout: Allocation::linear_kms(8192).unwrap(),
            pages: Rc::new(3),
        }
    }

    #[test]
    fn duplicates_and_repeated_exports_hold_independent_dma_buf_pins() {
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let b = sample();
        let a = files
            .export_dma_buf(&mut fds, LIMIT, &mut fs, O_CLOEXEC | 2, b.clone())
            .unwrap();
        let d = files.dup(&mut fds, LIMIT, a).unwrap();
        let c = files
            .export_dma_buf(&mut fds, LIMIT, &mut fs, 0, b.clone())
            .unwrap();
        assert_eq!(Rc::strong_count(&b.pages), 3);
        assert_eq!(files.getfl(&fds, a), Ok(2));
        assert_eq!(files.getfd(&fds, a), Ok(FD_CLOEXEC));
        assert_eq!(files.getfd(&fds, d), Ok(0));
        assert_eq!(files.getfl(&fds, c), Ok(0));
        let inode = files.dma_buf(&fds, a).unwrap().unwrap().0;
        assert_eq!(fs.stat(inode).unwrap().size, 8192);
        assert!(fs.truncate(inode, 4096).is_err());
        assert_eq!(files.dma_buf(&fds, c).unwrap().unwrap().0, inode);
        files
            .close(&mut fds, a, &mut fs, |_| unreachable!())
            .unwrap();
        assert!(!files.prime.take_reap());
        assert!(Rc::ptr_eq(
            &files.dma_buf(&fds, d).unwrap().unwrap().1.pages,
            &b.pages
        ));
        files
            .close(&mut fds, d, &mut fs, |_| unreachable!())
            .unwrap();
        assert!(files.prime.take_reap());
        assert_eq!(Rc::strong_count(&b.pages), 2);
        files
            .close(&mut fds, c, &mut fs, |_| unreachable!())
            .unwrap();
        assert_eq!(Rc::strong_count(&b.pages), 1);
        assert!(files.prime.get(inode).is_none());
        assert!(fs.stat(inode).is_err());
        let other = files.completed_sync_file(&mut fds, LIMIT).unwrap();
        assert!(files.dma_buf(&fds, other).unwrap().is_none());
        files
            .close(&mut fds, other, &mut fs, |_| unreachable!())
            .unwrap();
    }

    #[test]
    fn failed_export_never_publishes_a_lease() {
        let mut arena = [0; 12288];
        let mut fs = Vfs::new(&mut arena);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let b = sample();
        let mut full = LIMIT;
        full.set(0, 0).unwrap();
        for (limit, flags, errno) in [(LIMIT, 1, 22), (LIMIT, 4, 22), (full, 2, 24)] {
            assert_eq!(
                files.export_dma_buf(&mut fds, limit, &mut fs, flags, b.clone()),
                Err(errno)
            );
            assert!(files.prime.leases.is_empty());
            assert_eq!(Rc::strong_count(&b.pages), 1);
        }
    }
}
