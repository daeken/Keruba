//! Per-open Nouveau GEM handles for the Xavier VM_INIT render path.
//!
//! The dispatcher serializes an open file description, pre-copies the input,
//! and supplies the output copy callback. Keep one MmapOffsets for the entire
//! render device. The allocator owns memory limits, page retention, DMA and
//! format/kind support. VM bindings, jobs and CPU mappings must acquire their
//! own reference to the backing object before releasing the table lock.
//!
//! [Nouveau UAPI](https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/include/uapi/drm/nouveau_drm.h#L128-L157)
//! [GEM operations](https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nouveau_gem.c#L299-L374)
//! [Mesa requests](https://gitlab.freedesktop.org/mesa/mesa/-/blob/mesa-25.0.7/src/nouveau/winsys/nouveau_bo.c#L86-138)

extern crate alloc;

use self::alloc::{rc::Rc, vec::Vec};
use core::sync::atomic::{AtomicU64, Ordering};

const ENOENT: i32 = 2;
const ENOMEM: i32 = 12;
const EBUSY: i32 = 16;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;
const ENOSPC: i32 = 28;
const EOVERFLOW: i32 = 75;
const PAGE: u64 = 4096;

pub const MAX: usize = 48;
pub const NEW: u32 = 0xc030_6480;
pub const INFO: u32 = 0xc028_6484;
pub const CPU_PREP: u32 = 0x4008_6482;
pub const CPU_FINI: u32 = 0x4004_6483;
pub const CLOSE: u32 = 0x4008_6409;

pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    match request {
        NEW => Ok((48, 48)),
        INFO => Ok((40, 40)),
        CPU_PREP | CLOSE => Ok((8, 0)),
        CPU_FINI => Ok((4, 0)),
        _ => Err(ENOTTY),
    }
}

