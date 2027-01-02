//! Sparse 4 KiB GV11B render VM tables for pinned coherent system DMA.
//! The caller owns the page pins, VA policy and GPU serialization. Before
//! making any change, quiesce every engine that can use the root. Publish
//! table stores with the architectural DMA ordering, invalidate the GPU TLB
//! for this VM, and wait for completion before resuming, releasing unmapped
//! data backing, or recycling detached table pages. On uncertain completion
//! keep all backing and retain ownership. VA allocation guards do not
//! restrict what a GPU job can access through already present mappings.
//!
//! GV11B DMA width and system kinds, and the v2 table/PTE formats:
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/gv100.c#L47-L57
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/gm200.c#L25-L66
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c#L180-L280
//! https://github.com/torvalds/linux/blob/4282ca8931bb8199f569bb2bb46752b22b6b31f4/drivers/gpu/drm/nouveau/nvkm/subdev/mmu/vmmgp100.c#L407-L497
//! The R32 HAL's high PA fields corroborate the packed u64 representation:
//! https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gp10b/mm_gp10b.c#L107-L247
//! Mesa NIL selects GENERIC_16BX2 for ordinary uncompressed Volta color:
//! https://chromium.googlesource.com/external/gitlab.freedesktop.org/mesa/mesa/+/157fa86f6d5def2bec5c91f33be70c138250ab7f/src/nouveau/nil/image.rs#880
//! https://github.com/NVIDIA/open-gpu-doc/blob/master/manuals/volta/gv100/dev_mmu.ref.txt

pub const PAGE_BYTES: usize = 4096;
pub const VA_END: u64 = 1 << 40;
pub const DMA_END: u64 = 1 << 38;
const PAGE_MASK: u64 = PAGE_BYTES as u64 - 1;
const ENTRIES: usize = PAGE_BYTES / size_of::<u64>();
const DIRECTORY_SHIFTS: [u32; 4] = [47, 38, 29, 21];
const LEVELS: usize = DIRECTORY_SHIFTS.len();
// Bit 3 on an invalid leaf means sparse. On a valid leaf it bypasses L2.
// See mm_gp10b.c, __update_pte, lines 220-246.
const VOLATILE: u64 = 1 << 3;
const SPARSE: u64 = 1 << 3;
const SYSMEM_COHERENT: u64 = 2 << 1;
const COHERENT: u64 = SYSMEM_COHERENT | VOLATILE;
const VALID: u64 = 1;
const READ_ONLY: u64 = 1 << 6;
const KIND_SHIFT: u32 = 56;
const DMA_ADDRESS_MASK: u64 = (DMA_END - 1) & !PAGE_MASK;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Kind(u8);

impl Kind {
    pub const PITCH: Self = Self(0x00);
    pub const BLOCK_LINEAR: Self = Self(0xfe);

    /// GV11B uses GM200's kind table. Accept only entries that map to
    /// themselves, preserving hardware-native uncompressed layouts.
    pub const fn uncompressed(value: u8) -> Option<Self> {
        match value {
            0x00
            | 0x01
            | 0x11
            | 0x26..=0x2b
            | 0x46
            | 0x7b
            | 0x8b..=0x8e
            | 0xa7..=0xaa
            | 0xc3
            | 0xfd
            | 0xfe => Some(Self(value)),
            _ => None,
        }
    }

    /// R32 direct mappings of linear NvMap memory can also carry the
    /// Volta SMSKED_MESSAGE and SMHOST_MESSAGE PTE kinds. Keep these
    /// separate from the image formats accepted by the DRM interface.
    /// https://github.com/NVIDIA/open-gpu-doc/blob/9fdf5c4062007929d9f4e6cbad9c9771fe61b880/manuals/volta/gv100/dev_mmu.ref.txt#L266-L267
    pub const fn tegra_direct(value: u8) -> Option<Self> {
        match value {
            0 | 0xca | 0xcb => Some(Self(value)),
            _ => None,
        }
    }

