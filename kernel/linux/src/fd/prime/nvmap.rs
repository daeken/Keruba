//! NvMap creates a dma-buf description before choosing a heap. Avoid a
//! temporary shmem mapping in that interval. ALLOC attaches the same
//! coherent page lease that the normal PRIME mapping path understands.
use super::{
    Allocation, Buffer, Fds, FileLimit, Files, Lease, Node, Prime, Rc, Result, Target, Vfs,
};
use crate::nvgpu::nvmap::{self, CacheMode, Parameters};

pub(super) struct Handle {
    pub(super) ofd: usize,
    node: Node,
    params: Parameters,
}

impl Prime {
    pub fn nvmap_pending(&self, node: Node) -> bool {
        self.nvmap
            .iter()
            .any(|h| h.node == node && h.params.heap == 0)
    }
}

impl Files {
    pub fn new_nvmap(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        fs: &mut Vfs<'_>,
        size: u64,
    ) -> Result<i32> {
        Allocation::linear_kms(size)?;
        self.prime.nvmap.try_reserve(1).map_err(|_| 12)?;
        let node = Prime::dma_inode(fs, size)?;
        let fd = match self.install(fds, limit, Target::File(node), 2, true) {
            Ok(fd) => fd,
            Err(error) => {
                fs.release(node)?;
                return Err(error);
            }
        };
        let ofd = Self::index(fds, fd).expect("live NvMap fd");
        self.prime.nvmap.push(Handle {
            ofd,
            node,
            params: Parameters {
                heap: 0,
                align: 0,
                coherency: CacheMode::Uncached,
                size,
                contiguous: false,
            },
        });
        Ok(fd)
    }

    fn nvmap_handle(&self, fds: &Fds, fd: i32) -> Result<usize> {
        let ofd = Self::index(fds, fd)?;
        self.prime.nvmap.iter().position(|h| h.ofd == ofd).ok_or(19)
    }

    pub fn nvmap_parameters(&self, fds: &Fds, fd: i32) -> Result<Parameters> {
        Ok(self.prime.nvmap[self.nvmap_handle(fds, fd)?].params)
    }

    pub fn nvmap_allocate(
        &mut self,
        fds: &Fds,
        request: nvmap::Allocation,
        allocate: impl FnOnce(u64) -> Result<Rc<usize>>,
    ) -> Result<()> {
        let index = self
            .nvmap_handle(fds, request.handle as i32)
            .map_err(|_| 22)?;
        let h = &self.prime.nvmap[index];
        if h.params.heap != 0 {
            return Err(17);
        }
        // GPU and CPU share cacheable system pages on this path. The
        // allocator never promises a physical run or special alias type.
        if request.align != 4096
            || request.cache_mode() != CacheMode::Cacheable
            || request.flags & (nvmap::PHYS_CONTIG | nvmap::READ_ONLY) != 0
        {
            return Err(95);
        }
        let layout = Allocation::linear_kms(h.params.size)?;
        self.prime.reserve()?;
        let pages = allocate(layout.size)?;
        let h = &mut self.prime.nvmap[index];
        h.params.heap = nvmap::HEAP_IOVMM;
        h.params.align = u64::from(request.align);
        h.params.coherency = request.cache_mode();
        self.prime.leases.push(Lease {
            ofd: Some(h.ofd),
            node: h.node,
            buffer: Buffer { layout, pages },
        });
        Ok(())
    }

