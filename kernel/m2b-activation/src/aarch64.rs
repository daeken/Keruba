//! The AArch64 activation-only image: fixed data, preflight checks and the
//! private assembly.
//!
//! # Trust shape
//!
//! The only authority is the literal bytes of this linked image plus the
//! loader's admitted launch (`docs/m2b-platform.md` section 1). Nothing is
//! read from `x0..x3`, no device tree is scanned, and no descriptor value ever
//! selects an address to dereference: the descriptor is compared against the
//! compiled constants below, and every table address is a fixed page in the
//! `0x4020_0000` arena. The table *contents* come from a fixed linked list and
//! the arena is read back against it before and after the switch.
//!
//! # What the guest cannot establish
//!
//! A guest cannot prove that the host really launched the reviewed QEMU build,
//! that no bus master can reach the pool, that no stale cache line exists, or
//! that the physical RAM map is the declared one. Those are admission and
//! platform premises supplied by the launch policy, not results of these
//! reads. In particular the single `GICR_CTLR` read only shows that the
//! redistributor's `EnableLPIs` bit is clear at that moment; the LPI-exclusion
//! argument for the pool's lifetime is the reviewed machine configuration.
//!
//! This file owns every `unsafe` block in the image. Each one is a volatile
//! access to one fixed documented address, a slice over the linked fixed table
//! description, or `wfe` in the terminal park loop.
#![allow(unsafe_code)]

use core::panic::PanicInfo;
use core::ptr::addr_of;

core::arch::global_asm!(include_str!("start.s"));

// --- Fixed image and platform addresses (link-time asserted) ----------------

const IMAGE_START: u64 = 0x0000_0000_4008_0000;
const IMAGE_END: u64 = 0x0000_0000_4009_6000;
const VECTORS: u64 = 0x0000_0000_4008_1000;
const RO_START: u64 = 0x0000_0000_4008_4000;
const RO_END: u64 = 0x0000_0000_4008_5000;
const STACK_BOTTOM: u64 = 0x0000_0000_4008_6000;
const STACK_TOP: u64 = 0x0000_0000_4009_6000;
const DESCRIPTOR_ADDR: u64 = 0x0000_0000_4008_4000;

const ARENA_START: u64 = 0x0000_0000_4020_0000;
const ARENA_END: u64 = 0x0000_0000_4021_0000;
/// The seven pages the post-switch scan is allowed to touch.
const ACTIVE_END: u64 = 0x0000_0000_4020_7000;

const RAM_LO: u64 = 0x0000_0000_4000_0000;
const RAM_HI: u64 = 0x0000_0000_4800_0000;
const PREFIX_LO: u64 = 0x0000_0000_4000_0000;
const PREFIX_HI: u64 = 0x0000_0000_4008_0000;
const POOL_LO: u64 = 0x0000_0000_4400_0000;
const POOL_HI: u64 = 0x0000_0000_4400_2000;

/// Descriptor size in bytes: 40 little-endian `u64` words.
const DESC_BYTES: u64 = 320;
const DESC_WORDS: usize = 40;
/// One table entry is `{ u32 offset, u32 reserved, u64 value }`.
const TABLE_ENTRY_BYTES: u64 = 16;
const TABLE_ENTRIES: usize = 36;
const TABLE_BYTES: u64 = TABLE_ENTRY_BYTES * TABLE_ENTRIES as u64;

/// Inert C1 manifest fields carried by the descriptor. They are compared and
/// recorded only; this image never turns them into an authority object, a
/// receipt, or a dereference.
const ROLE_COMPOSITION_ROOT: u64 = 1;
const HOLDER_ALLOCATOR: u64 = 1;
const SCRATCH_SPACE_RESOURCE: u64 = 1;
const SCRATCH_SPACE_RIGHTS: u64 = 3; // C1 Read | Write, inert

