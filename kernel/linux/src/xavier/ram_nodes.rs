use super::{
    PA_END, PAGE, POOL, Ranges, board::Visitor, extent, number, occupied_pages, pair, tuple_list,
};
use core::ops::Range;

const MAX_NODES: usize = 64;
const MAX_DEPTH: usize = 64;
const MAX_DYNAMIC: usize = 16;
const TWO: &[u8] = &2u32.to_be_bytes();

fn set<'a>(field: &mut Option<&'a [u8]>, value: &'a [u8]) -> Option<()> {
    field.replace(value).is_none().then_some(())
}

fn enabled(status: Option<&[u8]>) -> Option<bool> {
    match status {
        None | Some(b"ok\0" | b"okay\0") => Some(true),
        Some(b"disabled\0" | b"reserved\0" | b"fail\0") => Some(false),
        Some(value) => {
            let reason = value.strip_prefix(b"fail-")?.strip_suffix(b"\0")?;
            (!reason.is_empty() && !reason.contains(&0)).then_some(false)
        }
    }
}

struct Names<'a> {
    entries: [&'a [u8]; MAX_NODES],
    len: usize,
}

impl Default for Names<'_> {
    fn default() -> Self {
        Self {
            entries: [&[]; MAX_NODES],
            len: 0,
        }
    }
}

impl<'a> Names<'a> {
    fn record(&mut self, name: &'a [u8]) -> Option<()> {
        if self.entries[..self.len].contains(&name) {
            return None;
        }
        *self.entries.get_mut(self.len)? = name;
        self.len += 1;
        Some(())
    }
}

#[derive(Default)]
struct BankNode<'a> {
    name: &'a [u8],
    status: Option<&'a [u8]>,
    kind: Option<&'a [u8]>,
    reg: Option<&'a [u8]>,
    restricted: bool,
}

pub(super) struct Banks<'a> {
    banks: Ranges,
    names: Names<'a>,
    pending: Option<(usize, BankNode<'a>)>,
    active: [bool; MAX_DEPTH + 1],
}

impl Default for Banks<'_> {
    fn default() -> Self {
        let mut active = [false; MAX_DEPTH + 1];
        active[0] = true;
        Self {
            banks: Ranges::default(),
            names: Names::default(),
            pending: None,
            active,
        }
    }
}

impl Banks<'_> {
    pub(super) fn into_pages(mut self) -> Ranges {
        self.banks.keep_whole_pages();
        self.banks
    }

    fn complete_node(&mut self) -> Option<()> {
        let Some((depth, node)) = self.pending.take() else {
            return Some(());
        };
        let is_memory = node.kind == Some(b"memory\0");
        let memory_path = node.name == b"memory" || node.name.starts_with(b"memory@");
        let chosen = depth == 2 && node.name == b"chosen";
        let status = enabled(node.status);
        let relevant = is_memory || (depth == 2 && memory_path) || chosen || depth == 1;
        let active = if relevant {
            status?
        } else {
            status.unwrap_or(false)
        };
        self.active[depth] = self.active[depth - 1] && active;
        if depth == 1 || chosen {
            return (self.active[depth] && !node.restricted).then_some(());
        }
        if !self.active[depth] {
            return Some(());
        }
        if (depth == 2 && memory_path && !is_memory) || (depth != 2 && is_memory) {
            // A nested memory bank would require bus address translation.
            return None;
        }
        if is_memory {
            if node.restricted {
                return None;
            }
            self.names.record(node.name)?;
            for entry in tuple_list(node.reg?)? {
                let (base, size) = pair(entry)?;
                self.banks.add_bank(extent(base, size)?)?;
            }
        }
        Some(())
    }
}

impl<'a> Visitor<'a> for Banks<'a> {
    fn begin(&mut self, depth: usize, name: &'a [u8]) -> Option<()> {
        if depth > MAX_DEPTH || (depth > 1 && (name.is_empty() || name.contains(&b'/'))) {
            return None;
        }
        self.complete_node()?;
        self.pending = Some((
            depth,
            BankNode {
                name,
                ..BankNode::default()
            },
        ));
        Some(())
    }

    fn property(&mut self, depth: usize, name: &[u8], data: &'a [u8]) -> Option<()> {
        let (_, node) = self.pending.as_mut()?;
        match name {
            b"status" => set(&mut node.status, data),
            b"device_type" => set(&mut node.kind, data),
            b"reg" if depth == 2 => set(&mut node.reg, data),
            b"linux,usable-memory"
            | b"usable-memory"
            | b"linux,usable-memory-range"
            | b"linux,elfcorehdr" => {
                node.restricted = true;
                Some(())
            }
            _ => Some(()),
        }
    }

    fn end(&mut self, _depth: usize) -> Option<()> {
        self.complete_node()
    }
}

#[derive(Default)]
struct ReservedBus<'a> {
    address_cells: Option<&'a [u8]>,
    size_cells: Option<&'a [u8]>,
    ranges: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
}

impl ReservedBus<'_> {
    fn active(&self) -> Option<bool> {
        let active = enabled(self.status)?;
        if active
            && (self.address_cells? != TWO || self.size_cells? != TWO || !self.ranges?.is_empty())
        {
            return None;
        }
        Some(active)
    }
}

#[derive(Default)]
struct Reservation<'a> {
    reg: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    size: Option<&'a [u8]>,
    alignment: Option<&'a [u8]>,
    alloc_ranges: Option<&'a [u8]>,
    no_map: Option<&'a [u8]>,
    reusable: Option<&'a [u8]>,
}

#[derive(Clone, Copy)]
struct Dynamic<'a> {
    size: usize,
    alignment: usize,
    windows: Option<&'a [[u8; 16]]>,
}