    /// A registration has its own dma-buf inode. Sharing the source
    /// inode would redirect ordinary mmap of that file into this subrange.
    pub fn nvmap_from_va(
        &mut self,
        fds: &mut Fds,
        limit: FileLimit,
        fs: &mut Vfs<'_>,
        rounded: u64,
        flags: u32,
        pin: impl FnOnce(&Vfs<'_>) -> Result<Rc<usize>>,
    ) -> Result<i32> {
        let fd = self.new_nvmap(fds, limit, fs, rounded)?;
        let req = nvmap::Allocation {
            handle: fd as u32,
            heap_mask: nvmap::HEAP_IOVMM,
            flags,
            align: 4096,
        };
        if let Err(error) = self.nvmap_allocate(fds, req, |_| pin(fs)) {
            self.close(fds, fd, fs, |_| unreachable!())?;
            return Err(error);
        }
        Ok(fd)
    }

    pub fn duplicate_nvmap(&mut self, fds: &mut Fds, limit: FileLimit, fd: i32) -> Result<i32> {
        self.nvmap_handle(fds, fd)?;
        self.dup_min(fds, limit, fd, 0, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fd::FD_CLOEXEC;

    #[test]
    fn registration_rolls_back_on_pin_failure_and_shares_the_supplied_pages() {
        let mut ram = [0; 16384];
        let mut fs = Vfs::new(&mut ram);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let limit = FileLimit::INITIAL;
        for _ in 0..8 {
            assert_eq!(
                files.nvmap_from_va(&mut fds, limit, &mut fs, 8192, 3, |_| Err(14)),
                Err(14)
            );
            assert!(files.prime.nvmap.is_empty());
        }
        assert_eq!(
            files.nvmap_from_va(&mut fds, limit, &mut fs, 8192, 0, |_| unreachable!()),
            Err(95)
        );
        let pages = Rc::new(42);
        let fd = files
            .nvmap_from_va(&mut fds, limit, &mut fs, 8192, 3, |_| Ok(pages.clone()))
            .unwrap();
        assert_eq!(files.getfd(&fds, fd), Ok(FD_CLOEXEC));
        assert_eq!(
            files.nvmap_parameters(&fds, fd).unwrap(),
            Parameters {
                heap: nvmap::HEAP_IOVMM,
                align: 4096,
                coherency: CacheMode::Cacheable,
                size: 8192,
                contiguous: false,
            }
        );
        let pin = files.dma_buf(&fds, fd).unwrap().unwrap().1.pages.clone();
        assert!(Rc::ptr_eq(&pin, &pages));
        files
            .close(&mut fds, fd, &mut fs, |_| unreachable!())
            .unwrap();
        assert_eq!(Rc::strong_count(&pages), 2);
        assert!(files.prime.nvmap.is_empty());
        files.assert_drained();
        fs.assert_drained();
    }

    #[test]
    fn allocation_is_shared_after_retry_and_lives_to_the_final_close() {
        let mut ram = [0; 16384];
        let mut fs = Vfs::new(&mut ram);
        let mut files = Files::new();
        let mut fds = Fds::new();
        let limit = FileLimit::INITIAL;
        let fd = files.new_nvmap(&mut fds, limit, &mut fs, 8192).unwrap();
        let Target::File(node) = files.target(&fds, fd).unwrap() else {
            panic!()
        };
        let other = files.duplicate_nvmap(&mut fds, limit, fd).unwrap();
        assert_eq!(files.getfd(&fds, other), Ok(FD_CLOEXEC));
        assert!(files.prime.nvmap_pending(node));
        assert!(files.dma_buf(&fds, other).unwrap().is_none());
        let req = nvmap::Allocation {
            handle: fd as u32,
            heap_mask: nvmap::HEAP_IOVMM,
            flags: 3,
            align: 4096,
        };
        assert_eq!(files.nvmap_allocate(&fds, req, |_| Err(12)), Err(12));
        assert!(files.prime.nvmap_pending(node));
        let pages = Rc::new(13);
        files
            .nvmap_allocate(&fds, req, |len| {
                assert_eq!(len, 8192);
                Ok(pages.clone())
            })
            .unwrap();
        assert_eq!(files.nvmap_allocate(&fds, req, |_| unreachable!()), Err(17));
        assert!(!files.prime.nvmap_pending(node));
        files
            .close(&mut fds, fd, &mut fs, |_| unreachable!())
            .unwrap();
        assert_eq!(
            files.nvmap_parameters(&fds, other).unwrap().heap,
            nvmap::HEAP_IOVMM
        );
        assert!(Rc::ptr_eq(
            &files.dma_buf(&fds, other).unwrap().unwrap().1.pages,
            &pages
        ));
        files
            .close(&mut fds, other, &mut fs, |_| unreachable!())
            .unwrap();
        assert_eq!(Rc::strong_count(&pages), 1);
        assert!(files.prime.take_reap());
        assert!(files.prime.nvmap.is_empty());
        files.assert_drained();
        fs.assert_drained();
    }
}
