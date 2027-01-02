//! Jetson Linux R32.6.1 LP64 GPU address-space queries and reservations.
//!
//! The caller owns AS file descriptors, page tables, mappings and syncpoints.
//! A reservation tracks a disjoint VA interval and does not install PTEs.
//!
//! NVIDIA UAPI and public ioctl behavior:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/include/uapi/linux/nvgpu.h
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/os/linux/ioctl_as.c
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/common/mm/vm_area.c

extern crate alloc;

use self::alloc::vec::Vec;
use crate::nouveau::syncobj::UserMemory;

const ENOMEM: i32 = 12;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const ENOTTY: i32 = 25;

pub const PAGE_4K: u32 = 4096;
pub const PAGE_64K: u32 = 65536;
pub const VA_END: u64 = 1 << 39;
pub const MAX: usize = 24;
pub const REGION_BYTES: usize = 24;

const FIXED_OFFSET: u32 = 1;
const SPARSE: u32 = 2;
const USERSPACE_MANAGED: u32 = 1;

const fn code(direction: u32, kind: u8, number: u32, bytes: usize) -> u32 {
    direction << 30 | (bytes as u32) << 16 | (kind as u32) << 8 | number
}

pub const GPU_ALLOC_AS: u32 = code(3, b'G', 0x08, 16);
pub const FREE_SPACE: u32 = code(3, b'A', 0x03, 16);
pub const ALLOC_SPACE: u32 = code(3, b'A', 0x06, 24);
pub const GET_VA_REGIONS: u32 = code(3, b'A', 0x08, 16);
pub const GET_SYNC_RO_MAP: u32 = code(2, b'A', 0x0c, 16);

