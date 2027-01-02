//! The initial image and loader inputs are reachable without a
//! general-purpose allocator. Install CPU 0's permanent work area from
//! firmware-approved blocks, then hand every other page to the frame bank.
#[cfg(keruba_xavier)]
use super::super::RO;
use super::super::{BLOCK, Ledger, Tables, Uart, ZERO};
#[cfg(keruba_x86)]
use super::super::{HUGE, PRESENT, RUNTIME_WINDOW, RW, current_root, switch_root};
use super::{
    Buddy, FrameMap, HEAP, KERNEL, OWNER, PAGE, PHYSICAL, Pages, Plan, Pool, REGION_SLOTS,
    ROOT_SPAN, Slabs, State, Table, publish,
};
use crate::memory::{
    REGIONS, Region, ReservationTable, SPACES, UNUSED,
    retirement::Record,
    runtime_plan::{self, MAX_METADATA_DIRS},
    runtime_shared_frames::SharedFrames,
    shared::Directories,
};
#[cfg(not(keruba_x86))]
use core::arch::asm;
#[cfg(keruba_xavier)]
use core::ops::Range;
use core::{mem::MaybeUninit, ptr::addr_of_mut};
#[cfg(keruba_x86)]
use keruba_linux::pvh::MemoryMap;
#[cfg(not(keruba_x86))]
use keruba_linux::xavier::MemoryMap;
#[cfg(keruba_xavier)]
use keruba_linux::xavier::layout;

#[cfg(not(keruba_x86))]
pub(in crate::memory::platform) const META: usize = 128 * ROOT_SPAN;
#[cfg(keruba_x86)]
const META: usize = RUNTIME_WINDOW + 128 * ROOT_SPAN;
#[cfg(not(keruba_x86))]
const BLOCK_FLAGS: u64 = KERNEL | 1;
#[cfg(keruba_x86)]
const BLOCK_FLAGS: u64 = KERNEL | HUGE;
#[cfg(not(keruba_x86))]
const TABLE_FLAGS: u64 = 3;
#[cfg(keruba_x86)]
const TABLE_FLAGS: u64 = PRESENT | RW;
const _: () = {
    assert!(BLOCK == runtime_plan::BLOCK);
    assert!(META + MAX_METADATA_DIRS * ROOT_SPAN <= HEAP);
    #[cfg(keruba_high_pci)]
    assert!(META + MAX_METADATA_DIRS * ROOT_SPAN <= keruba_linux::layout::RUNTIME_PCI.start);
    #[cfg(keruba_xavier)]
    assert!(layout::INPUTS.start.is_multiple_of(BLOCK));
};

#[cfg(not(keruba_x86))]
pub(in crate::memory::platform) fn supports_ram() -> bool {
    let value: usize;
    // SAFETY: read-only EL1 architectural capability register.
    unsafe {
        asm!("mrs {}, id_aa64mmfr0_el1", out(reg) value, options(nomem, nostack));
    }
    (2..=7).contains(&(value & 15))
}

/// Called before enabling translation, after the loader extents were checked.
/// Only their occupied pages retain a read-only identity alias. In
/// particular, pages between the two inputs can become user frames.
#[cfg(keruba_xavier)]
pub(in crate::memory::platform) fn map_inputs(tables: &mut Tables, extents: [Range<usize>; 2]) {
    let mut count = 0;
    for extent in extents {
        if extent.start == extent.end {
            continue;
        }
        assert!(
            layout::INPUTS.start <= extent.start
                && extent.start < extent.end
                && extent.end <= layout::INPUTS.end
        );
        for address in (extent.start / PAGE * PAGE..extent.end).step_by(PAGE) {
            let index = address / BLOCK % 512;
            let existing = tables.ram.get(index);
            let table = if existing == 0 {
                let leaf = &mut tables.inputs[count];
                count += 1;
                tables.ram.set(index, leaf.descriptor());
                leaf
            } else {
                tables.inputs[..count]
                    .iter_mut()
                    .find(|t| t.descriptor() == existing)
                    .unwrap()
            };
            table.set(address / PAGE % 512, address as u64 | KERNEL | RO | 3);
        }
    }
}