const NON_RAM_COUNT: u64 = 10;
/// The reviewed non-RAM intervals of `docs/m2b-platform.md` section 1, in
/// ascending order. Entire containing pages are classified non-RAM; `fw_cfg`
/// is the page, not the DMA register subrange, and the CXL window stays a
/// plain `u64` exclusion that is never used as a mapped output address.
const NON_RAM: [(u64, u64); 10] = [
    (0x0000_0000_0000_0000, 0x0000_0000_0800_0000), // flash
    (0x0000_0000_0800_0000, 0x0000_0000_0801_0000), // GICD
    (0x0000_0000_080a_0000, 0x0000_0000_080c_0000), // GICR
    (0x0000_0000_0900_0000, 0x0000_0000_0900_1000), // PL011
    (0x0000_0000_0901_0000, 0x0000_0000_0901_1000), // RTC
    (0x0000_0000_0902_0000, 0x0000_0000_0902_1000), // fw_cfg page
    (0x0000_0000_0903_0000, 0x0000_0000_0903_1000), // GPIO
    (0x0000_0000_0c00_0000, 0x0000_0000_0e00_0000), // platform bus
    (0x0000_0000_1000_0000, 0x0000_0000_4000_0000), // PCI MMIO/PIO/ECAM
    (0x0000_0040_0000_0000, 0x0000_0040_0010_0000), // built-in CXL window
];

const MAGIC: u64 = u64::from_le_bytes(*b"KRBM2BDS");
const PROFILE_LO: u64 = u64::from_le_bytes(*b"virt10-m");
const PROFILE_HI: u64 = u64::from_le_bytes(*b"2b-v1\0\0\0");
const DATA_WORD: u64 = u64::from_le_bytes(*b"M2B_DATA");

// --- Fixed linked descriptor -------------------------------------------------

/// One linked, read-only descriptor at RO page start. Word layout is decoded
/// by `descriptor_ok`; nothing indexes it with a field from elsewhere.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".m2b.descriptor")]
pub static M2B_DESCRIPTOR: [u64; DESC_WORDS] = [
    MAGIC,
    1, // version
    PROFILE_LO,
    PROFILE_HI,
    DESC_BYTES,
    ROLE_COMPOSITION_ROOT,
    HOLDER_ALLOCATOR,
    SCRATCH_SPACE_RESOURCE,
    SCRATCH_SPACE_RIGHTS,
    RAM_LO,
    RAM_HI,
    PREFIX_LO,
    PREFIX_HI,
    IMAGE_START,
    IMAGE_END,
    ARENA_START,
    ARENA_END,
    POOL_LO,
    POOL_HI,
    NON_RAM_COUNT,
    NON_RAM[0].0,
    NON_RAM[0].1,
    NON_RAM[1].0,
    NON_RAM[1].1,
    NON_RAM[2].0,
    NON_RAM[2].1,
    NON_RAM[3].0,
    NON_RAM[3].1,
    NON_RAM[4].0,
    NON_RAM[4].1,
    NON_RAM[5].0,
    NON_RAM[5].1,
    NON_RAM[6].0,
    NON_RAM[6].1,
    NON_RAM[7].0,
    NON_RAM[7].1,
    NON_RAM[8].0,
    NON_RAM[8].1,
    NON_RAM[9].0,
    NON_RAM[9].1,
];

// --- Fixed table description -------------------------------------------------

/// One fixed link or leaf. `offset` is a byte offset inside the 16-page arena,
/// `value` the exact 64-bit descriptor. Links use `next_PA | 3`; leaf flags are
/// the values fixed by `docs/m2b-platform.md` section 3.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TableEntry {
    pub offset: u32,
    pub reserved: u32,
    pub value: u64,
}

const fn entry(offset: u32, value: u64) -> TableEntry {
    TableEntry {
        offset,
        reserved: 0,
        value,
    }
}

