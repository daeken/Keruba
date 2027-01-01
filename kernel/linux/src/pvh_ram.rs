//! Discover physical pages from the Xen HVM start-info v1 E820 list.

use super::{MAGIC, MAX_CMDLINE, PAGE, RAM_END, Result};
use core::{fmt, ops::Range};

#[allow(dead_code)]
#[path = "xavier/ram_ranges.rs"]
mod ranges;
use ranges::Ranges;

const HEADER_BYTES: usize = 56;
const MAP_ENTRY_BYTES: usize = 24;
const MODULE_BYTES: usize = 32;
const MAX_MAP_ENTRIES: usize = 128;
const MAX_MODULES: usize = 128;
const MAX_INHERITED: usize = 64;
const MAX_EVENTS: usize = 2 * (MAX_MAP_ENTRIES + 2 * MAX_MODULES + MAX_INHERITED + 6);
const PHYSICAL_END: usize = 1 << 40;
const LEGACY_END: usize = 1 << 20;
const RSDP_BYTES: usize = 36;

/// Page-aligned physical RAM after subtracting firmware and inherited areas.
#[derive(Debug, Eq, PartialEq)]
pub struct MemoryMap {
    free: Ranges,
    total_bytes: usize,
}

impl MemoryMap {
    /// Ascending, disjoint, nonempty ranges of usable physical pages.
    pub fn ranges(&self) -> &[Range<usize>] {
        self.free.as_slice()
    }

    /// Whole pages advertised as E820 RAM, including overridden pages.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn usable_bytes(&self) -> usize {
        self.free.bytes()
    }

    /// Reserved pages within advertised RAM. Banks absent from E820 RAM
    /// do not contribute to this count.
    pub fn reserved_bytes(&self) -> usize {
        self.total_bytes - self.usable_bytes()
    }

    /// Set aside an aligned range wholly within one usable bank.
    /// Failure leaves the map untouched.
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

impl fmt::Display for MemoryMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let usable = self.usable_bytes();
        write!(
            f,
            "total_bytes={} usable_bytes={} reserved_bytes={} banks={}",
            self.total_bytes,
            usable,
            self.total_bytes - usable,
            self.ranges().len()
        )
    }
}

/// Read PVH RAM and payload descriptors within the temporary boot map.
/// The physical ranges they describe may extend above that map. The caller
/// supplies the physical kernel image, active arenas, and device apertures
/// in inherited. ACPI reclaim and NVS entries remain reserved.
pub fn memory_map(
    base: usize,
    byte: impl Fn(usize) -> u8,
    inherited: &[Range<usize>],
) -> Result<MemoryMap> {
    let header = boot_span(base, HEADER_BYTES)?;
    let reader = Reader(byte);
    if reader.field(base, 4)? != MAGIC as usize || reader.field(base + 4, 4)? != 1 {
        return Err("PVH header");
    }

    let mut inventory = Inventory::new();
    inventory.reserve(0..LEGACY_END)?;
    inventory.reserve(header)?;

    let count = reader.field(base + 48, 4)?;
    if !(1..=MAX_MAP_ENTRIES).contains(&count) {
        return Err("PVH RAM map");
    }
    let mmap = boot_span(reader.field(base + 40, 8)?, count * MAP_ENTRY_BYTES)?;
    for entry in mmap.clone().step_by(MAP_ENTRY_BYTES) {
        let physical = extent(reader.field(entry, 8)?, reader.field(entry + 8, 8)?)?;
        if reader.field(entry + 16, 4)? == 1 {
            inventory.ram(physical)?;
        } else {
            inventory.reserve(physical)?;
        }
    }
    inventory.reserve(mmap)?;

    reader.modules(base, &mut inventory)?;
    if let Some(cmdline) = reader.command_line(reader.field(base + 24, 8)?)? {
        inventory.reserve(cmdline)?;
    }
    let rsdp = reader.field(base + 32, 8)?;
    if rsdp != 0 {
        inventory.reserve(extent(rsdp, RSDP_BYTES)?)?;
    }

    if inherited.len() > MAX_INHERITED {
        return Err("PVH inherited ranges");
    }
    for range in inherited {
        inventory.reserve(range.clone())?;
    }
    inventory.normalize()
}