struct Arena<'a> {
    at: usize,
    end: usize,
    tables: &'a [Table; MAX_METADATA_DIRS],
}

impl<'a> Arena<'a> {
    fn map(
        root: &mut Table,
        tables: &'a mut [Table; MAX_METADATA_DIRS],
        map: &mut MemoryMap,
        bytes: usize,
    ) -> Option<Self> {
        for block in 0..bytes / BLOCK {
            let from = map.ranges().iter().rev().find_map(|range| {
                // Carve from the bottom of high memory first. This saves
                // low memory and exercises all the high PA bits immediately,
                // even on virt where one bank straddles 4 GiB.
                let high = range.start.max(1 << 32).next_multiple_of(BLOCK);
                if high + BLOCK <= range.end {
                    return Some(high);
                }
                let base = (range.end / BLOCK * BLOCK).checked_sub(BLOCK)?;
                (base >= range.start).then_some(base)
            })?;
            map.reserve(from..from + BLOCK)?;
            tables[block / 512].set(block % 512, from as u64 | BLOCK_FLAGS);
        }
        publish();
        for (i, table) in tables.iter().take(bytes.div_ceil(ROOT_SPAN)).enumerate() {
            let index = META / ROOT_SPAN % 512 + i;
            assert_eq!(root.get(index), 0);
            #[cfg(not(keruba_x86))]
            let descriptor = table.descriptor();
            #[cfg(keruba_x86)]
            let descriptor = table.supervisor();
            root.set(index, descriptor);
        }
        publish();
        #[cfg(keruba_x86)]
        switch_root(current_root());
        Some(Self {
            at: META,
            end: META + bytes,
            tables,
        })
    }

    fn descriptor(&self, table: &Table) -> u64 {
        let offset = core::ptr::from_ref(table).addr() - META;
        assert!(offset < self.at - META && offset.is_multiple_of(PAGE));
        let block = self.tables[offset / ROOT_SPAN].get(offset / BLOCK % 512);
        assert_eq!(block & !PHYSICAL, BLOCK_FLAGS);
        (block & PHYSICAL) | (offset % BLOCK) as u64 | TABLE_FLAGS
    }

    fn array<T: Copy>(&mut self, count: usize, value: T) -> &'static mut [T] {
        assert!(align_of::<T>() <= PAGE);
        let start = self.at;
        self.at += (count * size_of::<T>()).next_multiple_of(PAGE);
        assert!(self.at <= self.end);
        // SAFETY: freshly reserved disjoint CPU 0 storage, page aligned,
        // with no other references. Initialize every element (including
        // Rust enums) before forming the typed slice.
        unsafe {
            let data = start as *mut T;
            for i in 0..count {
                data.add(i).write(value);
            }
            core::slice::from_raw_parts_mut(data, count)
        }
    }
}

pub(in crate::memory::platform) struct BootPages {
    pub(in crate::memory::platform) region_storage: &'static mut [Region],
    pub(in crate::memory::platform) reservations: &'static mut ReservationTable,
    pub(in crate::memory::platform) ledger: &'static mut Ledger,
    pub(in crate::memory::platform) shared_frames: SharedFrames,
    pub(in crate::memory::platform) shared_directories: &'static mut Directories,
}

