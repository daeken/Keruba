//! Use the same physical allocation order for write admission and writeback.
//! The preview operates on a private bitmap and compact snapshots of the
//! last published maps. It neither accesses a device nor changes that state.
use super::*;
#[cfg(keruba_dynamic_disk)]
extern crate alloc;
#[cfg(keruba_dynamic_disk)]
use self::alloc::vec::Vec;

pub(super) trait Prior {
    fn nodes(&self) -> &[u32];
    fn data_at(&self, logical: u32) -> Option<(u32, bool)>;
    /// Visit each mapped page in ascending logical order.
    fn for_each(&self, visit: impl FnMut(u32, u32) -> Result<(), i32>) -> Result<(), i32>;
}

impl Prior for Map {
    fn nodes(&self) -> &[u32] {
        self.nodes()
    }
    fn data_at(&self, logical: u32) -> Option<(u32, bool)> {
        self.physical(logical)
    }
    fn for_each(&self, visit: impl FnMut(u32, u32) -> Result<(), i32>) -> Result<(), i32> {
        self.visit_data(visit)
    }
}

impl Volume {
    /// Find an inode in the prospective namespace. Clear removals first:
    /// a live replacement can already be using the same number. Working on
    /// a copy avoids rescanning all live inodes for every candidate.
    #[cfg(not(keruba_dynamic_disk))]
    pub(crate) fn preview_inode(
        &self,
        first: u32,
        deleted: impl Iterator<Item = u32>,
        live: impl Iterator<Item = u32>,
    ) -> Result<u32, i32> {
        let eligible = FIRST_INO..=self.inodes;
        if !eligible.contains(&first) {
            return Err(EIO);
        }
        let mut occupied = self.inode_bitmap;
        for ino in deleted {
            if !eligible.contains(&ino) {
                return Err(EIO);
            }
            set_bit(&mut occupied, ino - 1, false);
        }
        for ino in live {
            if ino != ROOT_INO && !eligible.contains(&ino) {
                return Err(EIO);
            }
            set_bit(&mut occupied, ino - 1, true);
        }
        // Mount validation requires every bit below FIRST_INO to be set.
        // The circular bitmap search can wrap without entering that prefix.
        let mut next = first - 1;
        free_search::claim(&mut occupied, self.inodes, &mut next)
            .map(|index| index + 1)
            .ok_or(ENOSPC)
    }

    pub(super) fn assign(
        &self,
        bitmap: &mut AllocationMap,
        ino: u32,
        old: &impl Prior,
        blocks: u64,
        materialize: impl Fn(u32, bool) -> bool,
        map: &mut Map,
    ) -> Result<(), i32> {
        self.assign_pages(
            bitmap,
            ino,
            old,
            blocks,
            0..blocks as u32,
            |logical, prior| materialize(logical, prior == Some(false)).then_some(false),
            map,
        )
    }

