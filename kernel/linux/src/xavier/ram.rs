//! Whole-machine RAM discovery. The fixed boot profile has its own admission
//! policy. This map can be built on the bootstrap stack before an allocator.
use super::{Board, board, inspect_boot, layout, word};
use core::ops::Range;
use layout::{IMAGE, PAGE, RAM};

#[path = "ram_nodes.rs"]
mod nodes;
#[path = "ram_ranges.rs"]
mod ranges;

use nodes::{Banks, Reservations};
use ranges::{Ranges, intersects};

const PA_END: usize = 1 << 40;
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
}

/// Discover RAM for the shared Xavier Image, including the QEMU rehearsal.
/// `image_end` is the end of the linked image, including its BSS and stacks.
/// `dtb_addr` is the physical address corresponding to the provided FDT.
pub fn memory_map(tree: &[u8], image_end: usize, dtb_addr: usize) -> Option<MemoryMap> {
    Some(parse_memory(tree, image_end, dtb_addr)?.3)
}

/// Validate the device, loader and CPU descriptions with the actual bank
/// map. No legacy requirement for a single contiguous 512 MiB boot bank.
pub fn parse_memory(
    tree: &[u8],
    image_end: usize,
    dtb_addr: usize,
) -> Option<(Board, crate::fdt::Boot<'_>, usize, MemoryMap)> {
    let tree = tree.get(..board::length(tree)?)?;
    let (board, boot, cpus) = inspect_boot(tree, false)?;
    layout::dtb_range(dtb_addr, tree.len()).ok()?;
    if image_end <= IMAGE.start || image_end > LOW_SHARED.start || !dtb_addr.is_multiple_of(8) {
        return None;
    }
    let image = occupied_pages(IMAGE.start..image_end);
    let dtb = occupied_pages(extent(dtb_addr, tree.len())?);
    if boot.initrd_start >= boot.initrd_end || boot.initrd_end > PA_END {
        return None;
    }
    let initrd = occupied_pages(boot.initrd_start..boot.initrd_end);
    let prefix = RAM.start..IMAGE.start;
    let used = [prefix, image, LOW_SHARED, dtb, initrd];

    let mut banks = Banks::default();
    board::inspect(tree, &mut banks)?;
    let mut free = banks.into_pages();
    let total_bytes = free.bytes();
    for (index, range) in used.iter().enumerate() {
        if !free.contains(range)
            || used[..index]
                .iter()
                .any(|previous| intersects(previous, range))
        {
            return None;
        }
    }
    // Do not let a fixed device reservation be obscured by an
    // overlapping Image, shared alias store, FDT or initrd. The prefix
    // before the Image belongs to the loader and is never mapped.
    let mut reservations = Reservations::new(&mut free);
    board::inspect(tree, &mut reservations)?;
    for range in &used[1..] {
        if !reservations.free.contains(range) {
            return None;
        }
    }
    for range in &used {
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

fn number(bytes: &[u8]) -> Option<usize> {
    usize::try_from(u64::from_be_bytes(bytes.try_into().ok()?)).ok()
}

fn pair(bytes: &[u8; 16]) -> Option<(usize, usize)> {
    Some((number(&bytes[..8])?, number(&bytes[8..])?))
}

fn tuple_list(bytes: &[u8]) -> Option<&[[u8; 16]]> {
    let (entries, tail) = bytes.as_chunks();
    (!entries.is_empty() && tail.is_empty()).then_some(entries)
}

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
