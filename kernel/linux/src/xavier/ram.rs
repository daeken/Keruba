//! Whole-machine RAM discovery. The fixed boot profile has its own admission
//! policy. This map can be built on the bootstrap stack before an allocator.
#[cfg(keruba_xavier)]
use super::{
    Board, board, inspect_boot,
    layout::{IMAGE, RAM},
    word,
};
use crate::layout::PAGE;
use core::ops::Range;

#[cfg(keruba_xavier)]
#[path = "ram_nodes.rs"]
mod nodes;
#[path = "ram_ranges.rs"]
mod ranges;

#[cfg(keruba_xavier)]
use nodes::{Banks, Reservations};
use ranges::Ranges;
#[cfg(keruba_xavier)]
use ranges::intersects;

const PA_END: usize = 1 << 40;
#[cfg(keruba_xavier)]
const LOW_SHARED: Range<usize> = 0x83e0_0000..0x8400_0000;

/// Whole physical RAM pages, less all firmware and kernel reservations.
/// The backing array has a fixed capacity. Discovery fails if the firmware
/// describes a map that cannot fit without dropping usable memory.
#[derive(Debug, Eq, PartialEq)]
pub struct MemoryMap {
    free: Ranges,
    total_bytes: usize,
}

impl MemoryMap {
    #[cfg(keruba_dynamic_ram)]
    pub(crate) fn for_virt(
        boot: &crate::fdt::Boot<'_>,
        image_end: usize,
        dtb: usize,
        dtb_len: usize,
    ) -> Result<Self, crate::fdt::Error> {
        use crate::{fdt::Error, layout as virt};
        use ranges::covers;

        if boot.ram_start != virt::RAM.start || !dtb.is_multiple_of(8) || dtb_len > virt::MAX_DTB {
            return Err(Error::Unsupported);
        }
        if image_end <= virt::IMAGE.start {
            return Err(Error::Structure);
        }
        let bank = extent(boot.ram_start, boot.ram_size).ok_or(Error::Unsupported)?;
        if image_end > bank.end {
            return Err(Error::Unsupported);
        }
        let image = occupied_pages(bank.start..image_end);
        let dtb = occupied_pages(extent(dtb, dtb_len).ok_or(Error::Unsupported)?);
        let archive = if (boot.initrd_start, boot.initrd_end) == (0, 0) {
            None
        } else {
            let len = boot
                .initrd_end
                .checked_sub(boot.initrd_start)
                .ok_or(Error::Structure)?;
            Some(occupied_pages(
                extent(boot.initrd_start, len).ok_or(Error::Unsupported)?,
            ))
        };
        let mut free = Ranges::default();
        free.add_bank(bank).ok_or(Error::Unsupported)?;
        free.keep_whole_pages();
        let bank = free.as_slice().first().ok_or(Error::Missing)?.clone();
        let total_bytes = free.bytes();
        for used in [image, dtb].into_iter().chain(archive) {
            if !covers(&bank, &used) {
                return Err(Error::Unsupported);
            }
            if !free.contains(&used) {
                return Err(Error::Conflict);
            }
            free.subtract(&used).ok_or(Error::Unsupported)?;
        }
        Ok(Self { free, total_bytes })
    }

    /// Ascending, disjoint, nonempty, page-aligned physical ranges.
    pub fn ranges(&self) -> &[Range<usize>] {
        self.free.as_slice()
    }

    /// Whole pages in the advertised RAM banks, including reserved pages.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn usable_bytes(&self) -> usize {
        self.free.bytes()
    }

    /// Reserved pages within advertised RAM. Gaps between banks do not count.
    pub fn reserved_bytes(&self) -> usize {
        self.total_bytes - self.usable_bytes()
    }

    /// Set aside a nonempty, page-aligned extent wholly within available RAM.
    /// A failed reservation leaves the map untouched.
    pub fn reserve(&mut self, range: Range<usize>) -> Option<()> {
        if range.is_empty()
            || !range.start.is_multiple_of(PAGE)
            || !range.end.is_multiple_of(PAGE)
            || !self.free.contains(&range)
        {
            return None;
        }
        self.free.subtract(&range)
    }

    /// Reserve one contiguous low DMA extent that CPU 0 can identity-map in
    /// 2 MiB blocks. Call before constructing the managed frame index.
    #[cfg(all(keruba_xavier, any(test, keruba_gv11b_gr)))]
    pub fn reserve_gr_dma(&mut self, bytes: usize) -> Option<Range<usize>> {
        const BLOCK: usize = 2 << 20;
        let pool = super::layout::POOL;
        if bytes == 0 || bytes > pool.len() {
            return None;
        }
        let bytes = bytes.next_multiple_of(BLOCK);
        let region = self.ranges().iter().find_map(|free| {
            let start = free.start.max(pool.start).next_multiple_of(BLOCK);
            let end = start + bytes;
            (end <= free.end.min(pool.end)).then_some(start..end)
        })?;
        self.reserve(region.clone())?;
        Some(region)
    }
}