/// Only the boot CPU, once, after validating the FDT and activating the
/// image root. No user mappings, workers, or heap users exist yet.
pub(in crate::memory::platform) unsafe fn initialize(
    tables: &mut Tables,
    uart: &Uart,
    mut map: MemoryMap,
) -> Option<BootPages> {
    const RESERVE_BYTES: usize = size_of::<ReservationTable>().next_multiple_of(PAGE);
    const REGION_COUNT: usize = SPACES * REGIONS;
    const REGION_BYTES: usize = (REGION_COUNT * size_of::<Region>()).next_multiple_of(PAGE);
    const ALIAS_BYTES: usize = size_of::<Directories>().next_multiple_of(PAGE);
    let plan = Plan::new(
        map.usable_bytes(),
        RESERVE_BYTES + REGION_BYTES + ALIAS_BYTES,
    )?;
    let total = map.total_bytes();
    let reserved = map.reserved_bytes();
    #[cfg(not(keruba_x86))]
    let root = &mut tables.root;
    #[cfg(keruba_x86)]
    let root = &mut tables.cpu0_high;
    let mut arena = Arena::map(root, &mut tables.metadata, &mut map, plan.bytes)?;
    let frames = FrameMap::from_ranges(map.ranges())?;
    assert_eq!(frames.len(), plan.frames);
    assert_eq!(total, reserved + plan.bytes + frames.len() * PAGE);
    uart.write_args(format_args!(
        "Keruba RAM total={total} reserved={reserved} metadata={} managed={} ranges={} first={:#x}\n",
        plan.bytes, frames.len() * PAGE, map.ranges().len(), frames.address(0)?,
    ));
    // The runtime reservation bank holds only file-tail directories.
    // Their Option<NonNull<T>> entries are zero-valid (null means None).
    // Keep the directory bank out of the bootstrap stack.
    const {
        assert!(align_of::<ReservationTable>() <= PAGE);
        assert!(align_of::<Directories>() <= PAGE);
    }
    let storage = arena.array(RESERVE_BYTES, 0u8);
    // SAFETY: the complete allocation is page aligned, zeroed, disjoint,
    // and transferred once. No byte borrow survives the conversion.
    let reservations = unsafe { &mut *storage.as_mut_ptr().cast::<ReservationTable>() };
    let storage = arena.array(ALIAS_BYTES, 0u8);
    // SAFETY: the shared bank consists entirely of RegionPages, each an
    // array of Option<NonNull<_>>. All-zero initializes every slot to None.
    // This separate page-aligned arena allocation is handed off only once.
    let shared_directories = unsafe { &mut *storage.as_mut_ptr().cast::<Directories>() };
    let region_storage = arena.array(REGION_COUNT, UNUSED);
    let records = arena.array(frames.len(), Record::EMPTY);
    let pool = Pool::new(arena.array(frames.len(), 0));
    let shared_frames =
        SharedFrames::new(arena.array(frames.len(), 0), arena.array(frames.len(), 0));
    let slots = Buddy::new(arena.array(plan.buddy_bytes, 0), plan.heap_pages)?;
    let dirs = arena.array(plan.directories, ZERO);
    let leaves = arena.array(plan.leaves, ZERO);
    for (i, leaf) in leaves.iter().enumerate() {
        dirs[i / 512].set(i % 512, arena.descriptor(leaf));
    }
    publish();
    for (i, dir) in dirs.iter().enumerate() {
        let index = HEAP / ROOT_SPAN % 512 + i;
        assert_eq!(root.get(index), 0);
        root.set(index, arena.descriptor(dir));
    }
    publish();
    let pages = Pages {
        pool,
        slots,
        frames,
        leaves,
        region_reserve: if plan.heap_is_capped() {
            REGION_SLOTS
        } else {
            0
        },
        live_region_pages: 0,
    };
    OWNER.borrow(|slot| {
        assert!(slot.is_none());
        *slot = Some(State {
            pages,
            slabs: Slabs::new(),
        });
    });
    static mut LEDGER: MaybeUninit<Ledger> = MaybeUninit::uninit();
    // SAFETY: boot once, the ledger is owned by the sole memory service
    // for the entire boot and never reachable through the heap API.
    let ledger = unsafe { (&mut *addr_of_mut!(LEDGER)).write(Ledger::new(records)) };
    Some(BootPages {
        ledger,
        reservations,
        region_storage,
        shared_frames,
        shared_directories,
    })
}