fn extent(start: usize, length: usize) -> Result<Range<usize>> {
    let end = start.checked_add(length).ok_or("PVH physical extent")?;
    Ok(start..end)
}

fn boot_span(start: usize, length: usize) -> Result<Range<usize>> {
    let range = extent(start, length)?;
    if start == 0 || range.end > RAM_END {
        return Err("PVH pointer");
    }
    Ok(range)
}

struct Reader<F>(F);

impl<F: Fn(usize) -> u8> Reader<F> {
    fn field(&self, start: usize, length: usize) -> Result<usize> {
        let range = boot_span(start, length)?;
        let mut value = [0u8; 8];
        for (target, address) in value.iter_mut().zip(range) {
            *target = (self.0)(address);
        }
        usize::try_from(u64::from_le_bytes(value)).map_err(|_| "PVH field width")
    }

    fn command_line(&self, start: usize) -> Result<Option<Range<usize>>> {
        if start == 0 {
            return Ok(None);
        }
        boot_span(start, 1)?;
        let end = start + (MAX_CMDLINE + 1).min(RAM_END - start);
        for address in start..end {
            if (self.0)(address) == 0 {
                return Ok(Some(start..address + 1));
            }
        }
        Err("PVH command line")
    }

    fn modules(&self, base: usize, inventory: &mut Inventory) -> Result<()> {
        let count = self.field(base + 12, 4)?;
        if count == 0 {
            return Ok(());
        }
        if count > MAX_MODULES {
            return Err("PVH modules");
        }
        let table = boot_span(self.field(base + 16, 8)?, count * MODULE_BYTES)?;
        for descriptor in table.clone().step_by(MODULE_BYTES) {
            let payload = extent(self.field(descriptor, 8)?, self.field(descriptor + 8, 8)?)?;
            if payload.is_empty() {
                return Err("PVH module extent");
            }
            inventory.reserve(payload)?;
            if let Some(cmdline) = self.command_line(self.field(descriptor + 16, 8)?)? {
                inventory.reserve(cmdline)?;
            }
        }
        inventory.reserve(table)
    }
}

#[derive(Clone, Copy)]
struct Event {
    at: usize,
    ram: i16,
    reserved: i16,
}

impl Event {
    const EMPTY: Self = Self {
        at: 0,
        ram: 0,
        reserved: 0,
    };
}

struct Inventory {
    events: [Event; MAX_EVENTS],
    len: usize,
}

impl Inventory {
    fn new() -> Self {
        Self {
            events: [Event::EMPTY; MAX_EVENTS],
            len: 0,
        }
    }

    fn add(&mut self, range: Range<usize>, ram: i16, reserved: i16) -> Result<()> {
        let entries = self
            .events
            .get_mut(self.len..self.len + 2)
            .ok_or("PVH RAM events")?;
        entries[0] = Event {
            at: range.start,
            ram,
            reserved,
        };
        entries[1] = Event {
            at: range.end,
            ram: -ram,
            reserved: -reserved,
        };
        self.len += 2;
        Ok(())
    }

    fn ram(&mut self, range: Range<usize>) -> Result<()> {
        if range.is_empty() {
            return Ok(());
        }
        if range.end > PHYSICAL_END {
            return Err("PVH RAM extent");
        }
        self.add(range, 1, 0)
    }

    fn reserve(&mut self, range: Range<usize>) -> Result<()> {
        if range.start > range.end {
            return Err("PVH reservation extent");
        }
        let start = range.start.min(PHYSICAL_END);
        let end = range.end.min(PHYSICAL_END);
        if start == end {
            return Ok(());
        }
        self.add(start / PAGE * PAGE..end.next_multiple_of(PAGE), 0, 1)
    }