const CPU: u32 = 1;
const VRAM: u32 = 2;
const GART: u32 = 4;
const MAPPABLE: u32 = 8;
const COHERENT: u32 = 16;
const NO_SHARE: u32 = 32;
const TILE_NONCONTIG: u32 = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Placement {
    Gart,
    /// CPU-only system placement. GPU bindings require Gart.
    System,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Allocation {
    pub size: u64,
    pub alignment: u32,
    pub placement: Placement,
    pub mappable: bool,
    pub coherent: bool,
    pub no_share: bool,
    /// Nouveau VRAM placement hint echoed in INFO. GART may use scattered physical pages.
    pub allow_noncontiguous: bool,
    pub tile_mode: u32,
    pub kind: u8,
}

impl Allocation {
    /// Layout of an existing CPU-visible linear KMS buffer mapped with 4 KiB
    /// GART pages. The caller supplies the actual, already rounded byte size.
    pub fn linear_kms(size: u64) -> Result<Self, i32> {
        let request = Self {
            size,
            alignment: PAGE as u32,
            placement: Placement::Gart,
            mappable: true,
            coherent: true,
            no_share: false,
            allow_noncontiguous: true,
            tile_mode: 0,
            kind: 0,
        };
        request.validate_layout()?;
        Ok(request)
    }

    fn validate_layout(self) -> Result<(), i32> {
        if self.size == 0
            || !self.size.is_multiple_of(PAGE)
            || self.alignment < PAGE as u32
            || !self.alignment.is_power_of_two()
            || self.alignment > i32::MAX as u32
        {
            return Err(EINVAL);
        }
        Ok(())
    }

    fn decode(data: &[u8]) -> Result<Self, i32> {
        let domain = word(data, 4);
        if domain & !(CPU | VRAM | GART | MAPPABLE | COHERENT | NO_SHARE) != 0 {
            return Err(EINVAL);
        }
        let placement = if domain & GART != 0 {
            Placement::Gart
        } else if domain & VRAM != 0 {
            // A VRAM-only request has no matching heap on this shared-memory SoC.
            return Err(ENOMEM);
        } else {
            Placement::System
        };
        let size = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let size = size.checked_next_multiple_of(PAGE).ok_or(EOVERFLOW)?;
        let alignment = word(data, 44).max(PAGE as u32);
        let flags = word(data, 36);
        // Volta consumes PTE kind [15:8] and NONCONTIG. The remaining
        // bits describe earlier chip families and are ignored by Nouveau.
        let request = Self {
            size,
            alignment,
            placement,
            mappable: domain & MAPPABLE != 0,
            coherent: domain & COHERENT != 0,
            no_share: domain & NO_SHARE != 0,
            allow_noncontiguous: flags & TILE_NONCONTIG != 0,
            tile_mode: word(data, 32),
            kind: (flags >> 8) as u8,
        };
        request.validate_layout()?;
        Ok(request)
    }
}

pub struct Backing<T> {
    /// One owned reference, independent of the userspace handle number.
    pub object: T,
    /// Normal GART pages may be CPU-accessible without the placement hint.
    pub cpu_visible: bool,
}

pub trait Backend {
    type Object;
    /// Validate the GR PTE kind/tile mode and realize the requested size,
    /// alignment, coherency and sharing constraints before returning success.
    fn allocate(&mut self, request: Allocation) -> Result<Backing<Self::Object>, i32>;
    fn release(&mut self, object: Self::Object);
    /// Wait for prior writers for a read, or all prior access for a write.
    /// Synchronize the CPU view. Return false on timeout, including NOWAIT.
    fn cpu_prepare(
        &mut self,
        object: &Self::Object,
        write: bool,
        timeout_ns: u64,
    ) -> Result<bool, i32>;
    /// Synchronize CPU writes for the device, also when no PREP preceded FINI.
    fn cpu_finish(&mut self, object: &Self::Object) -> Result<(), i32>;
}

/// Non-recycled byte ranges, shared by every open so a stale/foreign cookie
/// cannot resolve to another allocation. They are independent of PA and GPU VA.
pub struct MmapOffsets(AtomicU64);

impl MmapOffsets {
    pub const fn new() -> Self {
        Self(AtomicU64::new(1u64 << 32))
    }
    fn reserve(&self, size: u64) -> Result<u64, i32> {
        self.0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |base| {
                base.checked_add(size).filter(|&end| end <= (1u64 << 63))
            })
            .map_err(|_| ENOSPC)
    }
}

impl Default for MmapOffsets {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Buffer<T> {
    pub backing: Backing<T>,
    pub allocation: Allocation,
    pub map_handle: u64,
}

impl<T> Buffer<T> {
    fn encode(&self, handle: u32, data: &mut [u8]) {
        let domain = match self.allocation.placement {
            Placement::Gart => GART,
            Placement::System => CPU,
        };
        let tile_flags = (u32::from(self.allocation.kind) << 8)
            | if self.allocation.allow_noncontiguous {
                TILE_NONCONTIG
            } else {
                0
            };
        data[..4].copy_from_slice(&handle.to_le_bytes());
        data[4..8].copy_from_slice(&domain.to_le_bytes());
        data[8..16].copy_from_slice(&self.allocation.size.to_le_bytes());
        data[16..24].fill(0); // Only legacy GEM implicitly gives the BO a GPU VA.
        data[24..32].copy_from_slice(&self.map_handle.to_le_bytes());
        data[32..36].copy_from_slice(&self.allocation.tile_mode.to_le_bytes());
        data[36..40].copy_from_slice(&tile_flags.to_le_bytes());
    }
}

pub struct Mapping<'a, T> {
    pub buffer: &'a Buffer<T>,
    pub byte_offset: u64,
}

pub struct Table<T> {
    slots: Vec<Option<Buffer<T>>>,
    free: usize,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        Self::new()
    }
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