    /// Determine which mappings survive before reusing any freed page.
    /// None is a hole, Some(true) is an unwritten reservation and
    /// Some(false) is initialized data. Only `new` may allocate a hole.
    pub(super) fn assign_pages(
        &self,
        bitmap: &mut AllocationMap,
        ino: u32,
        old: &impl Prior,
        blocks: u64,
        new: core::ops::Range<u32>,
        desired: impl Fn(u32, Option<bool>) -> Option<bool>,
        map: &mut Map,
    ) -> Result<(), i32> {
        if blocks > u64::from(MAX_BLOCKS) {
            return Err(EFBIG);
        }
        // Start in the inode's group. The allocator wraps to earlier groups.
        let mut next_free = self.groups.data_hint(ino)?;
        old.for_each(|logical, physical| {
            let was = old.data_at(logical).map(|(_, unwritten)| unwritten);
            if u64::from(logical) >= blocks || desired(logical, was).is_none() {
                set_bit(bitmap, physical, false);
            }
            Ok(())
        })?;
        for &physical in old.nodes() {
            set_bit(bitmap, physical, false);
        }
        let blocks = blocks as u32;
        let mut new = new.start.min(blocks)..new.end.min(blocks);
        let mut assign = |logical, prior: Option<(u32, bool)>| {
            let Some(unwritten) = desired(logical, prior.map(|(_, unwritten)| unwritten)) else {
                return Ok(());
            };
            let physical = match prior {
                Some((block, _)) => block,
                None => allocate(bitmap, self.blocks, &mut next_free)?,
            };
            map.add_mapping(logical, physical, unwritten)
        };
        // Prior visits its mapped pages in logical order. Merge with the
        // requested range so large holes cost no work or storage.
        old.for_each(|logical, _| {
            if logical >= blocks {
                return Ok(());
            }
            while new.start < logical && !new.is_empty() {
                assign(new.next().ok_or(EIO)?, None)?;
            }
            if new.start == logical {
                new.next();
            }
            assign(logical, old.data_at(logical))
        })?;
        for logical in new {
            assign(logical, None)?;
        }
        for index in 0..map.node_count() {
            let prior = old.nodes().get(index).copied();
            let physical = match prior.filter(|&block| !bit_set(bitmap, block)) {
                Some(block) => {
                    set_bit(bitmap, block, true);
                    block
                }
                None => allocate(bitmap, self.blocks, &mut next_free)?,
            };
            map.set_node(index, physical);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Record {
    ino: u32,
    start: u16,
    data_end: u16,
    end: u16,
}

struct Cached<'a> {
    data: &'a [u32],
    nodes: &'a [u32],
}

impl Prior for Cached<'_> {
    fn nodes(&self) -> &[u32] {
        self.nodes
    }
    fn data_at(&self, logical: u32) -> Option<(u32, bool)> {
        // The VFS supplies an explicit initialization decision for every
        // page, including data written over an unwritten preallocation.
        self.data
            .get(logical as usize)
            .copied()
            .filter(|&p| p != 0)
            .map(|p| (p, false))
    }
    fn for_each(&self, mut visit: impl FnMut(u32, u32) -> Result<(), i32>) -> Result<(), i32> {
        for (n, &p) in self.data.iter().enumerate() {
            if p != 0 {
                visit(n as u32, p)?;
            }
        }
        Ok(())
    }
}

/// An optional projection for the bounded resident set. Each record keeps
/// one physical address per logical page, then the extent tree blocks.
/// Unusually long unwritten reservations or empty directory tails can exceed
/// this budget. Those inodes retain the normal staged writeback checks.
pub(crate) struct Placements<const N: usize, const P: usize> {
    #[cfg(not(keruba_dynamic_disk))]
    records: [Record; N],
    #[cfg(not(keruba_dynamic_disk))]
    used: usize,
    #[cfg(not(keruba_dynamic_disk))]
    blocks: [u32; P],
    #[cfg(keruba_dynamic_disk)]
    records: Vec<Record>,
    #[cfg(keruba_dynamic_disk)]
    blocks: Vec<u32>,
}

impl<const N: usize, const P: usize> Placements<N, P> {
    pub(crate) const EMPTY: Self = {
        assert!(P <= u16::MAX as usize);
        Self {
            #[cfg(not(keruba_dynamic_disk))]
            records: [Record {
                ino: 0,
                start: 0,
                data_end: 0,
                end: 0,
            }; N],
            #[cfg(not(keruba_dynamic_disk))]
            used: 0,
            #[cfg(not(keruba_dynamic_disk))]
            blocks: [0; P],
            #[cfg(keruba_dynamic_disk)]
            records: Vec::new(),
            #[cfg(keruba_dynamic_disk)]
            blocks: Vec::new(),
        }
    };

    fn records(&self) -> &[Record] {
        #[cfg(keruba_dynamic_disk)]
        return &self.records;
        #[cfg(not(keruba_dynamic_disk))]
        &self.records[..self.used]
    }

    fn get(&self, ino: u32) -> Result<Cached<'_>, i32> {
        let records = self.records();
        let index = records
            .binary_search_by_key(&ino, |record| record.ino)
            .map_err(|_| EOPNOTSUPP)?;
        let record = records[index];
        Ok(Cached {
            data: &self.blocks[record.start as usize..record.data_end as usize],
            nodes: &self.blocks[record.data_end as usize..record.end as usize],
        })
    }