    pub const fn word(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    ReadOnly,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hole {
    /// Invalid with no sparse semantics. Access faults.
    Fault,
    /// Hardware sparse 4 KiB PTE, valid clear and VOL set.
    Sparse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    Hole(Hole),
    Mapped {
        dma: u64,
        kind: Kind,
        access: Access,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    PoolSize,
    PoolAlias,
    DmaAddress,
    TableAlias,
    VirtualRange,
    Occupied,
    Missing,
    Exhausted,
}

/// One v2 page-table page. The slice is CPU-contiguous, but each page has
/// its own caller-supplied DMA address. Keep all pages pinned and stable.
#[repr(C, align(4096))]
pub struct TablePage([u64; ENTRIES]);

impl TablePage {
    pub const ZERO: Self = Self([0; ENTRIES]);
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Free,
    Live,
    Retired,
}

/// CPU-only metadata for one table pool page. Keep this off stack for
/// large pools. The sorted lookup column and per-page columns are distinct.
#[derive(Clone, Copy)]
pub struct Slot {
    dma_order: usize,
    state: State,
    present: u16,
}

impl Slot {
    pub const EMPTY: Self = Self {
        dma_order: 0,
        state: State::Free,
        present: 0,
    };
}

struct PagePool<'a> {
    root: &'a mut TablePage,
    rest: &'a mut [TablePage],
}

impl core::ops::Index<usize> for PagePool<'_> {
    type Output = TablePage;

    fn index(&self, i: usize) -> &TablePage {
        if i == 0 { self.root } else { &self.rest[i - 1] }
    }
}

impl core::ops::IndexMut<usize> for PagePool<'_> {
    fn index_mut(&mut self, i: usize) -> &mut TablePage {
        if i == 0 {
            self.root
        } else {
            &mut self.rest[i - 1]
        }
    }
}

pub struct RenderVm<'a> {
    tables: PagePool<'a>,
    dma: &'a [u64],
    slots: &'a mut [Slot],
    free: usize,
    first_free: usize,
}

impl<'a> RenderVm<'a> {
    /// Start an empty VM rooted at entry zero of the supplied page slice.
    /// DMA addresses must describe those exact pages and remain stable.
    /// The metadata is scratch on error. Table backing is unchanged on
    /// rejection, and begins with no mappings on success.
    pub fn new(
        tables: &'a mut [TablePage],
        dma: &'a [u64],
        slots: &'a mut [Slot],
    ) -> Result<Self, Error> {
        let (root, rest) = tables.split_first_mut().ok_or(Error::PoolSize)?;
        Self::with_root(root, rest, dma, slots)
    }

    /// The low DMA root can live separately from the subordinate table pool.
    /// The first DMA address names root and each following address names rest[i].
    pub fn with_root(
        root: &'a mut TablePage,
        rest: &'a mut [TablePage],
        dma: &'a [u64],
        slots: &'a mut [Slot],
    ) -> Result<Self, Error> {
        if rest.len() + 1 != dma.len() || dma.len() != slots.len() {
            return Err(Error::PoolSize);
        }
        if dma.iter().any(|&address| !valid_dma(address)) {
            return Err(Error::DmaAddress);
        }
        for (index, slot) in slots.iter_mut().enumerate() {
            *slot = Slot {
                dma_order: index,
                ..Slot::EMPTY
            };
        }
        slots.sort_unstable_by_key(|slot| dma[slot.dma_order]);
        if slots
            .windows(2)
            .any(|pair| dma[pair[0].dma_order] == dma[pair[1].dma_order])
        {
            return Err(Error::PoolAlias);
        }
        root.0.fill(0);
        slots[0].state = State::Live;
        let free = rest.len();
        Ok(Self {
            tables: PagePool { root, rest },
            dma,
            slots,
            free,
            first_free: 1,
        })
    }

    pub fn root_dma(&self) -> u64 {
        self.dma[0]
    }

    /// Fill faulting or reserved sparse PTEs with explicitly supplied DMA
    /// pages in order. Existing valid PTEs cannot be replaced in place.
    /// An error leaves the entire VM unchanged. The caller tracks data pins
    /// and whether a later unmap should restore sparse semantics.
    pub fn map(&mut self, va: u64, pages: &[u64], kind: Kind, access: Access) -> Result<(), Error> {
        self.map_with_cache(va, pages, kind, access, false)
    }

    /// Cached data needs writeback and invalidation at ownership handoff.
    /// The caller drains L2 after each job and before releasing any pins.
    pub fn map_with_cache(
        &mut self,
        va: u64,
        pages: &[u64],
        kind: Kind,
        access: Access,
        gpu_cacheable: bool,
    ) -> Result<(), Error> {
        check_range(va, pages.len())?;
        for &dma in pages {
            if !valid_dma(dma) {
                return Err(Error::DmaAddress);
            }
            if self.pool_page(dma).is_some() {
                return Err(Error::TableAlias);
            }
        }
        self.check_empty(va, pages.len())?;
        let mut source = 0;
        let flags = VALID
            | SYSMEM_COHERENT
            | if gpu_cacheable { 0 } else { VOLATILE }
            | (u64::from(kind.word()) << KIND_SHIFT)
            | match access {
                Access::ReadOnly => READ_ONLY,
                Access::ReadWrite => 0,
            };
        for (address, count) in leaf_ranges(va, pages.len()) {
            let page = self.ensure_leaf(address);
            let start = pte_slot(address);
            for (entry, &dma) in self.tables[page].0[start..start + count]
                .iter_mut()
                .zip(&pages[source..source + count])
            {
                self.slots[page].present += u16::from(*entry == 0);
                *entry = ((dma >> 4) | flags).to_le();
            }
            source += count;
        }
        Ok(())
    }