/// Discover RAM for the shared Xavier Image, including the QEMU rehearsal.
/// `image_end` is the end of the linked image, including its BSS and stacks.
/// `dtb_addr` is the physical address corresponding to the provided FDT.
#[cfg(keruba_xavier)]
pub fn memory_map(tree: &[u8], image_end: usize, dtb_addr: usize) -> Option<MemoryMap> {
    Some(parse_memory(tree, image_end, dtb_addr)?.3)
}

/// Validate the device, loader and CPU descriptions with the actual bank
/// map. No legacy requirement for a single contiguous 512 MiB boot bank.
#[cfg(keruba_xavier)]
pub fn parse_memory(
    tree: &[u8],
    image_end: usize,
    dtb_addr: usize,
) -> Option<(Board, crate::fdt::Boot<'_>, usize, MemoryMap)> {
    let tree = tree.get(..board::length(tree)?)?;
    let (board, boot, cpus) = inspect_boot(tree, false)?;
    super::layout::dtb_range(dtb_addr, tree.len()).ok()?;
    if image_end <= IMAGE.start || image_end > LOW_SHARED.start || !dtb_addr.is_multiple_of(8) {
        return None;
    }
    let image = occupied_pages(IMAGE.start..image_end);
    let dtb = occupied_pages(extent(dtb_addr, tree.len())?);
    if boot.initrd_end > PA_END {
        return None;
    }
    let initrd =
        (boot.initrd_start != 0).then(|| occupied_pages(boot.initrd_start..boot.initrd_end));
    let prefix = RAM.start..IMAGE.start;
    let required = [prefix, image, LOW_SHARED, dtb];
    let used = required.iter().chain(initrd.iter());

    let mut banks = Banks::default();
    board::inspect(tree, &mut banks)?;
    let mut free = banks.into_pages();
    let total_bytes = free.bytes();
    for (index, range) in used.clone().enumerate() {
        if !free.contains(range)
            || used
                .clone()
                .take(index)
                .any(|prior| intersects(prior, range))
        {
            return None;
        }
    }
    // Do not let a fixed device reservation be obscured by an
    // overlapping Image, shared alias store, FDT or initrd. The prefix
    // before the Image belongs to the loader and is never mapped.
    let mut reservations = Reservations::new(&mut free);
    board::inspect(tree, &mut reservations)?;
    for range in used.clone().skip(1) {
        if !reservations.free.contains(range) {
            return None;
        }
    }
    for range in used {
        reservations.free.subtract(range)?;
    }
    // Retain the firmware stub and jump at 0x4008_0000 on virt, but make
    // the rest of the first GiB available. Never admit peripheral space.
    let first = match board {
        Board::Xavier => RAM.start,
        Board::Virt => 0x4020_0000,
    };
    reservations.free.subtract(&(0..first))?;
    reserve_header(tree, reservations.free)?;
    reservations.place_dynamic()?;
    Some((board, boot, cpus, MemoryMap { free, total_bytes }))
}

fn extent(base: usize, size: usize) -> Option<Range<usize>> {
    let end = base.checked_add(size)?;
    (base < PA_END && end <= PA_END).then_some(base..end)
}

fn occupied_pages(range: Range<usize>) -> Range<usize> {
    range.start / PAGE * PAGE..range.end.next_multiple_of(PAGE)
}

#[cfg(keruba_xavier)]
fn number(bytes: &[u8]) -> Option<usize> {
    usize::try_from(u64::from_be_bytes(bytes.try_into().ok()?)).ok()
}

#[cfg(keruba_xavier)]
fn pair(bytes: &[u8; 16]) -> Option<(usize, usize)> {
    Some((number(&bytes[..8])?, number(&bytes[8..])?))
}

#[cfg(keruba_xavier)]
fn tuple_list(bytes: &[u8]) -> Option<&[[u8; 16]]> {
    let (entries, tail) = bytes.as_chunks();
    (!entries.is_empty() && tail.is_empty()).then_some(entries)
}

#[cfg(keruba_xavier)]
fn reserve_header(tree: &[u8], free: &mut Ranges) -> Option<()> {
    let start = word(tree, 16)?;
    if start < 40 || !start.is_multiple_of(8) || word(tree, 24)? != 16 {
        return None;
    }
    for entry in tree.get(start..word(tree, 8)?)?.as_chunks().0 {
        let (base, size) = pair(entry)?;
        if (base, size) == (0, 0) {
            return Some(());
        }
        let range = extent(base, size)?;
        if !range.is_empty() {
            free.subtract(&occupied_pages(range))?;
        }
    }
    None
}