    fn normalize(mut self) -> Result<MemoryMap> {
        let events = &mut self.events[..self.len];
        events.sort_unstable_by_key(|event| event.at);
        let (mut ram, mut reserved) = (0, 0);
        let (mut bank_start, mut free_start) = (None, None);
        let mut total_bytes = 0;
        let mut free = Ranges::default();
        // Combine coincident boundaries before changing state. Adjacent
        // byte ranges can together describe a whole usable page.
        for group in events.chunk_by(|left, right| left.at == right.at) {
            let at = group[0].at;
            for event in group {
                ram += event.ram;
                reserved += event.reserved;
            }

            if ram > 0 {
                bank_start.get_or_insert(at);
            } else if let Some(start) = bank_start.take() {
                total_bytes += whole_pages(start..at).len();
            }

            if ram > 0 && reserved == 0 {
                free_start.get_or_insert(at);
            } else if let Some(start) = free_start.take() {
                let whole = whole_pages(start..at);
                if !whole.is_empty() {
                    free.add_bank(whole).ok_or("PVH RAM banks")?;
                }
            }
        }
        if free.as_slice().is_empty() {
            return Err("PVH no usable RAM");
        }
        Ok(MemoryMap { free, total_bytes })
    }
}

fn whole_pages(range: Range<usize>) -> Range<usize> {
    range.start.next_multiple_of(PAGE)..range.end / PAGE * PAGE
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIGH: usize = 1 << 32;
    const LOW: usize = 1 << 20;

    struct BootImage {
        base: usize,
        bytes: [u8; 12 * PAGE],
    }

    impl BootImage {
        fn new(base: usize) -> Self {
            Self {
                base,
                bytes: [0; 12 * PAGE],
            }
        }

        fn put(&mut self, address: usize, bytes: &[u8]) {
            let offset = address - self.base;
            self.bytes[offset..offset + bytes.len()].copy_from_slice(bytes);
        }

        fn word(&mut self, address: usize, value: u32) {
            self.put(address, &value.to_le_bytes());
        }

        fn wide(&mut self, address: usize, value: usize) {
            self.put(address, &(value as u64).to_le_bytes());
        }

        fn header(&mut self, header: usize, table: usize, count: usize) {
            self.word(header, MAGIC);
            self.word(header + 4, 1);
            self.wide(header + 40, table);
            self.word(header + 48, count as u32);
        }

        fn entry(&mut self, table: usize, index: usize, start: usize, len: usize, kind: u32) {
            let entry = table + index * MAP_ENTRY_BYTES;
            self.wide(entry, start);
            self.wide(entry + 8, len);
            self.word(entry + 16, kind);
        }

        fn module(&mut self, table: usize, index: usize, start: usize, len: usize, args: usize) {
            let entry = table + index * MODULE_BYTES;
            self.wide(entry, start);
            self.wide(entry + 8, len);
            self.wide(entry + 16, args);
        }

        fn map(&self, header: usize, inherited: &[Range<usize>]) -> Result<MemoryMap> {
            memory_map(header, |address| self.bytes[address - self.base], inherited)
        }
    }

    #[test]
    fn normalizes_unsorted_overlapping_banks_and_keeps_high_holes() {
        let mut image = BootImage::new(0x2000);
        let header = image.base + 3;
        let table = image.base + PAGE + 1;
        let entries = [
            (HIGH + 10 * PAGE, 2 * PAGE, 1),
            (LOW + 0x6_800, 0x5_800, 1),
            (0, 0x9fc00, 1),
            (LOW + 0x2_fff, 4, 3),
            (LOW + 0x8_000, PAGE, 4),
            (HIGH + 5 * PAGE + 1, 1, 9),
            (HIGH + 1, 7 * PAGE + 16, 1),
            (LOW, 0x6_800, 1),
            (LOW + 0xb_000, 0x4_000, 1),
            (0xfec0_0000, PAGE, 2),
            (PHYSICAL_END + PAGE, PAGE, 2),
        ];
        image.header(header, table, entries.len());
        for (index, (first, len, kind)) in entries.into_iter().enumerate() {
            image.entry(table, index, first, len, kind);
        }
        let inherited = [
            LOW..LOW + PAGE + 1,
            LOW + 10 * PAGE..LOW + 10 * PAGE + 64,
            HIGH + 10 * PAGE..HIGH + 11 * PAGE,
        ];
        let mut map = image.map(header, &inherited).unwrap();
        assert_eq!(
            map.ranges(),
            &[
                LOW + 4 * PAGE..LOW + 8 * PAGE,
                LOW + 9 * PAGE..LOW + 10 * PAGE,
                LOW + 11 * PAGE..LOW + 15 * PAGE,
                HIGH + PAGE..HIGH + 5 * PAGE,
                HIGH + 6 * PAGE..HIGH + 7 * PAGE,
                HIGH + 11 * PAGE..HIGH + 12 * PAGE,
            ],
        );
        assert_eq!(map.total_bytes(), 0x9f000 + 23 * PAGE);
        assert_eq!(map.usable_bytes(), 15 * PAGE);
        assert_eq!(map.reserved_bytes(), 0x9f000 + 8 * PAGE);
        assert_eq!(map.reserve(HIGH + PAGE + 1..HIGH + 2 * PAGE), None);
        assert_eq!(map.reserve(HIGH + 4 * PAGE..HIGH + 7 * PAGE), None);
        assert_eq!(map.reserve(HIGH + 2 * PAGE..HIGH + 4 * PAGE), Some(()));
        assert_eq!(map.usable_bytes(), 13 * PAGE);
        assert_eq!(
            &map.ranges()[3..5],
            &[
                HIGH + PAGE..HIGH + 2 * PAGE,
                HIGH + 4 * PAGE..HIGH + 5 * PAGE
            ],
        );
    }

    #[test]
    fn retains_boot_header_tables_strings_acpi_pointer_and_modules() {
        let mut image = BootImage::new(LOW);
        let header = LOW + PAGE - 12;
        let table = LOW + 3 * PAGE + 5;
        let modules = LOW + 5 * PAGE - 17;
        let cmd = LOW + 7 * PAGE - 4;
        let module_cmd = LOW + 9 * PAGE - 1;
        let rsdp = LOW + 11 * PAGE - 20;
        image.header(header, table, 2);
        image.word(header + 12, 2);
        image.wide(header + 16, modules);
        image.wide(header + 24, cmd);
        image.wide(header + 32, rsdp);
        image.put(cmd, b"rdinit=/init\0");
        image.put(module_cmd, b"module\0");
        image.entry(table, 0, LOW, 14 * PAGE, 1);
        image.entry(table, 1, HIGH, 8 * PAGE, 1);
        image.module(modules, 0, HIGH + PAGE + 7, PAGE - 4, module_cmd);
        image.module(modules, 1, LOW + 13 * PAGE, PAGE, 0);

        let map = image.map(header, &[]).unwrap();
        assert_eq!(
            map.ranges(),
            &[
                LOW + 2 * PAGE..LOW + 3 * PAGE,
                LOW + 12 * PAGE..LOW + 13 * PAGE,
                HIGH..HIGH + PAGE,
                HIGH + 3 * PAGE..HIGH + 8 * PAGE,
            ],
        );
        assert_eq!(map.total_bytes(), 22 * PAGE);
        assert_eq!(map.usable_bytes(), 8 * PAGE);
    }

    #[test]
    fn rejects_malformed_headers_tables_and_extents() {
        assert!(memory_map(RAM_END - HEADER_BYTES + 1, |_| unreachable!(), &[]).is_err());
        assert!(memory_map(usize::MAX, |_| unreachable!(), &[]).is_err());

        let mut image = BootImage::new(0x2000);
        let header = image.base;
        let table = image.base + 2 * PAGE;
        image.header(header, table, 1);
        image.entry(table, 0, LOW, 2 * PAGE, 1);
        assert!(image.map(header, &[]).is_ok());

        image.word(header + 4, 0);
        assert_eq!(image.map(header, &[]), Err("PVH header"));
        image.word(header + 4, 1);
        image.word(header + 48, (MAX_MAP_ENTRIES + 1) as u32);
        assert_eq!(image.map(header, &[]), Err("PVH RAM map"));
        image.word(header + 48, 1);
        image.wide(header + 40, RAM_END - MAP_ENTRY_BYTES + 1);
        assert_eq!(image.map(header, &[]), Err("PVH pointer"));
        image.wide(header + 40, table);

        image.entry(table, 0, usize::MAX - PAGE + 1, PAGE, 2);
        assert_eq!(image.map(header, &[]), Err("PVH physical extent"));
        image.entry(table, 0, PHYSICAL_END - PAGE, 2 * PAGE, 1);
        assert_eq!(image.map(header, &[]), Err("PVH RAM extent"));
        image.entry(table, 0, LOW, 2 * PAGE, 1);
        assert_eq!(
            image.map(
                header,
                &[Range {
                    start: LOW + 1,
                    end: LOW
                }]
            ),
            Err("PVH reservation extent"),
        );

        image.wide(header + 24, RAM_END);
        assert_eq!(image.map(header, &[]), Err("PVH pointer"));
        let cmd = image.base + 4 * PAGE;
        image.wide(header + 24, cmd);
        image.put(cmd, &[b'x'; MAX_CMDLINE + 1]);
        assert_eq!(image.map(header, &[]), Err("PVH command line"));
        image.wide(header + 24, 0);

        image.word(header + 12, (MAX_MODULES + 1) as u32);
        assert_eq!(image.map(header, &[]), Err("PVH modules"));
        image.word(header + 12, 1);
        image.wide(header + 16, RAM_END - MODULE_BYTES + 1);
        assert_eq!(image.map(header, &[]), Err("PVH pointer"));
        let modules = image.base + 8 * PAGE;
        image.wide(header + 16, modules);
        assert_eq!(image.map(header, &[]), Err("PVH module extent"));
    }

    #[test]
    fn only_normalized_banks_count_toward_capacity() {
        let mut image = BootImage::new(0x2000);
        let header = image.base;
        let table = image.base + PAGE;
        let capacity = ranges::MAX_RANGES;
        image.header(header, table, capacity + 1);
        for index in 0..=capacity {
            image.entry(table, index, HIGH + index * 4 * PAGE, 3 * PAGE, 1);
        }
        assert_eq!(image.map(header, &[]), Err("PVH RAM banks"));
        image.entry(table, capacity + 1, HIGH, (capacity + 1) * 4 * PAGE, 1);
        image.word(header + 48, (capacity + 2) as u32);
        assert_eq!(
            image.map(header, &[]).unwrap().ranges(),
            &[HIGH..HIGH + (capacity + 1) * 4 * PAGE],
        );

        image.word(header + 48, capacity as u32);
        let mut map = image.map(header, &[]).unwrap();
        assert_eq!(map.ranges().len(), capacity);
        let middle = HIGH + PAGE..HIGH + 2 * PAGE;
        assert_eq!(map.reserve(middle.clone()), None);
        assert_eq!(map, image.map(header, &[]).unwrap());
        let last = HIGH + (capacity - 1) * 4 * PAGE;
        assert_eq!(map.reserve(last..last + 3 * PAGE), Some(()));
        assert_eq!(map.reserve(middle), Some(()));
        assert_eq!(map.ranges().len(), capacity);
    }
}