    /// Tegra194 host1x sem-syncpt-shim from the admitted Xavier DTB.
    /// The 4 MiB resource has 1,024 slots. This grants no write access or
    /// ownership of any counter. Use volatile noncoherent device PTEs.
    /// https://github.com/OE4T/linux-nvgpu/blob/2c441a83d44857b71a599acfe76395942ea936bf/drivers/gpu/nvgpu/gv11b/fifo_gv11b.c#L1908-L1985
    pub fn map_sync_ro(&mut self, va: u64) -> Result<(), Error> {
        const BASE: u64 = 0x6000_0000;
        const COUNT: usize = 0x40_0000 / PAGE_BYTES;
        const SYSTEM_NCOH_VOLATILE: u64 = (3 << 1) | (1 << 3);
        check_range(va, COUNT)?;
        if self
            .dma
            .iter()
            .any(|&p| (BASE..BASE + 0x40_0000).contains(&p))
        {
            return Err(Error::TableAlias);
        }
        self.check_empty(va, COUNT)?;
        let mut dma = BASE;
        for (address, count) in leaf_ranges(va, COUNT) {
            let page = self.ensure_leaf(address);
            let start = pte_slot(address);
            for entry in &mut self.tables[page].0[start..start + count] {
                self.slots[page].present += u16::from(*entry == 0);
                *entry = ((dma >> 4) | VALID | READ_ONLY | SYSTEM_NCOH_VOLATILE).to_le();
                dma += PAGE_BYTES as u64;
            }
        }
        Ok(())
    }

    /// Exactly one client-owned T194 syncpoint. Only the GPU can write
    /// this alias. CPU register mappings and the full shim stay read-only.
    /// The kernel retains the ID until both roots withdraw this entry.
    pub fn map_sync_rw(&mut self, va: u64, id: u32) -> Result<(), Error> {
        if matches!(id, 0 | 10 | 26 | 27 | 704..) {
            return Err(Error::DmaAddress);
        }
        let dma = 0x6000_0000 + u64::from(id) * PAGE_BYTES as u64;
        if self.dma.contains(&dma) {
            return Err(Error::TableAlias);
        }
        check_range(va, 1)?;
        self.check_empty(va, 1)?;
        let leaf = self.ensure_leaf(va);
        let entry = &mut self.tables[leaf].0[pte_slot(va)];
        self.slots[leaf].present += u16::from(*entry == 0);
        const SYSTEM_NCOH_VOLATILE: u64 = (3 << 1) | (1 << 3);
        *entry = ((dma >> 4) | VALID | SYSTEM_NCOH_VOLATILE).to_le();
        Ok(())
    }

    /// Install hardware sparse entries without attaching any data backing.
    /// Re-reserving sparse entries is allowed. A valid mapping is an error.
    pub fn reserve_sparse(&mut self, va: u64, pages: usize) -> Result<(), Error> {
        check_range(va, pages)?;
        self.check_empty(va, pages)?;
        for (address, count) in leaf_ranges(va, pages) {
            let page = self.ensure_leaf(address);
            let start = pte_slot(address);
            for entry in &mut self.tables[page].0[start..start + count] {
                self.slots[page].present += u16::from(*entry == 0);
                *entry = SPARSE.to_le();
            }
        }
        Ok(())
    }