    /// Seal after recording extents and before using this as a preview source.
    pub(crate) fn seal(&mut self) {
        #[cfg(keruba_dynamic_disk)]
        self.records.sort_unstable_by_key(|record| record.ino);
        #[cfg(not(keruba_dynamic_disk))]
        self.records[..self.used].sort_unstable_by_key(|record| record.ino);
    }

    fn reserve(&mut self, ino: u32, pages: usize, nodes: &[u32]) -> Option<&mut [u32]> {
        let start = self.records().last().map_or(0, |r| r.end as usize);
        let data_end = start.checked_add(pages)?;
        let end = data_end.checked_add(nodes.len())?;
        if end > P {
            return None;
        }
        let record = Record {
            ino,
            start: start as u16,
            data_end: data_end as u16,
            end: end as u16,
        };
        #[cfg(keruba_dynamic_disk)]
        {
            self.records.try_reserve(1).ok()?;
            self.blocks.try_reserve(end - start).ok()?;
            self.records.push(record);
            self.blocks.resize(end, 0);
        }
        #[cfg(not(keruba_dynamic_disk))]
        {
            *self.records.get_mut(self.used)? = record;
            self.used += 1;
        }
        self.blocks[data_end..end].copy_from_slice(nodes);
        Some(&mut self.blocks[start..data_end])
    }

    pub(crate) fn retain(&mut self, old: &Self, ino: u32) {
        if let Ok(old) = old.get(ino)
            && let Some(data) = self.reserve(ino, old.data.len(), old.nodes)
        {
            data.copy_from_slice(old.data);
        }
    }

    pub(crate) fn observe(
        &mut self,
        volume: &Volume,
        dev: &mut dyn Device,
        ino: u32,
        visit: impl FnMut(u32, u32) -> Result<(), i32>,
    ) -> Result<bool, i32> {
        let inode = volume.inode(dev, ino)?;
        let map = volume.map(dev, ino, &inode, inode.metadata()?)?;
        map.initialized_blocks(visit)?;
        let pages = map.end_block() as usize;
        if let Some(data) = self.reserve(ino, pages, map.nodes()) {
            map.visit_data(|logical, physical| {
                data[logical as usize] = physical;
                Ok(())
            })?;
        }
        Ok(map.has_unwritten())
    }

    pub(crate) fn preview<'a>(&'a self, volume: &'a Volume) -> Result<Preview<'a, N, P>, i32> {
        Ok(Preview {
            volume,
            placements: self,
            bitmap: volume.copy_block_bitmap()?,
        })
    }
}

pub(crate) struct Preview<'a, const N: usize, const P: usize> {
    volume: &'a Volume,
    placements: &'a Placements<N, P>,
    bitmap: AllocationMap,
}

impl<const N: usize, const P: usize> Preview<'_, N, P> {
    pub(crate) fn remove(&mut self, ino: u32) -> Result<(), i32> {
        let old = self.placements.get(ino)?;
        for &block in old.data.iter().chain(old.nodes) {
            if block != 0 {
                set_bit(&mut self.bitmap, block, false);
            }
        }
        Ok(())
    }

    pub(crate) fn assign(
        &mut self,
        ino: u32,
        on_disk: bool,
        pages: usize,
        initialized: impl Fn(usize) -> bool,
    ) -> Result<u32, i32> {
        let old = if on_disk {
            self.placements.get(ino)?
        } else {
            Cached {
                data: &[],
                nodes: &[],
            }
        };
        let mut map = Map::new();
        self.volume.assign(
            &mut self.bitmap,
            ino,
            &old,
            pages as u64,
            |logical, _| (logical as usize) < pages && initialized(logical as usize),
            &mut map,
        )?;
        Ok(map.sectors() / (BLOCK_SIZE as u32 / 512))
    }

    pub(crate) fn free(&self) -> u32 {
        count_free(&self.bitmap, self.volume.blocks)
    }
}