impl<'a> Dynamic<'a> {
    fn new(node: Reservation<'a>) -> Option<Self> {
        let size = number(node.size?)?;
        let alignment = match node.alignment {
            Some(raw) => number(raw)?,
            None => PAGE,
        };
        if size == 0 || size > PA_END || !alignment.is_power_of_two() || alignment > PA_END {
            return None;
        }
        let windows = if let Some(raw) = node.alloc_ranges {
            let windows = tuple_list(raw)?;
            for window in windows {
                let (base, size) = pair(window)?;
                if extent(base, size)?.is_empty() {
                    return None;
                }
            }
            Some(windows)
        } else {
            None
        };
        Some(Self {
            size,
            alignment: alignment.max(PAGE),
            windows,
        })
    }

    fn candidate(&self, free: Range<usize>) -> Option<usize> {
        if free.is_empty() {
            return None;
        }
        let fits = |window: Range<usize>| {
            let start = free
                .start
                .max(window.start)
                .checked_next_multiple_of(self.alignment)?;
            let end = start.checked_add(self.size)?;
            (end <= window.end && end.next_multiple_of(PAGE) <= free.end).then_some(start)
        };
        match self.windows {
            None => fits(0..PA_END),
            Some(windows) => windows
                .iter()
                .filter_map(|window| {
                    let (base, size) = pair(window)?;
                    fits(extent(base, size)?)
                })
                .min(),
        }
    }

    fn place(&self, free: &mut Ranges) -> Option<()> {
        let start = free.as_slice().iter().find_map(|range| {
            self.candidate(range.start..range.end.min(POOL.start))
                .or_else(|| self.candidate(range.start.max(POOL.end)..range.end))
        })?;
        free.subtract(&occupied_pages(extent(start, self.size)?))
    }
}

pub(super) struct Reservations<'a, 'map> {
    free: &'map mut Ranges,
    bus: Option<ReservedBus<'a>>,
    active_bus: bool,
    seen_bus: bool,
    node: Reservation<'a>,
    names: Names<'a>,
    dynamic: [Option<Dynamic<'a>>; MAX_DYNAMIC],
    dynamic_count: usize,
}

impl<'a, 'map> Reservations<'a, 'map> {
    pub(super) fn new(free: &'map mut Ranges) -> Self {
        Self {
            free,
            bus: None,
            active_bus: false,
            seen_bus: false,
            node: Reservation::default(),
            names: Names::default(),
            dynamic: [None; MAX_DYNAMIC],
            dynamic_count: 0,
        }
    }

    fn record(&mut self) -> Option<()> {
        let node = core::mem::take(&mut self.node);
        if !enabled(node.status)? {
            return Some(());
        }
        if node.no_map.is_some_and(|value| !value.is_empty())
            || node.reusable.is_some_and(|value| !value.is_empty())
            || (node.no_map.is_some() && node.reusable.is_some())
        {
            return None;
        }
        // Some firmware emits a zero-sized placeholder for an empty fixed
        // carveout. A reg property takes precedence over dynamic properties.
        if let Some(reg) = node.reg {
            for entry in tuple_list(reg)? {
                let (base, size) = pair(entry)?;
                let range = extent(base, size)?;
                if !range.is_empty() {
                    self.free.subtract(&occupied_pages(range))?;
                }
            }
        } else {
            *self.dynamic.get_mut(self.dynamic_count)? = Some(Dynamic::new(node)?);
            self.dynamic_count += 1;
        }
        Some(())
    }

    pub(super) fn place_dynamic(self) -> Option<()> {
        // Visit dynamic requests in FDT order, lowest fitting address first.
        // Static reservations anywhere in the tree have already been applied.
        for request in self.dynamic.into_iter().flatten() {
            request.place(self.free)?;
        }
        Some(())
    }
}

impl<'a> Visitor<'a> for Reservations<'a, '_> {
    fn begin(&mut self, depth: usize, name: &'a [u8]) -> Option<()> {
        if depth == 2 && name == b"reserved-memory" {
            if self.seen_bus {
                return None;
            }
            self.seen_bus = true;
            self.bus = Some(ReservedBus::default());
        } else if depth == 2 && name.starts_with(b"reserved-memory@") {
            return None;
        } else if depth == 3
            && let Some(bus) = &self.bus
        {
            self.active_bus = bus.active()?;
            if self.active_bus {
                self.names.record(name)?;
                self.node = Reservation::default();
            }
        } else if depth == 4 && self.active_bus && enabled(self.node.status)? {
            return None;
        }
        Some(())
    }

    fn property(&mut self, depth: usize, name: &[u8], data: &'a [u8]) -> Option<()> {
        if depth == 2
            && let Some(bus) = &mut self.bus
        {
            match name {
                b"#address-cells" => set(&mut bus.address_cells, data),
                b"#size-cells" => set(&mut bus.size_cells, data),
                b"ranges" => set(&mut bus.ranges, data),
                b"status" => set(&mut bus.status, data),
                _ => Some(()),
            }
        } else if depth == 3 && self.active_bus {
            match name {
                b"reg" => set(&mut self.node.reg, data),
                b"status" => set(&mut self.node.status, data),
                b"size" => set(&mut self.node.size, data),
                b"alignment" => set(&mut self.node.alignment, data),
                b"alloc-ranges" => set(&mut self.node.alloc_ranges, data),
                b"no-map" => set(&mut self.node.no_map, data),
                b"reusable" => set(&mut self.node.reusable, data),
                _ => Some(()),
            }
        } else {
            Some(())
        }
    }

    fn end(&mut self, depth: usize) -> Option<()> {
        if depth == 3 && self.active_bus {
            self.record()?;
            self.active_bus = false;
        } else if depth == 2
            && let Some(bus) = self.bus.take()
        {
            bus.active()?;
        }
        Some(())
    }
}