    /// Withdraw only a fully covered range of valid or sparse entries.
    /// Empty child tables are detached and quarantined. Keep the old data
    /// pins until invalidation completes. A failed preflight changes nothing.
    pub fn unmap(&mut self, va: u64, pages: usize, replacement: Hole) -> Result<(), Error> {
        check_range(va, pages)?;
        for (address, count) in leaf_ranges(va, pages) {
            let path = self.path(address).ok_or(Error::Missing)?;
            let start = pte_slot(address);
            if self.tables[path[LEVELS]].0[start..start + count].contains(&0) {
                return Err(Error::Missing);
            }
        }
        for (address, count) in leaf_ranges(va, pages) {
            let path = self.path(address).expect("preflighted range");
            let page = path[LEVELS];
            let start = pte_slot(address);
            match replacement {
                Hole::Sparse => self.tables[page].0[start..start + count].fill(SPARSE.to_le()),
                Hole::Fault => {
                    self.tables[page].0[start..start + count].fill(0);
                    self.slots[page].present -= count as u16;
                    for depth in (1..=LEVELS).rev() {
                        let child = path[depth];
                        if self.slots[child].present != 0 {
                            break;
                        }
                        let parent = path[depth - 1];
                        self.tables[parent].0[directory_slot(depth - 1, address)] = 0;
                        self.slots[parent].present -= 1;
                        self.slots[child].state = State::Retired;
                    }
                }
            }
        }
        Ok(())
    }

    /// Make detached tables available after confirmed, complete GPU TLB
    /// invalidation covering all withdrawals to this point. This method does
    /// not send the invalidation or establish GPU quiescence.
    pub fn recycle_after_invalidate(&mut self) -> usize {
        let mut recycled = 0;
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.state == State::Retired {
                slot.state = State::Free;
                self.first_free = self.first_free.min(index);
                recycled += 1;
            }
        }
        self.free += recycled;
        recycled
    }

    pub fn entry(&self, va: u64) -> Result<Entry, Error> {
        check_range(va, 1)?;
        let pte = self.path(va).map_or(0, |path| {
            u64::from_le(self.tables[path[LEVELS]].0[pte_slot(va)])
        });
        Ok(match pte {
            0 => Entry::Hole(Hole::Fault),
            SPARSE => Entry::Hole(Hole::Sparse),
            pte => {
                let kind = (pte >> KIND_SHIFT) as u8;
                Entry::Mapped {
                    dma: entry_dma(pte),
                    kind: Kind::uncompressed(kind)
                        .or_else(|| Kind::tegra_direct(kind))
                        .expect("encoded PTE kind"),
                    access: if pte & READ_ONLY != 0 {
                        Access::ReadOnly
                    } else {
                        Access::ReadWrite
                    },
                }
            }
        })
    }

    fn check_empty(&self, va: u64, pages: usize) -> Result<(), Error> {
        let mut last_missing = [None; LEVELS];
        let mut needed = 0;
        for (address, count) in leaf_ranges(va, pages) {
            let mut page = Some(0);
            for (depth, shift) in DIRECTORY_SHIFTS.into_iter().enumerate() {
                page = page.and_then(|index| self.child(index, depth, address));
                if page.is_none() {
                    let key = address >> shift;
                    if last_missing[depth] != Some(key) {
                        last_missing[depth] = Some(key);
                        needed += 1;
                        if needed > self.free {
                            return Err(Error::Exhausted);
                        }
                    }
                }
            }
            if let Some(page) = page {
                let start = pte_slot(address);
                if self.tables[page].0[start..start + count]
                    .iter()
                    .any(|&word| u64::from_le(word) & VALID != 0)
                {
                    return Err(Error::Occupied);
                }
            }
        }
        Ok(())
    }

    fn ensure_leaf(&mut self, va: u64) -> usize {
        let mut parent = 0;
        for depth in 0..LEVELS {
            parent = if let Some(page) = self.child(parent, depth, va) {
                page
            } else {
                let index = self.first_free
                    + self.slots[self.first_free..]
                        .iter()
                        .position(|slot| slot.state == State::Free)
                        .expect("preflighted table capacity");
                self.first_free = index + 1;
                self.free -= 1;
                self.slots[index].state = State::Live;
                self.slots[index].present = 0;
                self.tables[index].0.fill(0);
                self.tables[parent].0[directory_slot(depth, va)] =
                    ((self.dma[index] >> 4) | COHERENT).to_le();
                self.slots[parent].present += 1;
                index
            };
        }
        parent
    }

    fn path(&self, va: u64) -> Option<[usize; LEVELS + 1]> {
        let mut path = [0; LEVELS + 1];
        for depth in 0..LEVELS {
            path[depth + 1] = self.child(path[depth], depth, va)?;
        }
        Some(path)
    }

    fn child(&self, parent: usize, depth: usize, va: u64) -> Option<usize> {
        let pde = u64::from_le(self.tables[parent].0[directory_slot(depth, va)]);
        if pde == 0 {
            return None;
        }
        Some(self.pool_page(entry_dma(pde)).expect("owned table pointer"))
    }

    fn pool_page(&self, dma: u64) -> Option<usize> {
        let i = self
            .slots
            .binary_search_by_key(&dma, |slot| self.dma[slot.dma_order])
            .ok()?;
        Some(self.slots[i].dma_order)
    }
}