/// Six links and thirty leaves in ascending offset order (the pre- and
/// post-switch scanners rely on that order). The arena is zeroed first, so no
/// other word may carry a value.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".m2b.rodata")]
pub static M2B_TABLE_ENTRIES: [TableEntry; TABLE_ENTRIES] = [
    // p0 L1: [0] -> p1, [1] -> p3
    entry(0x0000, 0x0000_0000_4020_1003),
    entry(0x0008, 0x0000_0000_4020_3003),
    // p1 UART L2: [0x48] -> p2, i.e. byte offset 0x1000 + 0x48 * 8
    entry(0x1240, 0x0000_0000_4020_2003),
    // p2 UART L3: [0] identity leaf (Device-nGnRnE, RW, XN, EL1 only)
    entry(0x2000, 0x0060_0000_0900_0c07),
    // p3 RAM/scratch L2: [0] -> p4, [1] -> p5, [0x80] -> p6 (scratch void)
    entry(0x3000, 0x0000_0000_4020_4003),
    entry(0x3008, 0x0000_0000_4020_5003),
    entry(0x3400, 0x0000_0000_4020_6003),
    // p4 image L3: [0x80,0x84) RX
    entry(0x4400, 0x0040_0000_4008_0f83),
    entry(0x4408, 0x0040_0000_4008_1f83),
    entry(0x4410, 0x0040_0000_4008_2f83),
    entry(0x4418, 0x0040_0000_4008_3f83),
    // p4 image L3: [0x84] RO
    entry(0x4420, 0x0060_0000_4008_4f83),
    // p4 image L3: [0x85,0x96) RW (data, BSS, stack)
    entry(0x4428, 0x0060_0000_4008_5f03),
    entry(0x4430, 0x0060_0000_4008_6f03),
    entry(0x4438, 0x0060_0000_4008_7f03),
    entry(0x4440, 0x0060_0000_4008_8f03),
    entry(0x4448, 0x0060_0000_4008_9f03),
    entry(0x4450, 0x0060_0000_4008_af03),
    entry(0x4458, 0x0060_0000_4008_bf03),
    entry(0x4460, 0x0060_0000_4008_cf03),
    entry(0x4468, 0x0060_0000_4008_df03),
    entry(0x4470, 0x0060_0000_4008_ef03),
    entry(0x4478, 0x0060_0000_4008_ff03),
    entry(0x4480, 0x0060_0000_4009_0f03),
    entry(0x4488, 0x0060_0000_4009_1f03),
    entry(0x4490, 0x0060_0000_4009_2f03),
    entry(0x4498, 0x0060_0000_4009_3f03),
    entry(0x44a0, 0x0060_0000_4009_4f03),
    entry(0x44a8, 0x0060_0000_4009_5f03),
    // p5 arena L3: [0,7) identity RW, no alias to pool or scratch
    entry(0x5000, 0x0060_0000_4020_0f03),
    entry(0x5008, 0x0060_0000_4020_1f03),
    entry(0x5010, 0x0060_0000_4020_2f03),
    entry(0x5018, 0x0060_0000_4020_3f03),
    entry(0x5020, 0x0060_0000_4020_4f03),
    entry(0x5028, 0x0060_0000_4020_5f03),
    entry(0x5030, 0x0060_0000_4020_6f03),
];

// --- RW data and BSS ---------------------------------------------------------

/// Initialized RW data: one word, file-backed in the RW LOAD and observed
/// after the switch.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub static mut M2B_DATA_WORD: u64 = DATA_WORD;

/// BSS: the entry assembly zeroes `[__bss_start, __bss_end)` explicitly and
/// the post-switch path requires every word to still be zero.
#[allow(dead_code)]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub static mut M2B_BSS_WORDS: [u64; 8] = [0; 8];

// --- Linker symbols and private assembly ------------------------------------

unsafe extern "C" {
    static __image_start: u8;
    static __image_end: u8;
    static __stack_top: u8;
    static __bss_start: u8;
    static __bss_end: u8;
    static __m2b_vectors: u8;
    static __m2b_marker: u8;

    /// `start.s`: zero the arena and apply the fixed description.
    fn m2b_write_tables(entries: *const TableEntry, count: u64);
    /// `start.s`: compare the actual arena words to the fixed description.
    fn m2b_scan(base: u64, length: u64, entries: *const TableEntry, count: u64) -> u64;
}

#[panic_handler]
fn panic(_info: &PanicInfo<'_>) -> ! {
    park()
}

fn park() -> ! {
    loop {
        // SAFETY: `wfe` at EL1 has no memory operand and cannot fault. The loop
        // is the documented terminal state; execution never continues.
        unsafe {
            core::arch::asm!("wfe", options(nomem, nostack, preserves_flags));
        }
    }
}

/// Address of a linked symbol, made opaque so the linked-bounds checks are
/// executed rather than constant-folded away.
#[inline(never)]
fn linked<T>(symbol: *const T) -> u64 {
    core::hint::black_box(symbol as u64)
}

#[inline(never)]
fn read_u64(address: u64) -> u64 {
    // SAFETY: every caller passes an address inside the linked image, the
    // fixed descriptor page or the fixed table arena; all are mapped in the
    // pre-switch identity view and 8-byte aligned. Volatile keeps the reads.
    unsafe { core::ptr::read_volatile(address as *const u64) }
}