impl<T> Table<T> {
    pub const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: 0,
        }
    }

    pub fn lookup(&self, handle: u32) -> Result<&Buffer<T>, i32> {
        self.slots
            .get(handle.wrapping_sub(1) as usize)
            .and_then(Option::as_ref)
            .ok_or(ENOENT)
    }

    /// Resolve a page-aligned mmap file offset and a non-empty byte range.
    /// The open file authorizes only live handles. Existing VMAs own their
    /// backing references and do not call this lookup again on page faults.
    pub fn mapping(&self, cookie: u64, length: u64) -> Result<Mapping<'_, T>, i32> {
        if cookie % PAGE != 0 || length == 0 {
            return Err(EINVAL);
        }
        for buffer in self.slots.iter().flatten() {
            if buffer.map_handle == 0 {
                continue;
            }
            if let Some(offset) = cookie.checked_sub(buffer.map_handle)
                && offset < buffer.allocation.size
                && length <= buffer.allocation.size - offset
            {
                return Ok(Mapping {
                    buffer,
                    byte_offset: offset,
                });
            }
        }
        Err(EINVAL)
    }

    fn reserve_handle(&mut self) -> Result<u32, i32> {
        let slot = self.free;
        let handle = u32::try_from(slot)
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(ENOSPC)?;
        if slot == self.slots.len() {
            self.slots.try_reserve(1).map_err(|_| ENOMEM)?;
        }
        Ok(handle)
    }

    fn publish(&mut self, buffer: Buffer<T>) {
        if self.free == self.slots.len() {
            self.slots.push(Some(buffer));
        } else {
            self.slots[self.free] = Some(buffer);
        }
        self.free += 1;
        while self.slots.get(self.free).is_some_and(Option::is_some) {
            self.free += 1;
        }
    }

    fn create<B: Backend<Object = T>>(
        &mut self,
        data: &mut [u8],
        offsets: &MmapOffsets,
        backend: &mut B,
        copyout: impl FnOnce(&mut B, &[u8]) -> Result<(), i32>,
    ) -> Result<(), i32> {
        let request = Allocation::decode(data)?;
        let handle = self.reserve_handle()?;
        let backing = backend.allocate(request)?;
        if request.mappable && !backing.cpu_visible {
            backend.release(backing.object);
            return Err(ENOMEM);
        }
        let map_handle = if backing.cpu_visible {
            match offsets.reserve(request.size) {
                Ok(base) => base,
                Err(err) => {
                    backend.release(backing.object);
                    return Err(err);
                }
            }
        } else {
            0
        };
        let buffer = Buffer {
            backing,
            allocation: request,
            map_handle,
        };
        // Keep ignored channel_hint and align intact in NEW's trailing bytes.
        buffer.encode(handle, data);
        if let Err(err) = copyout(backend, data) {
            backend.release(buffer.backing.object);
            return Err(err);
        }
        // Capacity, handle and copyout are already secured. Commit under the open lock.
        self.publish(buffer);
        Ok(())
    }

    /// The dispatcher calls this after VM_INIT. All errors are positive errno.
    /// copyout is called only for successful read/write ioctls; NEW drops its
    /// provisional BO if the final copy fails. Keep exclusive open access until
    /// it returns. CPU_PREP may block and needs GPU completion to progress.
    pub fn ioctl<B: Backend<Object = T>>(
        &mut self,
        request: u32,
        data: &mut [u8],
        offsets: &MmapOffsets,
        backend: &mut B,
        copyout: impl FnOnce(&mut B, &[u8]) -> Result<(), i32>,
    ) -> Result<(), i32> {
        let (length, _) = sizes(request)?;
        if data.len() != length {
            return Err(EINVAL);
        }
        if request == NEW {
            return self.create(data, offsets, backend, copyout);
        }
        let handle = word(data, 0);
        match request {
            CLOSE => {
                let slot = handle.wrapping_sub(1) as usize;
                let buffer = self
                    .slots
                    .get_mut(slot)
                    .and_then(Option::take)
                    .ok_or(EINVAL)?;
                self.free = self.free.min(slot);
                backend.release(buffer.backing.object);
                Ok(())
            }
            INFO => {
                self.lookup(handle)?.encode(handle, data);
                copyout(backend, data)
            }
            CPU_PREP => {
                let flags = word(data, 4);
                let timeout = if flags & 1 != 0 { 0 } else { 30_000_000_000 };
                let ready = backend.cpu_prepare(
                    &self.lookup(handle)?.backing.object,
                    flags & 4 != 0,
                    timeout,
                )?;
                if ready { Ok(()) } else { Err(EBUSY) }
            }
            CPU_FINI => backend.cpu_finish(&self.lookup(handle)?.backing.object),
            _ => Err(ENOTTY),
        }
    }

    /// Release remaining handle references at last close of the file description.
    pub fn close_all(&mut self, backend: &mut impl Backend<Object = T>) {
        for buf in self.slots.drain(..).flatten() {
            backend.release(buf.backing.object);
        }
        self.free = 0;
    }
}