fn check_range(va: u64, pages: usize) -> Result<(), Error> {
    let bytes = (pages as u64)
        .checked_mul(PAGE_BYTES as u64)
        .ok_or(Error::VirtualRange)?;
    if va & PAGE_MASK != 0 || pages == 0 || va.checked_add(bytes).is_none_or(|end| end > VA_END) {
        return Err(Error::VirtualRange);
    }
    Ok(())
}

fn leaf_ranges(mut va: u64, mut pages: usize) -> impl Iterator<Item = (u64, usize)> {
    core::iter::from_fn(move || {
        if pages == 0 {
            return None;
        }
        let count = pages.min(ENTRIES - pte_slot(va));
        let start = va;
        va += (count * PAGE_BYTES) as u64;
        pages -= count;
        Some((start, count))
    })
}

fn directory_slot(depth: usize, va: u64) -> usize {
    let slot = (va >> DIRECTORY_SHIFTS[depth]) as usize;
    if depth == LEVELS - 1 {
        // PD0's first word is the unused large-page pointer.
        (slot & 0xff) * 2 + 1
    } else {
        slot & (ENTRIES - 1)
    }
}

const fn pte_slot(va: u64) -> usize {
    (va as usize / PAGE_BYTES) & (ENTRIES - 1)
}

const fn entry_dma(entry: u64) -> u64 {
    (entry << 4) & DMA_ADDRESS_MASK
}