/// Entry preflight, called once from `_start` after the cold checks, VBAR
/// install, the one GIC read, stack setup and BSS initialization. The bounds
/// it checks are linked constants; they bound this function's own effects (the
/// table write and the arena scan), not the earlier stack and BSS stores.
///
/// Returns 0 on success; every non-zero value parks the image. No diagnostics
/// exist before the post-switch UART programming, so failure is silent.
#[unsafe(no_mangle)]
pub extern "C" fn m2b_preflight() -> u64 {
    let start = linked(addr_of!(__image_start));
    let end = linked(addr_of!(__image_end));
    let stack_top = linked(addr_of!(__stack_top));
    let vectors = linked(addr_of!(__m2b_vectors));
    let bss_start = linked(addr_of!(__bss_start));
    let bss_end = linked(addr_of!(__bss_end));
    let desc_addr = linked(addr_of!(M2B_DESCRIPTOR));
    let entries_addr = linked(addr_of!(M2B_TABLE_ENTRIES));
    let marker_addr = linked(addr_of!(__m2b_marker));

    // Linked bounds, re-checked before this function's own effects: the arena
    // table write and the 16-page readback below. The stack was established
    // and BSS zeroed earlier in `_start`, under its own pre-store bound, the
    // linker ASSERTs and the static check; this function does not and cannot
    // establish those facts before those writes.
    if start != IMAGE_START || end != IMAGE_END || stack_top != STACK_TOP {
        return 1;
    }
    if vectors != VECTORS {
        return 2;
    }
    if desc_addr != DESCRIPTOR_ADDR {
        return 3;
    }
    if marker_addr < RO_START || marker_addr >= RO_END {
        return 4;
    }
    if bss_start % 8 != 0 || bss_end % 8 != 0 || bss_start > bss_end {
        return 5;
    }
    if entries_addr < RO_START || entries_addr + TABLE_BYTES > RO_END {
        return 6;
    }

    if !descriptor_ok(desc_addr, start, end) {
        return 7;
    }

    // The linked table description is a fixed, bounded, read-only array.
    let table: &[TableEntry; TABLE_ENTRIES] = unsafe { &*addr_of!(M2B_TABLE_ENTRIES) };
    if !entries_ok(table, entries_addr) {
        return 8;
    }

    // Build the table, then read every one of the 8,192 actual arena words
    // back against the description, including the spare pages as zeros.
    unsafe {
        m2b_write_tables(table.as_ptr(), TABLE_ENTRIES as u64);
    }
    let scanned = unsafe {
        m2b_scan(
            ARENA_START,
            ARENA_END - ARENA_START,
            table.as_ptr(),
            TABLE_ENTRIES as u64,
        )
    };
    if scanned != 0 {
        return 9;
    }

    0
}

fn descriptor_ok(addr: u64, image_lo: u64, image_hi: u64) -> bool {
    if addr != DESCRIPTOR_ADDR {
        return false;
    }
    // Ceiling and size before any indexing: a malformed length rejects.
    if read_u64(addr + 32) != DESC_BYTES {
        return false;
    }
    let mut d = [0u64; DESC_WORDS];
    for (i, word) in d.iter_mut().enumerate() {
        *word = read_u64(addr + (i as u64) * 8);
    }

    if d[0] != MAGIC || d[1] != 1 {
        return false;
    }
    if d[2] != PROFILE_LO || d[3] != PROFILE_HI || d[4] != DESC_BYTES {
        return false;
    }
    // Inert C1 manifest fields: compared, never executed.
    if d[5] != ROLE_COMPOSITION_ROOT
        || d[6] != HOLDER_ALLOCATOR
        || d[7] != SCRATCH_SPACE_RESOURCE
        || d[8] != SCRATCH_SPACE_RIGHTS
    {
        return false;
    }

    if d[9] != RAM_LO || d[10] != RAM_HI {
        return false;
    }
    if d[11] != PREFIX_LO || d[12] != PREFIX_HI {
        return false;
    }
    // The raw image span equals the actual linked bounds, not a substitute.
    if d[13] != image_lo || d[14] != image_hi {
        return false;
    }
    if d[13] != IMAGE_START || d[14] != IMAGE_END {
        return false;
    }
    if d[15] != ARENA_START || d[16] != ARENA_END {
        return false;
    }
    if d[17] != POOL_LO || d[18] != POOL_HI {
        return false;
    }
    if d[19] != NON_RAM_COUNT {
        return false;
    }

    // Every declared span is page aligned and the fixed set is exact. The
    // list is ordered and pairwise disjoint; no non-RAM span may intersect
    // the declared RAM bank, and the CXL window stays an exclusion only.
    let aligned = |value: u64| value % 0x1000 == 0;
    if !aligned(RAM_LO)
        || !aligned(RAM_HI)
        || !aligned(PREFIX_LO)
        || !aligned(PREFIX_HI)
        || !aligned(image_lo)
        || !aligned(image_hi)
        || !aligned(ARENA_START)
        || !aligned(ARENA_END)
        || !aligned(POOL_LO)
        || !aligned(POOL_HI)
    {
        return false;
    }
    let mut previous_hi = 0u64;
    for (i, &(lo, hi)) in NON_RAM.iter().enumerate() {
        let index = 20 + i * 2;
        if d[index] != lo || d[index + 1] != hi {
            return false;
        }
        if !aligned(lo) || !aligned(hi) || lo >= hi {
            return false;
        }
        if i > 0 && lo < previous_hi {
            return false;
        }
        if lo < RAM_HI && hi > RAM_LO {
            return false;
        }
        previous_hi = hi;
    }

    // Planner geometry: prefix abuts the image, the image/tables/pool lie
    // inside the bank, and the carve-outs are pairwise disjoint (adjacent
    // endpoints allowed). Only the image end varies in the pinned geometry.
    if PREFIX_HI != IMAGE_START || IMAGE_END != STACK_TOP || STACK_BOTTOM != 0x4008_6000 {
        return false;
    }
    if IMAGE_START < RAM_LO || IMAGE_END > RAM_HI || IMAGE_END > ARENA_START {
        return false;
    }
    if ARENA_START < RAM_LO || ARENA_END > RAM_HI || ARENA_END > POOL_LO {
        return false;
    }
    if POOL_LO < RAM_LO || POOL_HI > RAM_HI {
        return false;
    }

    true
}