impl Table<Rc<usize>> {
    /// Export one owned reference and the original layout of shareable pages.
    pub fn export(&self, handle: u32) -> Result<(Allocation, Rc<usize>), i32> {
        let buffer = self.lookup(handle)?;
        if buffer.allocation.no_share || !buffer.backing.cpu_visible {
            return Err(EINVAL);
        }
        Ok((buffer.allocation, Rc::clone(&buffer.backing.object)))
    }

    /// Import an owned reference to shareable, CPU-visible pages. The caller
    /// supplies their original layout, from an export or the linear KMS bridge.
    /// A repeated import in the same open description returns its live handle.
    pub fn import(
        &mut self,
        offsets: &mut MmapOffsets,
        request: Allocation,
        object: Rc<usize>,
    ) -> Result<u32, i32> {
        request.validate_layout()?;
        if request.no_share {
            return Err(EINVAL);
        }
        if let Some(slot) = self.slots.iter().position(|slot| {
            slot.as_ref()
                .is_some_and(|buffer| Rc::ptr_eq(&buffer.backing.object, &object))
        }) {
            return Ok(slot as u32 + 1);
        }
        let handle = self.reserve_handle()?;
        let map_handle = offsets.reserve(request.size)?;
        self.publish(Buffer {
            backing: Backing {
                object,
                cpu_visible: true,
            },
            allocation: request,
            map_handle,
        });
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::rc::Weak;

    #[derive(Default)]
    struct Mock {
        calls: Vec<Allocation>,
        next: usize,
        released: Vec<usize>,
        preps: Vec<(usize, bool, u64)>,
        finis: Vec<usize>,
        inaccessible: bool,
        busy: bool,
        alloc_error: Option<i32>,
    }
    impl Backend for Mock {
        type Object = Rc<usize>;
        fn allocate(&mut self, request: Allocation) -> Result<Backing<Self::Object>, i32> {
            self.calls.push(request);
            if let Some(err) = self.alloc_error {
                return Err(err);
            }
            if request.kind == 0xff {
                return Err(EINVAL);
            }
            self.next += 1;
            Ok(Backing {
                object: Rc::new(self.next),
                cpu_visible: !self.inaccessible,
            })
        }
        fn release(&mut self, object: Self::Object) {
            self.released.push(*object);
        }
        fn cpu_prepare(
            &mut self,
            object: &Self::Object,
            write: bool,
            timeout_ns: u64,
        ) -> Result<bool, i32> {
            self.preps.push((**object, write, timeout_ns));
            Ok(!self.busy)
        }
        fn cpu_finish(&mut self, object: &Self::Object) -> Result<(), i32> {
            self.finis.push(**object);
            Ok(())
        }
    }
    fn new_buffer(size: u64, domain: u32, align: u32) -> [u8; 48] {
        let mut data = [0; 48];
        data[4..8].copy_from_slice(&domain.to_le_bytes());
        data[8..16].copy_from_slice(&size.to_le_bytes());
        data[44..].copy_from_slice(&align.to_le_bytes());
        data
    }
    fn read64(data: &[u8], n: usize) -> u64 {
        u64::from_le_bytes(data[n..n + 8].try_into().unwrap())
    }
    fn close_data(h: u32) -> [u8; 8] {
        let mut b = [0x55; 8];
        b[..4].copy_from_slice(&h.to_le_bytes());
        b
    }
    fn no_output(_: &mut Mock, _: &[u8]) -> Result<(), i32> {
        panic!("unexpected copyout")
    }

    #[test]
    fn lp64_requests_and_directions() {
        for (req, dir, n, size) in [
            (NEW, 3, 0x80, 48),
            (INFO, 3, 0x84, 40),
            (CPU_PREP, 1, 0x82, 8),
            (CPU_FINI, 1, 0x83, 4),
            (CLOSE, 1, 0x09, 8),
        ] {
            assert_eq!(req, (dir << 30) | (size << 16) | 0x6400 | n);
            assert_eq!(
                sizes(req),
                Ok((size as usize, if dir == 3 { size as usize } else { 0 }))
            );
        }
        assert_eq!(sizes(CPU_FINI | 1 << 31), Err(ENOTTY));
    }

    #[test]
    fn mesa_new_and_info_match_the_complete_uapi_buffers() {
        let offsets = MmapOffsets::new();
        let mut table = Table::new();
        let mut hw = Mock::default();
        let mut data = new_buffer(4097, GART | VRAM | NO_SHARE | COHERENT | MAPPABLE, 65536);
        data[0..4].fill(0xdd);
        data[16..32].fill(0xdd);
        data[32..36].copy_from_slice(&0x20u32.to_le_bytes());
        data[36..40].copy_from_slice(&0x0003_fe0au32.to_le_bytes());
        data[40..44].copy_from_slice(&999u32.to_le_bytes());
        table
            .ioctl(NEW, &mut data, &offsets, &mut hw, |_, result| {
                assert_eq!(result.len(), 48);
                assert_eq!(word(result, 0), 1);
                assert_eq!(word(result, 4), GART);
                assert_eq!(read64(result, 8), 8192);
                assert_eq!(read64(result, 16), 0);
                assert_eq!(read64(result, 24), 1 << 32);
                assert_eq!(word(result, 32), 0x20);
                assert_eq!(word(result, 36), 0xfe08);
                assert_eq!(word(result, 40), 999);
                assert_eq!(word(result, 44), 65536);
                Ok(())
            })
            .unwrap();
        assert_eq!(
            hw.calls[0],
            Allocation {
                size: 8192,
                alignment: 65536,
                placement: Placement::Gart,
                mappable: true,
                coherent: true,
                no_share: true,
                allow_noncontiguous: true,
                tile_mode: 0x20,
                kind: 0xfe
            }
        );
        let mut info = [0xee; 40];
        info[..4].copy_from_slice(&1u32.to_le_bytes());
        table
            .ioctl(INFO, &mut info, &offsets, &mut hw, |_, out| {
                assert_eq!(out, &data[..40]);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn independent_file_handles_global_cookies_and_retained_mappings() {
        let offsets = MmapOffsets::new();
        let (mut a, mut b) = (Table::new(), Table::new());
        let mut hw = Mock::default();
        for table in [&mut a, &mut b] {
            let mut bytes = new_buffer(2 * PAGE, GART, 0);
            table
                .ioctl(NEW, &mut bytes, &offsets, &mut hw, |_, _| Ok(()))
                .unwrap();
            assert_eq!(word(&bytes, 0), 1);
        }
        let first = a.lookup(1).unwrap().map_handle;
        let second = b.lookup(1).unwrap().map_handle;
        assert_eq!(second, first + 2 * PAGE);
        assert!(a.mapping(second, 1).is_err());
        assert!(b.mapping(first, 1).is_err());
        for (base, len) in [
            (first + 1, 1),
            (first, 0),
            (first + PAGE, PAGE + 1),
            (first, u64::MAX),
        ] {
            assert_eq!(a.mapping(base, len).err(), Some(EINVAL));
        }
        let interior = a.mapping(first + PAGE, PAGE).unwrap();
        assert_eq!(interior.byte_offset, PAGE);
        let vma = Rc::clone(&interior.buffer.backing.object);
        let bound = Rc::clone(&a.lookup(1).unwrap().backing.object);
        let weak: Weak<usize> = Rc::downgrade(&vma);
        a.ioctl(CLOSE, &mut close_data(1), &offsets, &mut hw, no_output)
            .unwrap();
        assert_eq!(hw.released, [1]);
        assert!(a.mapping(first, 1).is_err());
        assert_eq!(a.lookup(1).err(), Some(ENOENT));
        let mut bytes = new_buffer(1, GART, 0);
        a.ioctl(NEW, &mut bytes, &offsets, &mut hw, |_, _| Ok(()))
            .unwrap();
        assert_eq!(word(&bytes, 0), 1);
        assert_ne!(read64(&bytes, 24), first);
        assert_eq!(*a.lookup(1).unwrap().backing.object, 3);
        assert_eq!((*vma, *bound), (1, 1));
        drop(vma);
        assert!(weak.upgrade().is_some());
        drop(bound);
        assert!(weak.upgrade().is_none());
        a.close_all(&mut hw);
        b.close_all(&mut hw);
        a.close_all(&mut hw);
        assert_eq!(hw.released, [1, 3, 2]);
    }

    #[test]
    fn shared_render_pages_keep_layout_and_get_one_handle_per_open() {
        let mut offsets = MmapOffsets::new();
        let (mut a, mut b) = (Table::new(), Table::new());
        let mut hw = Mock::default();
        let mut bytes = new_buffer(PAGE + 1, GART | COHERENT, 65536);
        bytes[36..40].copy_from_slice(&0x0208u32.to_le_bytes());
        a.ioctl(NEW, &mut bytes, &offsets, &mut hw, |_, _| Ok(()))
            .unwrap();

        let (layout, lease) = a.export(1).unwrap();
        assert_eq!(layout, hw.calls[0]);
        assert!(!layout.mappable); // Visibility came from the backend, not this hint.
        let physical = Rc::downgrade(&lease);
        let original = a.lookup(1).unwrap().map_handle;
        assert_eq!(a.import(&mut offsets, layout, Rc::clone(&lease)), Ok(1));
        assert_eq!(a.lookup(1).unwrap().map_handle, original);

        let imported = b.import(&mut offsets, layout, Rc::clone(&lease)).unwrap();
        let cookie = b.lookup(imported).unwrap().map_handle;
        assert_ne!(cookie, original);
        assert_eq!(
            b.import(&mut offsets, layout, Rc::clone(&lease)),
            Ok(imported)
        );
        assert_eq!(b.lookup(imported).unwrap().map_handle, cookie);
        assert_eq!(Rc::strong_count(&lease), 3); // One handle in each open and the export.
        let other = b.import(&mut offsets, layout, Rc::new(*lease)).unwrap();
        assert_ne!(other, imported); // Same payload is not the same Rc identity.
        assert_eq!(b.lookup(other).unwrap().map_handle, cookie + layout.size);
        assert_eq!(b.export(imported).unwrap().0, layout);
        assert!(a.mapping(cookie, PAGE).is_err());
        assert!(b.mapping(original, PAGE).is_err());
        let mapping = b.mapping(cookie + PAGE, PAGE).unwrap();
        assert_eq!(mapping.byte_offset, PAGE);
        assert!(Rc::ptr_eq(&mapping.buffer.backing.object, &lease));
        drop(lease);

        a.ioctl(CLOSE, &mut close_data(1), &offsets, &mut hw, no_output)
            .unwrap();
        assert!(physical.upgrade().is_some());
        assert!(b.mapping(cookie, PAGE).is_ok());
        b.ioctl(
            CLOSE,
            &mut close_data(imported),
            &offsets,
            &mut hw,
            no_output,
        )
        .unwrap();
        assert!(physical.upgrade().is_none());
        assert!(b.mapping(cookie, PAGE).is_err());
        assert_eq!(hw.released, [1, 1]);
        b.close_all(&mut hw);
        assert_eq!(hw.released, [1, 1, 1]);
        assert_eq!(hw.calls.len(), 1);
    }

    #[test]
    fn kms_import_is_linear_and_failures_do_not_publish_handles() {
        assert_eq!(Allocation::linear_kms(0), Err(EINVAL));
        assert_eq!(Allocation::linear_kms(PAGE + 1), Err(EINVAL));
        let layout = Allocation::linear_kms(2 * PAGE).unwrap();
        assert_eq!(layout.alignment, 4096);
        assert_eq!(layout.placement, Placement::Gart);
        assert_eq!((layout.kind, layout.tile_mode), (0, 0));
        assert!(layout.coherent && layout.mappable && !layout.no_share);

        let mut table = Table::new();
        let mut offsets = MmapOffsets::new();
        for invalid in [
            Allocation { size: 0, ..layout },
            Allocation { size: 1, ..layout },
            Allocation {
                alignment: 0,
                ..layout
            },
            Allocation {
                alignment: 8193,
                ..layout
            },
            Allocation {
                alignment: 1 << 31,
                ..layout
            },
            Allocation {
                no_share: true,
                ..layout
            },
        ] {
            let lease = Rc::new(10);
            let weak = Rc::downgrade(&lease);
            assert_eq!(table.import(&mut offsets, invalid, lease), Err(EINVAL));
            assert!(weak.upgrade().is_none());
            assert!(table.lookup(1).is_err());
        }
        let lease = Rc::new(11);
        let weak = Rc::downgrade(&lease);
        let mut exhausted = MmapOffsets(AtomicU64::new(1 << 63));
        assert_eq!(table.import(&mut exhausted, layout, lease), Err(ENOSPC));
        assert!(weak.upgrade().is_none());
        assert!(table.lookup(1).is_err());
        assert_eq!(table.import(&mut offsets, layout, Rc::new(12)), Ok(1));
        assert_eq!(table.lookup(1).unwrap().map_handle, 1 << 32);
        assert!(table.mapping(1 << 32, layout.size).is_ok());
    }

    #[test]
    fn export_rejects_nonshareable_and_cpu_inaccessible_pages() {
        let offsets = MmapOffsets::new();
        let mut table = Table::new();
        let mut hw = Mock::default();
        let mut private = new_buffer(1, GART | NO_SHARE, 0);
        table
            .ioctl(NEW, &mut private, &offsets, &mut hw, |_, _| Ok(()))
            .unwrap();
        hw.inaccessible = true;
        let mut invisible = new_buffer(1, GART, 0);
        table
            .ioctl(NEW, &mut invisible, &offsets, &mut hw, |_, _| Ok(()))
            .unwrap();
        assert_eq!(table.export(1), Err(EINVAL));
        assert_eq!(table.export(2), Err(EINVAL));
        assert_eq!(table.export(3), Err(ENOENT));
        assert_eq!(
            Rc::strong_count(&table.lookup(1).unwrap().backing.object),
            1
        );
        table.close_all(&mut hw);
        assert_eq!(hw.released, [1, 2]);
    }

    #[test]
    fn allocation_cookie_and_copyout_failures_release_exactly_once() {
        let mut hw = Mock::default();
        let mut table = Table::new();
        let offs = MmapOffsets::new();
        let mut data = new_buffer(1, GART, 0);
        let fail_copy = |_: &mut Mock, _: &[u8]| Err(14);
        assert_eq!(
            table.ioctl(NEW, &mut data, &offs, &mut hw, fail_copy),
            Err(14)
        );
        assert!(table.lookup(1).is_err());
        assert!(table.mapping(read64(&data, 24), 1).is_err());
        assert_eq!(hw.released, [1]);
        hw.alloc_error = Some(ENOMEM);
        assert_eq!(
            table.ioctl(NEW, &mut data, &offs, &mut hw, no_output),
            Err(ENOMEM)
        );
        assert_eq!(hw.released, [1]);
        hw.alloc_error = None;
        let exhausted = MmapOffsets(AtomicU64::new(1 << 63));
        assert_eq!(
            table.ioctl(NEW, &mut data, &exhausted, &mut hw, no_output),
            Err(ENOSPC)
        );
        assert_eq!(hw.released, [1, 2]);
        hw.inaccessible = true;
        let mut needs_map = new_buffer(PAGE, GART | MAPPABLE, 0);
        assert_eq!(
            table.ioctl(NEW, &mut needs_map, &offs, &mut hw, no_output),
            Err(ENOMEM)
        );
        assert_eq!(hw.released, [1, 2, 3]);
        table
            .ioctl(NEW, &mut data, &offs, &mut hw, |_, _| Ok(()))
            .unwrap();
        assert_eq!(word(&data, 0), 1);
        assert_eq!(read64(&data, 24), 0);
        assert!(table.mapping(0, 1).is_err());
    }

    #[test]
    fn validates_bounds_and_backend_kind_support_before_publishing() {
        let mut hw = Mock::default();
        let mut table = Table::new();
        let offs = MmapOffsets::new();
        for (mut bytes, error) in [
            (new_buffer(0, GART, 0), EINVAL),
            (new_buffer(1, 128, 0), EINVAL),
            (new_buffer(1, VRAM, 0), ENOMEM),
            (new_buffer(u64::MAX, GART, 0), EOVERFLOW),
            (new_buffer(1, GART, 12288), EINVAL),
        ] {
            assert_eq!(
                table.ioctl(NEW, &mut bytes, &offs, &mut hw, no_output),
                Err(error)
            );
        }
        assert_eq!(
            table.ioctl(NEW, &mut [0; 47], &offs, &mut hw, no_output),
            Err(EINVAL)
        );
        assert!(hw.calls.is_empty());
        let mut kind = new_buffer(1, GART, 0);
        kind[37] = 0xff;
        assert_eq!(
            table.ioctl(NEW, &mut kind, &offs, &mut hw, no_output),
            Err(EINVAL)
        );
        assert!(table.lookup(1).is_err());
        let mut system = new_buffer(1, CPU, 0);
        table
            .ioctl(NEW, &mut system, &offs, &mut hw, |_, _| Ok(()))
            .unwrap();
        assert_eq!(word(&system, 4), CPU);
        assert_eq!(hw.calls.last().unwrap().placement, Placement::System);
    }

    #[test]
    fn prep_and_fini_dispatch_fence_and_cache_operations_with_linux_errnos() {
        let mut hw = Mock::default();
        let mut table = Table::new();
        let offs = MmapOffsets::new();
        let mut new = new_buffer(1, GART, 0);
        table
            .ioctl(NEW, &mut new, &offs, &mut hw, |_, _| Ok(()))
            .unwrap();
        let mut prep = close_data(1);
        for (flags, write, timeout) in [
            (0u32, false, 30_000_000_000),
            (1, false, 0),
            (4, true, 30_000_000_000),
            (5, true, 0),
        ] {
            prep[4..].copy_from_slice(&flags.to_le_bytes());
            table
                .ioctl(CPU_PREP, &mut prep, &offs, &mut hw, no_output)
                .unwrap();
            assert_eq!(hw.preps.last(), Some(&(1, write, timeout)));
        }
        hw.busy = true;
        assert_eq!(
            table.ioctl(CPU_PREP, &mut prep, &offs, &mut hw, no_output),
            Err(EBUSY)
        );
        table
            .ioctl(CPU_FINI, &mut prep[..4], &offs, &mut hw, no_output)
            .unwrap();
        assert_eq!(hw.finis, [1]);
        for (request, len, error) in [
            (CLOSE, 8, EINVAL),
            (INFO, 40, ENOENT),
            (CPU_PREP, 8, ENOENT),
            (CPU_FINI, 4, ENOENT),
        ] {
            let mut data = [0; 40];
            assert_eq!(
                table.ioctl(request, &mut data[..len], &offs, &mut hw, no_output),
                Err(error)
            );
        }
    }
}