const fn valid_dma(address: u64) -> bool {
    address != 0 && address < DMA_END && address & PAGE_MASK == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: u64 = PAGE_BYTES as u64;
    const DATA: [u64; 4] = [0x31_2345_6000, 0x9000_0000, DMA_END - PAGE, 0x2_8123_4000];

    fn with_pool(count: usize, run: impl FnOnce(&mut RenderVm<'_>)) {
        let mut pages = Vec::with_capacity(count);
        pages.resize_with(count, || TablePage::ZERO);
        let dma: Vec<_> = (0..count)
            .rev()
            .map(|i| 0x11_8000_0000 + 3 * PAGE * i as u64)
            .collect();
        let mut metadata = vec![Slot::EMPTY; count];
        let mut vm = RenderVm::new(&mut pages, &dma, &mut metadata).unwrap();
        assert_eq!(vm.root_dma(), dma[0]);
        run(&mut vm);
    }

    #[test]
    fn syncpoint_shim_is_read_only_and_covers_only_the_fdt_resource() {
        let base = 0x1f_0000_0000;
        with_pool(10, |vm| {
            vm.map_sync_ro(base).unwrap();
            assert_eq!(vm.entry(base - PAGE), Ok(Entry::Hole(Hole::Fault)));
            assert_eq!(vm.entry(base + 0x40_0000), Ok(Entry::Hole(Hole::Fault)));
            for i in 0..1024 {
                let addr = base + PAGE * i;
                let dma = 0x6000_0000 + PAGE * i;
                let leaf = vm.path(addr).unwrap()[LEVELS];
                let pte = u64::from_le(vm.tables[leaf].0[pte_slot(addr)]);
                assert_eq!(pte, (dma >> 4) | 0x4f);
                assert_eq!(
                    vm.entry(addr),
                    Ok(Entry::Mapped {
                        dma,
                        kind: Kind::PITCH,
                        access: Access::ReadOnly,
                    })
                );
            }
            assert!(vm.map_sync_ro(base).is_err());
        });
        with_pool(5, |vm| {
            assert_eq!(vm.map_sync_ro(base), Err(Error::Exhausted));
            assert_eq!(vm.entry(base), Ok(Entry::Hole(Hole::Fault)));
        });
    }

    #[test]
    fn a_channel_only_maps_its_own_syncpoint_for_writes() {
        let base = 0x1f_0000_0000;
        with_pool(12, |vm| {
            vm.map_sync_ro(base).unwrap();
            let private = base + 0x40_0000;
            for id in [0, 10, 26, 27, 704, u32::MAX] {
                assert_eq!(vm.map_sync_rw(private, id), Err(Error::DmaAddress));
            }
            for id in [1, 703] {
                let offset = PAGE * u64::from(id);
                let addr = private + offset;
                assert!(vm.map_sync_rw(base + offset, id).is_err());
                vm.map_sync_rw(addr, id).unwrap();
                let leaf = vm.path(addr).unwrap()[LEVELS];
                assert_eq!(
                    u64::from_le(vm.tables[leaf].0[pte_slot(addr)]),
                    ((0x6000_0000 + offset) >> 4) | 0x0f
                );
                assert!(matches!(
                    vm.entry(base + offset),
                    Ok(Entry::Mapped {
                        access: Access::ReadOnly,
                        ..
                    })
                ));
                assert_eq!(vm.entry(addr + PAGE), Ok(Entry::Hole(Hole::Fault)));
            }
        });
    }

    #[test]
    fn separately_pinned_low_root_rebuilds_without_reusing_old_mappings() {
        let mut root = TablePage::ZERO;
        let mut pages = Vec::from_iter((0..5).map(|_| TablePage::ZERO));
        let mut metadata = [Slot::EMPTY; 6];
        let dma = [
            0x9110_0000,
            0x17_0000_1000,
            0x17_0000_3000,
            0x12_0000_1000,
            0x19_0000_9000,
            0x15_0000_7000,
        ];
        {
            let mut vm = RenderVm::with_root(&mut root, &mut pages, &dma, &mut metadata).unwrap();
            vm.map(PAGE, &DATA[..2], Kind::PITCH, Access::ReadOnly)
                .unwrap();
        }
        assert_eq!(entry_dma(u64::from_le(root.0[0])), dma[1]);
        let mut replacement =
            RenderVm::with_root(&mut root, &mut pages, &dma, &mut metadata).unwrap();
        replacement
            .map(PAGE, &DATA[2..3], Kind::BLOCK_LINEAR, Access::ReadWrite)
            .unwrap();
        assert_eq!(
            replacement.entry(PAGE).unwrap(),
            Entry::Mapped {
                dma: DATA[2],
                kind: Kind::BLOCK_LINEAR,
                access: Access::ReadWrite
            }
        );
        assert_eq!(
            replacement.entry(2 * PAGE).unwrap(),
            Entry::Hole(Hole::Fault)
        );
    }

    #[test]
    fn l2_policy_only_changes_the_volatile_bit_on_present_leaves() {
        with_pool(12, |vm| {
            let va = (1 << 21) - PAGE;
            vm.reserve_sparse(va, 2).unwrap();
            vm.map_with_cache(va, &DATA[..2], Kind::PITCH, Access::ReadWrite, true)
                .unwrap();
            for (i, &dma) in DATA[..2].iter().enumerate() {
                let addr = va + PAGE * i as u64;
                let path = vm.path(addr).unwrap();
                assert_eq!(
                    u64::from_le(vm.tables[path[4]].0[pte_slot(addr)]),
                    (dma >> 4) | 5
                );
                assert_eq!(u64::from_le(vm.tables[path[0]].0[0]) & 15, 12);
            }
            vm.unmap(va, 2, Hole::Sparse).unwrap();
            assert_eq!(vm.entry(va).unwrap(), Entry::Hole(Hole::Sparse));
            vm.map(va, &DATA[..1], Kind::PITCH, Access::ReadOnly)
                .unwrap();
            let leaf = vm.path(va).unwrap()[4];
            assert_eq!(
                u64::from_le(vm.tables[leaf].0[pte_slot(va)]),
                (DATA[0] >> 4) | 0x4d
            );
        });
    }

    #[test]
    fn programs_coherent_high_pa_and_both_40_bit_va_windows() {
        with_pool(14, |vm| {
            // The first range crosses PD2's 256 GiB entry boundary; the
            // second reaches the upper limit of NVK's kernel window.
            let end_user = (1 << 38) - PAGE;
            let end_kernel = VA_END - PAGE;
            vm.map(end_user, &DATA[..2], Kind::BLOCK_LINEAR, Access::ReadOnly)
                .unwrap();
            vm.map(end_kernel, &DATA[2..], Kind::PITCH, Access::ReadWrite)
                .unwrap_err();
            vm.map(end_kernel, &DATA[2..3], Kind::PITCH, Access::ReadWrite)
                .unwrap();
            assert_eq!(
                vm.entry(end_user).unwrap(),
                Entry::Mapped {
                    dma: DATA[0],
                    kind: Kind::BLOCK_LINEAR,
                    access: Access::ReadOnly
                }
            );
            assert_eq!(
                vm.entry(end_user + PAGE).unwrap(),
                Entry::Mapped {
                    dma: DATA[1],
                    kind: Kind::BLOCK_LINEAR,
                    access: Access::ReadOnly
                }
            );
            assert_eq!(
                vm.entry(end_kernel).unwrap(),
                Entry::Mapped {
                    dma: DMA_END - PAGE,
                    kind: Kind::PITCH,
                    access: Access::ReadWrite
                }
            );
            assert_eq!(vm.entry(0).unwrap(), Entry::Hole(Hole::Fault));
            let path = vm.path(end_user).unwrap();
            let pte = u64::from_le(vm.tables[path[4]].0[511]);
            assert_eq!(pte, 0xfe00_0003_1234_564d);
            assert_eq!(vm.tables[path[3]].0[directory_slot(3, end_user) - 1], 0);
            assert_eq!(
                vm.tables[path[0]].0[0],
                ((vm.dma[path[1]] >> 4) | 0xc).to_le()
            );
            let kernel_path = vm.path(end_kernel).unwrap();
            assert_eq!(kernel_path[1], path[1]);
            assert_ne!(kernel_path[2], path[2]);
        });
    }

    #[test]
    fn sparse_reserve_bind_and_restore_distinguish_faulting_holes() {
        with_pool(8, |vm| {
            let va = (1 << 39) + (1 << 21) - PAGE;
            vm.reserve_sparse(va, 3).unwrap();
            vm.reserve_sparse(va, 3).unwrap();
            assert_eq!(vm.entry(va - PAGE), Ok(Entry::Hole(Hole::Fault)));
            assert_eq!(vm.entry(va), Ok(Entry::Hole(Hole::Sparse)));
            let path = vm.path(va).unwrap();
            assert_eq!(vm.tables[path[4]].0[511], 8u64.to_le());
            vm.map(va + PAGE, &DATA[1..3], Kind::PITCH, Access::ReadWrite)
                .unwrap();
            assert_eq!(vm.reserve_sparse(va, 3), Err(Error::Occupied));
            assert_eq!(vm.entry(va), Ok(Entry::Hole(Hole::Sparse)));
            vm.unmap(va + PAGE, 2, Hole::Sparse).unwrap();
            assert_eq!(vm.entry(va + 2 * PAGE), Ok(Entry::Hole(Hole::Sparse)));
            assert_eq!(vm.recycle_after_invalidate(), 0);
            vm.unmap(va, 3, Hole::Fault).unwrap();
            assert_eq!(vm.entry(va + PAGE), Ok(Entry::Hole(Hole::Fault)));
            assert_eq!(vm.recycle_after_invalidate(), 5);
            assert_eq!(vm.recycle_after_invalidate(), 0);
        });
    }

    #[test]
    fn detached_tables_stay_quarantined_until_the_caller_completes_invalidation() {
        with_pool(5, |vm| {
            let first = 0x20_0000;
            let next = 1 << 39;
            vm.map(first, &DATA[..1], Kind::PITCH, Access::ReadWrite)
                .unwrap();
            let path = vm.path(first).unwrap();
            vm.unmap(first, 1, Hole::Fault).unwrap();
            assert!(
                path[1..]
                    .iter()
                    .all(|&index| vm.slots[index].state == State::Retired)
            );
            assert_eq!(
                vm.map(next, &DATA[1..2], Kind::PITCH, Access::ReadOnly),
                Err(Error::Exhausted)
            );
            assert_eq!(vm.entry(next), Ok(Entry::Hole(Hole::Fault)));
            assert_eq!(vm.recycle_after_invalidate(), 4);
            vm.map(next, &DATA[1..2], Kind::PITCH, Access::ReadOnly)
                .unwrap();
            assert!(matches!(
                vm.entry(next).unwrap(),
                Entry::Mapped {
                    dma: 0x9000_0000,
                    ..
                }
            ));
            assert_eq!(vm.entry(first), Ok(Entry::Hole(Hole::Fault)));
        });
    }

    #[test]
    fn rejects_partial_updates_table_aliases_and_out_of_range_addresses() {
        with_pool(6, |vm| {
            let va = 0x20_0000;
            vm.map(va + PAGE, &DATA[1..2], Kind::PITCH, Access::ReadWrite)
                .unwrap();
            assert_eq!(
                vm.map(va, &DATA[..2], Kind::BLOCK_LINEAR, Access::ReadOnly),
                Err(Error::Occupied)
            );
            assert_eq!(vm.entry(va), Ok(Entry::Hole(Hole::Fault)));
            assert_eq!(vm.unmap(va + PAGE, 2, Hole::Fault), Err(Error::Missing));
            assert!(matches!(
                vm.entry(va + PAGE).unwrap(),
                Entry::Mapped {
                    dma: 0x9000_0000,
                    ..
                }
            ));
            let table = vm.dma[5];
            assert_eq!(
                vm.map(va, &[DATA[0], table], Kind::PITCH, Access::ReadWrite),
                Err(Error::TableAlias)
            );
            assert_eq!(
                vm.map(va, &[DMA_END], Kind::PITCH, Access::ReadOnly),
                Err(Error::DmaAddress)
            );
            assert_eq!(
                vm.map(va, &[DATA[0] + 1], Kind::PITCH, Access::ReadOnly),
                Err(Error::DmaAddress)
            );
            assert_eq!(
                vm.map(VA_END - PAGE, &DATA[..2], Kind::PITCH, Access::ReadOnly),
                Err(Error::VirtualRange)
            );
            assert_eq!(vm.reserve_sparse(va, usize::MAX), Err(Error::VirtualRange));
            assert_eq!(vm.entry(va + 1), Err(Error::VirtualRange));
            assert_eq!(
                vm.reserve_sparse(va + (1 << 21), 513),
                Err(Error::Exhausted)
            );
            assert_eq!(vm.entry(va + (1 << 21)), Ok(Entry::Hole(Hole::Fault)));
            assert_eq!(vm.entry(va), Ok(Entry::Hole(Hole::Fault)));
        });
    }

    #[test]
    fn validates_scattered_pool_addresses_before_clearing_backing() {
        let mut pages = [const { TablePage::ZERO }; 3];
        pages[0].0[0] = 0xa5;
        let mut slots = [Slot::EMPTY; 3];
        assert_eq!(
            RenderVm::new(&mut pages, &[0x8000_0000; 2], &mut slots).err(),
            Some(Error::PoolSize)
        );
        assert_eq!(
            RenderVm::new(&mut pages, &[0x8000_0000; 3], &mut slots).err(),
            Some(Error::PoolAlias)
        );
        assert_eq!(
            RenderVm::new(&mut pages, &[0x8000_0000, 0x8000_1000, DMA_END], &mut slots).err(),
            Some(Error::DmaAddress)
        );
        assert_eq!(pages[0].0[0], 0xa5);
        assert_eq!(size_of::<TablePage>(), PAGE_BYTES);
        assert_eq!(core::mem::align_of::<TablePage>(), PAGE_BYTES);
    }

    #[test]
    fn sm_message_kind_is_the_high_byte_of_a_coherent_system_pte() {
        let admitted: Vec<_> = (0..=255)
            .filter(|&k| Kind::tegra_direct(k).is_some())
            .collect();
        assert_eq!(admitted, [0, 0xca, 0xcb]);
        with_pool(7, |vm| {
            for (i, raw) in [0xca, 0xcb].into_iter().enumerate() {
                assert_eq!(Kind::uncompressed(raw), None);
                let k = Kind::tegra_direct(raw).unwrap();
                let va = 0x2_0000_0000 + PAGE * i as u64;
                let dma = DATA[i];
                vm.map_with_cache(va, &[dma], k, Access::ReadWrite, true)
                    .unwrap();
                let leaf = vm.path(va).unwrap()[LEVELS];
                let value = u64::from_le(vm.tables[leaf].0[pte_slot(va)]);
                assert_eq!(value, (dma >> 4) | 5 | ((raw as u64) << 56));
                assert_eq!(
                    vm.entry(va),
                    Ok(Entry::Mapped {
                        dma,
                        kind: k,
                        access: Access::ReadWrite
                    })
                );
            }
        });
    }

    #[test]
    fn admits_only_native_uncompressed_gv11b_kinds() {
        let admitted: Vec<_> = (0..=255)
            .filter(|&kind| Kind::uncompressed(kind).is_some())
            .collect();
        assert_eq!(
            admitted,
            [
                0x00, 0x01, 0x11, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x2b, 0x46, 0x7b, 0x8b, 0x8c, 0x8d,
                0x8e, 0xa7, 0xa8, 0xa9, 0xaa, 0xc3, 0xfd, 0xfe
            ]
        );
        assert_eq!(Kind::uncompressed(0), Some(Kind::PITCH));
        assert_eq!(Kind::uncompressed(0xfe), Some(Kind::BLOCK_LINEAR));
        assert_eq!(Kind::uncompressed(0xcc), None); // Compressed alias of 0xfe.
        assert_eq!(Kind::uncompressed(0xff), None); // Invalid.
    }
}