fn entries_ok(entries: &[TableEntry; TABLE_ENTRIES], addr: u64) -> bool {
    if addr < RO_START || addr + TABLE_BYTES > RO_END {
        return false;
    }
    let mut previous = None;
    for item in entries {
        if item.reserved != 0 {
            return false;
        }
        let offset = item.offset as u64;
        // Only the first six pages may be written: p6 (scratch) and the spare
        // pages p7..p15 must stay exactly zero.
        if offset % 8 != 0 || offset >= 0x6000 {
            return false;
        }
        if let Some(previous) = previous {
            if offset <= previous {
                return false;
            }
        }
        previous = Some(offset);
        // p0/p1/p3 hold next-level table pointers, p2/p4/p5 hold leaves.
        let ok = match offset >> 12 {
            0 | 1 | 3 => link_value_ok(item.value),
            2 | 4 | 5 => entry_value_ok(item.value),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

/// One next-level table pointer: `next_PA | 3` with no table attributes, no
/// block encoding and an output page inside the private arena.
fn link_value_ok(value: u64) -> bool {
    if value & 0xfff != 0x3 {
        return false;
    }
    let pa = value & 0x0000_ffff_ffff_f000;
    pa >= ARENA_START && pa < ARENA_END && pa != ARENA_START
}

/// One fixed link/leaf value. This is the guest's structural gate, not the
/// complete exact-pattern oracle: the host static check decodes every entry
/// against the contract independently. Here: no block descriptor, no EL0
/// access, EL1-only permissions, XN, output only in the image, the active
/// arena pages or the PL011, and no pool/scratch/prefix/other MMIO output.
fn entry_value_ok(value: u64) -> bool {
    if value & 0x3 != 0x3 {
        return false;
    }
    if value & (0xf << 48) != 0 {
        return false;
    }
    if value & (1 << 6) != 0 {
        return false;
    }
    if value & (1 << 10) == 0 || value & (1 << 11) == 0 {
        return false;
    }
    if value & (1 << 54) == 0 {
        return false;
    }
    let pa = value & 0x0000_ffff_ffff_f000;
    let image = pa >= IMAGE_START && pa < IMAGE_END;
    let arena = pa >= ARENA_START && pa < ACTIVE_END;
    let uart = pa >= 0x0900_0000 && pa < 0x0900_1000;
    if !image && !arena && !uart {
        return false;
    }
    // PXN everywhere except the four EL1 RX image pages.
    let rx = image && pa < RO_START;
    if (value & (1 << 53) != 0) != !rx {
        return false;
    }
    let attr = (value >> 2) & 0x7;
    let shareability = (value >> 8) & 0x3;
    let ap2 = (value >> 7) & 1;
    if uart {
        attr == 1 && shareability == 0 && ap2 == 0
    } else if pa < RO_END {
        // RX and RO image pages are read-only; RW image data and the arena
        // table pages are writable.
        attr == 0 && shareability == 3 && ap2 == 1
    } else {
        attr == 0 && shareability == 3 && ap2 == 0
    }
}