/// Inline input/output byte counts on an AS file descriptor. GPU_ALLOC_AS
/// belongs to the GPU control FD and uses a separate decoder below.
pub fn sizes(request: u32) -> Result<(usize, usize), i32> {
    match request {
        ALLOC_SPACE => Ok((24, 24)),
        FREE_SPACE | GET_VA_REGIONS => Ok((16, 16)),
        GET_SYNC_RO_MAP => Ok((0, 16)),
        _ => Err(ENOTTY),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AllocRequest {
    pub big_page_size: u32,
    pub userspace_managed: bool,
}

/// Decodes the GPU control request. Constructing the AS also checks that
/// any explicitly requested big-page size is available in its regions.
pub fn decode_gpu_alloc(data: &[u8]) -> Result<AllocRequest, i32> {
    let data = data.get(..16).ok_or(EFAULT)?;
    let big_page_size = word(data, 0);
    let flags = word(data, 8);
    if !matches!(big_page_size, 0 | PAGE_64K)
        || flags & !USERSPACE_MANAGED != 0
        || word(data, 12) != 0
    {
        return Err(EINVAL);
    }
    Ok(AllocRequest {
        big_page_size,
        userspace_managed: flags & USERSPACE_MANAGED != 0,
    })
}

/// Fill the AS descriptor allocated by the dispatcher after its checks pass.
pub fn encode_gpu_alloc_fd(data: &mut [u8], fd: i32) -> Result<(), i32> {
    let data = data.get_mut(..16).ok_or(EFAULT)?;
    if fd < 0 {
        return Err(EINVAL);
    }
    data[4..8].copy_from_slice(&fd.to_le_bytes());
    Ok(())
}

/// An advertised VA interval with an exclusive endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Region {
    pub start: u64,
    pub end: u64,
    pub page_size: u32,
}

impl Region {
    fn valid(self) -> bool {
        let page = u64::from(self.page_size);
        matches!(self.page_size, PAGE_4K | PAGE_64K)
            && self.start != 0
            && self.start < self.end
            && self.end <= VA_END
            && self.start.is_multiple_of(page)
            && self.end.is_multiple_of(page)
    }

    fn contains(self, start: u64, end: u64) -> bool {
        self.start <= start && end <= self.end
    }
}

/// Stock R32.6.1 on this Xavier exposes 32,489,472 4 KiB pages in both
/// GPU_ALLOC_AS modes. The syncpoint map begins after this reservation range.
pub const XAVIER_REGIONS: [Region; 1] = [Region {
    start: 0x0400_0000,
    end: 0x1f_0000_0000,
    page_size: PAGE_4K,
}];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyncRoMap {
    pub base: u64,
    /// Per-syncpoint stride returned in the ABI.
    pub sync_size: u32,
    /// Total bytes of installed backing, used to check the protected VA span.
    pub bytes: u64,
}

/// The RO aperture spans all host1x shim pages, including the holes
/// above the hardware counter count. It is outside every user region.
pub const XAVIER_SYNC_RO: SyncRoMap = SyncRoMap {
    base: XAVIER_REGIONS[0].end,
    sync_size: PAGE_4K,
    bytes: 4 << 20,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Placement {
    Fixed(u64),
    /// Byte alignment. Zero requires only the region's page alignment.
    Aligned(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reservation {
    pub start: u64,
    pub end: u64,
    pub page_size: u32,
    pub sparse: bool,
}

impl Reservation {
    pub const fn bytes(self) -> u64 {
        self.end - self.start
    }
}

pub struct AddressSpace {
    small: Region,
    big: Option<Region>,
    reserved: Vec<Reservation>,
    userspace_managed: bool,
    sync_ro: Option<SyncRoMap>,
}

impl AddressSpace {
    pub fn new(regions: &[Region]) -> Result<Self, i32> {
        Self::for_alloc(
            AllocRequest {
                big_page_size: 0,
                userspace_managed: false,
            },
            regions,
        )
    }

    /// Create a software AS from validated, disjoint page-size regions.
    /// Advertise a 64 KiB region only when its mapping backend supports it.
    pub fn for_alloc(request: AllocRequest, regions: &[Region]) -> Result<Self, i32> {
        let mut small = None;
        let mut big = None;
        for &region in regions {
            if !region.valid() {
                return Err(EINVAL);
            }
            let slot = if region.page_size == PAGE_4K {
                &mut small
            } else {
                &mut big
            };
            if slot.replace(region).is_some() {
                return Err(EINVAL);
            }
        }
        let small = small.ok_or(EINVAL)?;
        if big.is_some_and(|region: Region| overlaps(small.start, small.end, region))
            || !(request.big_page_size == 0
                || big.is_some_and(|region| region.page_size == request.big_page_size))
        {
            return Err(EINVAL);
        }
        Ok(Self {
            small,
            big,
            reserved: Vec::new(),
            userspace_managed: request.userspace_managed,
            sync_ro: None,
        })
    }

    pub fn userspace_managed(&self) -> bool {
        self.userspace_managed
    }

    pub fn regions(&self) -> impl Iterator<Item = Region> + '_ {
        core::iter::once(self.small).chain(self.big)
    }

    /// Register a syncpoint range only after the caller installs real read-only
    /// backing. This method validates the span and never maps pages itself.
    pub fn set_sync_ro_map(&mut self, map: Option<SyncRoMap>) -> Result<(), i32> {
        if let Some(map) = map {
            let end = map.base.checked_add(map.bytes).ok_or(EINVAL)?;
            if map.base == 0
                || !map.base.is_multiple_of(u64::from(PAGE_4K))
                || map.bytes == 0
                || !map.bytes.is_multiple_of(u64::from(PAGE_4K))
                || map.sync_size == 0
                || !map.bytes.is_multiple_of(u64::from(map.sync_size))
                || end > VA_END
                || self.regions().any(|region| overlaps(map.base, end, region))
            {
                return Err(EINVAL);
            }
        }
        self.sync_ro = map;
        Ok(())
    }

    pub fn reservations(&self) -> &[Reservation] {
        &self.reserved
    }

    /// Find an advertised region containing a complete, page-aligned span.
    pub fn region_for(&self, start: u64, bytes: u64, page_size: u32) -> Option<Region> {
        let end = start.checked_add(bytes)?;
        self.regions().find(|region| {
            let page = u64::from(region.page_size);
            region.page_size == page_size
                && bytes != 0
                && start.is_multiple_of(page)
                && bytes.is_multiple_of(page)
                && region.contains(start, end)
        })
    }

    /// Find the one reservation containing this nonempty byte span.
    pub fn reservation(&self, start: u64, bytes: u64) -> Option<Reservation> {
        let end = start.checked_add(bytes)?;
        let index = self.reserved.partition_point(|entry| entry.start <= start);
        let entry = *self.reserved.get(index.checked_sub(1)?)?;
        (bytes != 0 && end <= entry.end).then_some(entry)
    }

    pub fn reserve(
        &mut self,
        pages: u32,
        page_size: u32,
        placement: Placement,
    ) -> Result<Reservation, i32> {
        self.reserve_pages(pages, page_size, placement, false)
    }

    fn reserve_pages(
        &mut self,
        pages: u32,
        page_size: u32,
        placement: Placement,
        sparse: bool,
    ) -> Result<Reservation, i32> {
        let region = self
            .regions()
            .find(|r| r.page_size == page_size)
            .ok_or(EINVAL)?;
        let page = u64::from(page_size);
        let bytes = u64::from(pages)
            .checked_mul(page)
            .filter(|&size| size != 0)
            .ok_or(EINVAL)?;
        let start = match placement {
            Placement::Fixed(start) => {
                self.region_for(start, bytes, page_size).ok_or(EINVAL)?;
                let end = start + bytes;
                let position = self.reserved.partition_point(|entry| entry.end <= start);
                if self
                    .reserved
                    .get(position)
                    .is_some_and(|next| next.start < end)
                {
                    return Err(ENOMEM);
                }
                start
            }
            Placement::Aligned(alignment) => {
                let alignment = alignment.max(1);
                let multiple = (alignment / gcd(page, alignment))
                    .checked_mul(page)
                    .ok_or(EINVAL)?;
                self.find_hole(region, bytes, multiple).ok_or(ENOMEM)?
            }
        };
        let allocation = Reservation {
            start,
            end: start + bytes,
            page_size,
            sparse,
        };
        let at = self.reserved.partition_point(|entry| entry.start < start);
        self.reserved.try_reserve(1).map_err(|_| ENOMEM)?;
        self.reserved.insert(at, allocation);
        Ok(allocation)
    }

    fn find_hole(&self, region: Region, bytes: u64, alignment: u64) -> Option<u64> {
        let mut start = align_up(region.start, alignment)?;
        let first = self
            .reserved
            .partition_point(|entry| entry.end <= region.start);
        for entry in &self.reserved[first..] {
            if entry.start >= region.end || start.checked_add(bytes)? <= entry.start {
                break;
            }
            if start < entry.end {
                start = align_up(entry.end, alignment)?;
            }
        }
        (start.checked_add(bytes)? <= region.end).then_some(start)
    }

    /// R32 releases the containing reservation, if any. The caller checks
    /// or retires any real GPU mappings before releasing the VA.
    pub fn release(&mut self, address: u64) -> Option<Reservation> {
        let index = self
            .reserved
            .partition_point(|entry| entry.start <= address);
        let index = index.checked_sub(1)?;
        if address < self.reserved[index].end {
            Some(self.reserved.remove(index))
        } else {
            None
        }
    }

    /// Reserve the VA first. The VM owns rollback and only publishes
    /// the selected address after any required sparse PTEs are installed.
    pub(super) fn allocate(&mut self, data: &[u8]) -> Result<Reservation, i32> {
        let data = data.get(..24).ok_or(EFAULT)?;
        let flags = word(data, 8);
        if flags & !(FIXED_OFFSET | SPARSE) != 0 || word(data, 12) != 0 {
            return Err(EINVAL);
        }
        let value = wide(data, 16);
        let placement = if flags & FIXED_OFFSET != 0 {
            Placement::Fixed(value)
        } else {
            Placement::Aligned(value)
        };
        self.reserve_pages(word(data, 0), word(data, 4), placement, flags & SPARSE != 0)
    }

    pub fn ioctl(
        &mut self,
        request: u32,
        data: &mut [u8],
        user: &mut impl UserMemory,
    ) -> Result<(), i32> {
        let (_, output) = sizes(request)?;
        let data = data.get_mut(..output).ok_or(EFAULT)?;
        match request {
            ALLOC_SPACE => {
                let r = self.allocate(data)?;
                data[16..24].copy_from_slice(&r.start.to_le_bytes());
                Ok(())
            }
            FREE_SPACE => {
                // The published R32 handler uses the offset alone.
                self.release(wide(data, 0));
                Ok(())
            }
            GET_VA_REGIONS => self.get_va_regions(data, user),
            GET_SYNC_RO_MAP => {
                let map = self.sync_ro.ok_or(EINVAL)?;
                data.fill(0);
                data[..8].copy_from_slice(&map.base.to_le_bytes());
                data[8..12].copy_from_slice(&map.sync_size.to_le_bytes());
                Ok(())
            }
            _ => Err(ENOTTY),
        }
    }

    fn get_va_regions(&self, data: &mut [u8], user: &mut impl UserMemory) -> Result<(), i32> {
        let count = 1 + usize::from(self.big.is_some());
        let limit = (word(data, 8) as usize / REGION_BYTES).min(count);
        if limit != 0 {
            let addr = wide(data, 0);
            let mut payload = [0; REGION_BYTES * 2];
            let payload = &mut payload[..limit * REGION_BYTES];
            if addr == 0 || addr.checked_add(payload.len() as u64).is_none() {
                return Err(EFAULT);
            }
            for (row, region) in payload.chunks_exact_mut(REGION_BYTES).zip(self.regions()) {
                let pages = (region.end - region.start) / u64::from(region.page_size);
                row[..8].copy_from_slice(&region.start.to_le_bytes());
                row[8..12].copy_from_slice(&region.page_size.to_le_bytes());
                row[16..24].copy_from_slice(&pages.to_le_bytes());
            }
            user.write(addr, payload)?;
        }
        data[8..12].copy_from_slice(&((count * REGION_BYTES) as u32).to_le_bytes());
        data[12..16].fill(0);
        Ok(())
    }
}

fn overlaps(start: u64, end: u64, region: Region) -> bool {
    start < region.end && region.start < end
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    let remainder = value % alignment;
    value.checked_add((alignment - remainder) % alignment)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn wide(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x1000;

    struct Memory([u8; 64]);

    impl UserMemory for Memory {
        fn read(&mut self, _: u64, _: &mut [u8]) -> Result<(), i32> {
            panic!("unexpected nested read")
        }

        fn write(&mut self, address: u64, src: &[u8]) -> Result<(), i32> {
            if address != BASE {
                return Err(EFAULT);
            }
            self.0
                .get_mut(..src.len())
                .ok_or(EFAULT)?
                .copy_from_slice(src);
            Ok(())
        }
    }

    fn window(start: u64, end: u64, page_size: u32) -> Region {
        Region {
            start,
            end,
            page_size,
        }
    }

    fn alloc_args(pages: u32, page_size: u32, flags: u32, value: u64) -> [u8; 24] {
        let mut data = [0; 24];
        data[..4].copy_from_slice(&pages.to_le_bytes());
        data[4..8].copy_from_slice(&page_size.to_le_bytes());
        data[8..12].copy_from_slice(&flags.to_le_bytes());
        data[16..24].copy_from_slice(&value.to_le_bytes());
        data
    }

    #[test]
    fn exact_lp64_codecs_and_control_request() {
        for (request, word, input, output) in [
            (FREE_SPACE, 0xc0104103, 16, 16),
            (ALLOC_SPACE, 0xc0184106, 24, 24),
            (GET_VA_REGIONS, 0xc0104108, 16, 16),
            (GET_SYNC_RO_MAP, 0x8010410c, 0, 16),
        ] {
            assert_eq!(request, word);
            assert_eq!(sizes(request), Ok((input, output)));
            assert_eq!(sizes(request ^ (1 << 16)), Err(ENOTTY));
            assert_eq!(sizes(request ^ (1 << 30)), Err(ENOTTY));
        }
        assert_eq!(GPU_ALLOC_AS, 0xc0104708);
        assert_eq!(sizes(GPU_ALLOC_AS), Err(ENOTTY));
        assert_eq!(sizes(0xc0084105), Err(ENOTTY)); // UNMAP_BUFFER

        let mut data = [0; 16];
        let request = decode_gpu_alloc(&data).unwrap();
        assert!(
            !AddressSpace::for_alloc(request, &XAVIER_REGIONS)
                .unwrap()
                .userspace_managed()
        );
        data[8..12].copy_from_slice(&1u32.to_le_bytes());
        let request = decode_gpu_alloc(&data).unwrap();
        assert!(
            AddressSpace::for_alloc(request, &XAVIER_REGIONS)
                .unwrap()
                .userspace_managed()
        );
        encode_gpu_alloc_fd(&mut data, 123).unwrap();
        assert_eq!(word(&data, 4), 123);
        data[..4].copy_from_slice(&PAGE_64K.to_le_bytes());
        let request = decode_gpu_alloc(&data).unwrap();
        assert!(matches!(
            AddressSpace::for_alloc(request, &XAVIER_REGIONS),
            Err(EINVAL)
        ));
        data[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(decode_gpu_alloc(&data), Err(EINVAL));
        assert_eq!(decode_gpu_alloc(&data[..15]), Err(EFAULT));
    }

    #[test]
    fn reports_measured_region_and_write_capacity_in_complete_rows() {
        let mut space = AddressSpace::new(&XAVIER_REGIONS).unwrap();
        let mut mem = Memory([0xaa; 64]);
        let mut args = [0; 16];
        args[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        space.ioctl(GET_VA_REGIONS, &mut args, &mut mem).unwrap();
        assert_eq!(word(&args, 8), 24);
        assert_eq!(mem.0, [0xaa; 64]);
        assert_eq!(
            space.ioctl(GET_VA_REGIONS, &mut args, &mut mem),
            Err(EFAULT)
        );

        args[..8].copy_from_slice(&BASE.to_le_bytes());
        args[8..12].copy_from_slice(&23u32.to_le_bytes());
        space.ioctl(GET_VA_REGIONS, &mut args, &mut mem).unwrap();
        assert_eq!(word(&args, 8), 24);
        assert_eq!(mem.0, [0xaa; 64]);

        space.ioctl(GET_VA_REGIONS, &mut args, &mut mem).unwrap();
        assert_eq!(wide(&mem.0, 0), 0x0400_0000);
        assert_eq!(word(&mem.0, 8), PAGE_4K);
        assert_eq!(word(&mem.0, 12), 0);
        assert_eq!(wide(&mem.0, 16), 32_489_472);
        assert_eq!(&mem.0[24..], &[0xaa; 40]);

        let mut space = AddressSpace::new(&[
            window(0x30000, 0x50000, PAGE_64K),
            window(0x1000, 0x30000, PAGE_4K),
        ])
        .unwrap();
        args[8..12].copy_from_slice(&47u32.to_le_bytes());
        space.ioctl(GET_VA_REGIONS, &mut args, &mut mem).unwrap();
        assert_eq!((word(&args, 8), wide(&mem.0, 0)), (48, 0x1000));
        assert_eq!(&mem.0[24..], &[0xaa; 40]);
        space.ioctl(GET_VA_REGIONS, &mut args, &mut mem).unwrap();
        assert_eq!(
            (wide(&mem.0, 24), word(&mem.0, 32), wide(&mem.0, 40)),
            (0x30000, PAGE_64K, 2)
        );
        assert_eq!(
            space
                .reserve(1, PAGE_64K, Placement::Aligned(0))
                .unwrap()
                .start,
            0x30000
        );
    }

    #[test]
    fn tracks_disjoint_fixed_and_aligned_reservations_with_reuse() {
        let mut space = AddressSpace::new(&[window(0x1000, 0x9000, PAGE_4K)]).unwrap();
        let middle = space.reserve(2, PAGE_4K, Placement::Fixed(0x2000)).unwrap();
        assert_eq!(middle.bytes(), 0x2000);
        let first = space.reserve(1, PAGE_4K, Placement::Aligned(0)).unwrap();
        assert_eq!(first.start, 0x1000);
        let later = space
            .reserve(1, PAGE_4K, Placement::Aligned(0x3000))
            .unwrap();
        assert_eq!(later.start, 0x6000);
        assert_eq!(space.reservations(), &[first, middle, later]);
        assert_eq!(
            space.reserve(2, PAGE_4K, Placement::Fixed(0x3000)),
            Err(ENOMEM)
        );
        assert_eq!(
            space.reserve(1, PAGE_4K, Placement::Fixed(0x1111)),
            Err(EINVAL)
        );
        assert_eq!(
            space.reserve(0, PAGE_4K, Placement::Aligned(0)),
            Err(EINVAL)
        );
        assert_eq!(
            space.reserve(3, PAGE_4K, Placement::Aligned(0)),
            Err(ENOMEM)
        );
        assert_eq!(space.reservation(0x2800, 0x1800), Some(middle));
        assert_eq!(space.reservation(0x2800, 0x1801), None);
        assert_eq!(space.reservation(0x2800, 0), None);
        assert_eq!(space.reservation(u64::MAX, 2), None);
        assert_eq!(
            space.region_for(0x8000, 0x1000, PAGE_4K),
            Some(window(0x1000, 0x9000, PAGE_4K))
        );
        assert_eq!(space.region_for(0x8000, 0x2000, PAGE_4K), None);

        assert_eq!(space.release(0x2800), Some(middle));
        assert_eq!(space.release(0x2800), None);
        assert_eq!(
            space
                .reserve(4, PAGE_4K, Placement::Aligned(0))
                .unwrap()
                .start,
            0x2000
        );
        assert_eq!(
            space.reserve(1, PAGE_4K, Placement::Aligned(u64::MAX)),
            Err(EINVAL)
        );
    }

    #[test]
    fn validates_envelope_and_syncpoint_backing_without_mapping_pages() {
        let mut space = AddressSpace::new(&XAVIER_REGIONS).unwrap();
        let mut mem = Memory([0xaa; 64]);
        let mut args = alloc_args(1, PAGE_4K, SPARSE, XAVIER_REGIONS[0].start);
        space.ioctl(ALLOC_SPACE, &mut args, &mut mem).unwrap();
        let sparse = space.release(wide(&args, 16)).unwrap();
        assert!(sparse.sparse);
        assert!(space.reservations().is_empty());
        let mut args = alloc_args(1, PAGE_4K, FIXED_OFFSET, XAVIER_REGIONS[0].start);
        assert_eq!(
            space.ioctl(ALLOC_SPACE, &mut args[..23], &mut mem),
            Err(EFAULT)
        );
        space.ioctl(ALLOC_SPACE, &mut args, &mut mem).unwrap();
        assert_eq!(wide(&args, 16), XAVIER_REGIONS[0].start);

        let mut free = [0; 16];
        free[..8].copy_from_slice(&wide(&args, 16).to_le_bytes());
        free[8..].fill(0xff); // R32 ignores the echoed length and page size.
        space.ioctl(FREE_SPACE, &mut free, &mut mem).unwrap();
        space.ioctl(FREE_SPACE, &mut free, &mut mem).unwrap();
        assert!(space.reservations().is_empty());
        assert_eq!(
            space.ioctl(GET_SYNC_RO_MAP, &mut args, &mut mem),
            Err(EINVAL)
        );
        let mut map = SyncRoMap {
            base: XAVIER_REGIONS[0].end - 4096,
            sync_size: PAGE_4K,
            bytes: 704 * u64::from(PAGE_4K),
        };
        assert_eq!(space.set_sync_ro_map(Some(map)), Err(EINVAL));
        map.base = XAVIER_REGIONS[0].end;
        space.set_sync_ro_map(Some(map)).unwrap();
        space.ioctl(GET_SYNC_RO_MAP, &mut args, &mut mem).unwrap();
        assert_eq!(wide(&args, 0), 0x1f_0000_0000);
        assert_eq!(word(&args, 8), 4096);
        assert_eq!(word(&args, 12), 0);
        space.set_sync_ro_map(Some(XAVIER_SYNC_RO)).unwrap();
        space.ioctl(GET_SYNC_RO_MAP, &mut args, &mut mem).unwrap();
        assert_eq!(wide(&args, 0), XAVIER_REGIONS[0].end);
        assert_eq!(word(&args, 8), PAGE_4K);
        space.set_sync_ro_map(None).unwrap();
        assert_eq!(
            space.ioctl(GET_SYNC_RO_MAP, &mut args, &mut mem),
            Err(EINVAL)
        );
    }

    #[test]
    fn rejects_overlapping_duplicate_misaligned_and_out_of_range_regions() {
        for regions in [
            [
                window(0x1000, 0x20000, PAGE_4K),
                window(0x10000, 0x30000, PAGE_64K),
            ],
            [
                window(0x1000, 0x3000, PAGE_4K),
                window(0x4000, 0x5000, PAGE_4K),
            ],
            [
                window(0x1000, 0x3000, PAGE_4K),
                window(0x4000, 0x5000, PAGE_64K),
            ],
            [
                window(0x1000, 0x3000, PAGE_4K),
                window(VA_END, VA_END + 65536, PAGE_64K),
            ],
        ] {
            assert!(matches!(AddressSpace::new(&regions), Err(EINVAL)));
        }
        assert!(matches!(AddressSpace::new(&[]), Err(EINVAL)));
        assert!(matches!(
            AddressSpace::new(&[window(0, 4096, PAGE_4K)]),
            Err(EINVAL)
        ));
    }
}
