//! The M2b frame-pool probe: one fixed regime, two pool pages, one window.
//!
//! # What this module does, in order
//!
//! 1. Checks the boot contract it was handed (EL1h, affinity 0, one core, DAIF
//!    masked) and the CPU's support for the 4 KiB translation granule.
//! 2. Builds five fixed page tables in the reserved arena at `0x4020_0000`: an
//!    identity map of the image and the rest of the admitted bank, one Device
//!    block for the PL011, a leaf table for the image pages with per-page
//!    permissions, and one leaf table for the scratch window's 2 MiB slice whose
//!    only managed entry starts invalid. Block 32 of the bank -- the two pool
//!    pages -- is deliberately invalid, so the pool has no identity or direct
//!    mapping at any point. Every store is read back before the MMU is enabled.
//! 3. Installs the sixteen-entry vector table (fifteen terminal entries and one
//!    recoverable current-EL synchronous entry), checks every slot offset and
//!    reads VBAR_EL1 back.
//! 4. Enables the regime in the reviewed assembly, reads MAIR/TCR/TTBR0/TTBR1/
//!    SCTLR back, and re-reads the pool block and the scratch leaf to confirm
//!    they are invalid.
//! 5. Runs the section 4 sequence through the host-checked `frame_pool` model:
//!    every ledger decision (reserve, report, withdraw, acknowledge, scrub pass,
//!    allocation) is the model's, and every store and load reported to the
//!    runner is the real one through the live mapping. Each install reads the
//!    published descriptor back and requires its output PA and permission bits
//!    to be exactly the intended ones.
//! 6. After the A/B observations, withdraws the final window mapping, performs
//!    one deliberate read of the now-withdrawn VA through the pinned
//!    `__m2bf_probe_read`, and requires the recoverable current-EL synchronous
//!    vector to record exactly the expected ESR/FAR and resume at ELR_EL1 + 4.
//! 7. Prints the exact observations and powers the machine off with PSCI.
//!
//! # Failure containment
//!
//! Fifteen of the sixteen exception vectors are terminal, and so is every
//! synchronous exception the one recoverable vector refuses. An unexpected
//! fault raised by the interrupted context (including a scratch access with no
//! valid leaf), a refused ledger request, a descriptor readback mismatch, a
//! value other than the expected marker, or a non-zero word after the scrub all
//! reach the panic banner and PSCI off. The one exception is the current-EL
//! SP_ELx synchronous slot at `VBAR_EL1 + 0x200`: it captures the interrupted
//! context and records the five special registers in the pinned
//! `__m2bf_exception_record`, then resumes at ELR_EL1 + 4 only when ESR_EL1,
//! FAR_EL1 and ELR_EL1 are exactly the one deliberate fault of the negative
//! phase (a translation-fault read of the withdrawn window VA at
//! `__m2bf_probe_read`). Any other synchronous exception of the interrupted
//! context is a fail-stop through `m2bf_unexpected`. No vector is a general
//! dispatcher and nothing here restores a task context.
//!
//! That claim has one boundary, stated rather than hidden: a fault raised by the
//! recoverable vector's own capture stores or frame subtraction is not covered.
//! Whatever address such a fault is taken from, the nested entry would have to
//! save a frame somewhere again before any of this code runs, so the image has
//! no bootstrap for it; the observed result is a recursive entry that never
//! reaches the banner unless the nested frame can be written.
//!
//! # Trust
//!
//! Unproved, in `docs/m2b-frame-pool.md`: the table contents are reviewed Rust
//! constants, the leaf and MMU-enable assembly is reviewed line by line, and the
//! architecture behaviour (descriptor fields, TCR/MAIR/SCTLR effects, TLBI
//! completion, page-table walk coherency) is external specification, not a
//! proof. A passing run establishes the observed same-VA/different-PA path and
//! scrub/reissue in this one launch; it does not prove that QEMU retained a stale
//! TLB entry, that removing barriers would fail, silicon behaviour, or physical
//! isolation at EL1.

#![allow(unsafe_code)]

use core::arch::{asm, global_asm};
use core::fmt::Write as _;
use core::panic::PanicInfo;
use core::ptr::{addr_of, addr_of_mut};

use arch_aarch64::console::Uart;
use arch_aarch64::{cpu, emergency, psci};
use frame_pool::{
    Ack, Frame, Grant, Mapping, Pe, Perms, Pool, Receipt, Refusal, Scrub, ScrubPass, Space,
    WINDOW_VA,
};

global_asm!(include_str!("vectors.s"));
global_asm!(include_str!("leaf.s"));

// --- Symbols defined by the assembly and the linker script ------------------

unsafe extern "C" {
    static __m2bf_vectors: u8;
    static __m2bf_vector_sp0_sync: u8;
    static __m2bf_vector_sp0_irq: u8;
    static __m2bf_vector_sp0_fiq: u8;
    static __m2bf_vector_sp0_serror: u8;
    static __m2bf_vector_spx_sync: u8;
    static __m2bf_vector_spx_irq: u8;
    static __m2bf_vector_spx_fiq: u8;
    static __m2bf_vector_spx_serror: u8;
    static __m2bf_vector_lower_a64_sync: u8;
    static __m2bf_vector_lower_a64_irq: u8;
    static __m2bf_vector_lower_a64_fiq: u8;
    static __m2bf_vector_lower_a64_serror: u8;
    static __m2bf_vector_lower_a32_sync: u8;
    static __m2bf_vector_lower_a32_irq: u8;
    static __m2bf_vector_lower_a32_fiq: u8;
    static __m2bf_vector_lower_a32_serror: u8;
    static __image_start: u8;
    static __image_end: u8;
    static __stack_bottom: u8;
    static __stack_top: u8;
    static __m2bf_tables: u8;
    static __m2bf_tables_end: u8;
    static mut __m2bf_exception_record: u8;
    fn __m2bf_enable_mmu(l1: u64, mair: u64, tcr: u64);
    fn __m2bf_publish_leaf(leaf: u64, descriptor: u64);
    fn __m2bf_withdraw_leaf(leaf: u64);
    fn __m2bf_probe_read(va: u64) -> u64;
}

// --- Fixed addresses and contract values (link-time asserted) ---------------

const PANIC_BANNER: &str = "¡AY KERUBA!";

/// Retained in .rodata so the runner can prove which build it booted. It is
/// never printed.
const MODE_MARKER: &str = "M2b frame-pool scratch probe";

const DAIF_ALL: u64 = 0x3c0;

/// The image envelope, from the linker script and `docs/m2b-platform.md`.
const IMAGE_BASE: u64 = 0x0000_0000_4008_0000;
const VECTORS_ADDR: u64 = 0x0000_0000_4008_1000;
const TEXT_END: u64 = 0x0000_0000_4008_8000;
const RO_BASE: u64 = 0x0000_0000_4008_8000;
const RW_LO: u64 = 0x0000_0000_4008_c000;
const STACK_LO: u64 = 0x0000_0000_4009_4000;
const IMAGE_END: u64 = 0x0000_0000_400a_4000;

// The four image segments are contiguous by construction; pin that here so a
// constant edit cannot silently leave a hole the tables would land in.
const _: () = assert!(TEXT_END == RO_BASE);
const _: () = assert!(RO_BASE + 0x4000 == RW_LO);
const _: () = assert!(RW_LO + 0x8000 == STACK_LO);
const _: () = assert!(STACK_LO + 0x10000 == IMAGE_END);

/// The reserved tables arena (`docs/m2b-platform.md` section 2).
const TABLES_LO: u64 = 0x0000_0000_4020_0000;
const TABLES_HI: u64 = 0x0000_0000_4021_0000;

/// The pinned exception record placed by `linker.ld` below the stack. It holds
/// the five captured special registers at the same offsets as the capture
/// frame in `crates/el0-sync-capture/src/capture.S`. Only the specials are
/// copied; the interrupted GPRs stay on the handler's stack frame.
const RECORD_ADDR: u64 = 0x0000_0000_4009_3000;
const RECORD_BYTES: u64 = 0x120;
const RECORD_ELR: usize = 0x100;
const RECORD_SPSR: usize = 0x108;
const RECORD_ESR: usize = 0x110;
const RECORD_FAR: usize = 0x118;

/// The exact syndrome the negative phase requires: a current-EL data abort
/// (EC=0x25), IL=1 for the 32-bit instruction, translation fault level 3
/// (DFSC=0b000111), on a read (WnR=0). The handler hard-codes the same value in
/// assembly; the two are the same contract and print the same line.
const EXPECTED_FAULT_ESR: u64 = 0x9600_0007;
const EL1H_MODE: u64 = 0b0101;

const RAM_BASE: u64 = 0x0000_0000_4000_0000;
const RAM_BLOCKS: usize = 64;
/// Level 2 block index of `[0x4400_0000, 0x4420_0000)`: the pool, kept invalid.
const POOL_BLOCK_INDEX: usize = 32;
const UART_BLOCK_INDEX: usize = 72;
const UART_PA: u64 = 0x0000_0000_0900_0000;
const SCRATCH_L2_INDEX: usize = 128;

const MAIR_EL1_VALUE: u64 = 0x00ff;
const TCR_EL1_VALUE: u64 = 0xb590_3519;

const ID_AA64MMFR0_TGRAN4_SHIFT: u32 = 28;
const ID_AA64MMFR0_TGRAN4_MASK: u64 = 0xf << ID_AA64MMFR0_TGRAN4_SHIFT;
const SCTLR_M: u64 = 1 << 0;
const SCTLR_C: u64 = 1 << 2;
const SCTLR_I: u64 = 1 << 12;
const SCTLR_WXN: u64 = 1 << 19;
const SCTLR_MUST_BE_CLEAR: u64 = (1 << 1) | (1 << 3) | (1 << 4) | (1 << 25) | (1 << 26);
const SCTLR_MUST_BE_SET: u64 = SCTLR_M | SCTLR_C | SCTLR_I | SCTLR_WXN;

// --- Translation-table descriptor encoding ---------------------------------

const ATTR_NORMAL: u64 = 0; // MAIR attr0: Normal WB non-transient RA/WA
const ATTR_DEVICE: u64 = 1 << 2; // MAIR attr1: Device-nGnRnE
const SH_INNER: u64 = 0b11 << 8;
const AF: u64 = 1 << 10;
const AP_EL1_RW: u64 = 0b00 << 6;
const AP_EL1_RO: u64 = 0b10 << 6;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;

const DESC_BLOCK: u64 = 0b01;
/// At levels 0-2 the low bits `0b11` mean *table*, not block; only level 3's
/// `0b11` is a page. The encodings are equal, the roles are not, so the table
/// descriptor is named separately and used only where a table is meant.
const DESC_TABLE: u64 = 0b11;
const DESC_PAGE: u64 = 0b11;

const RAM_BLOCK: u64 = DESC_BLOCK | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RW | PXN | UXN;
const DEVICE_BLOCK: u64 = DESC_BLOCK | ATTR_DEVICE | AF | AP_EL1_RW | PXN | UXN;
/// EL1 read-only executable: PXN clear, UXN set, AP read-only at EL1.
const PAGE_KERNEL_TEXT: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RO | UXN;
const PAGE_KERNEL_RO: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RO | PXN | UXN;
const PAGE_KERNEL_RW: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RW | PXN | UXN;

// Pin the exact encodings the contract documents; a field edit that changes one
// of them must be a deliberate contract change, not a silent shift.
const _: () = assert!(RAM_BLOCK == 0x0060_0000_0000_0701);
const _: () = assert!(DEVICE_BLOCK == 0x0060_0000_0000_0405);
const _: () = assert!(PAGE_KERNEL_TEXT == 0x0040_0000_0000_0783);
const _: () = assert!(PAGE_KERNEL_RO == 0x0060_0000_0000_0783);
const _: () = assert!(PAGE_KERNEL_RW == 0x0060_0000_0000_0703);
// The scratch leaf is EL1-only (AP[2:1] = 0b00 or 0b10), execute-never, and the
// provider's write permission is the strongest this image can install.
const _: () = assert!(PAGE_KERNEL_RW & (0b11 << 6) == 0);
const _: () = assert!(PAGE_KERNEL_RO & (0b11 << 6) == AP_EL1_RO);
const _: () = assert!(PAGE_KERNEL_RW & (PXN | UXN) == PXN | UXN);
const _: () = assert!(PAGE_KERNEL_RO & (PXN | UXN) == PXN | UXN);

// --- Fixed page tables in the reserved arena --------------------------------

const TABLE_ENTRIES: usize = 512;
const TABLE_COUNT: usize = 5;

/// The five 4 KiB translation tables, consecutive pages. `repr(C, align(4096))`
/// makes every page's alignment (and therefore the physical address handed to
/// `TTBR0_EL1`) a type property.
/// One static, not five: the linker concatenates input fragments in its own
/// order, so five separate statics land in an order the source cannot pin (a
/// first attempt assumed source order and the `TTBR0_EL1` root ended up on the
/// second page).
#[repr(C, align(4096))]
struct Tables([[u64; TABLE_ENTRIES]; TABLE_COUNT]);

// The arena is fixed by the contract, so the tables live in a NOBITS section the
// linker script places at 0x4020_0000. The startup assembly zeroes only
// `[__bss_start, __bss_end)`, which stops before the arena; `build_tables`
// clears every entry and reads it back before the regime is enabled.
#[unsafe(link_section = ".m2bf.tables")]
static mut TABLES: Tables = Tables([[0; TABLE_ENTRIES]; TABLE_COUNT]);

/// Arena-page index of each table, in the order the linker script reserves.
const L1_PAGE: u64 = 0;
const L2_LOW_PAGE: u64 = 1;
const L2_RAM_PAGE: u64 = 2;
const L3_IMAGE_PAGE: u64 = 3;
const L3_SCRATCH_PAGE: u64 = 4;

/// Base address of the tables arena as linked, page checked.
fn tables_base() -> u64 {
    page_base(addr_of_mut!(TABLES).cast::<u8>())
}

// --- Probe identities and values -------------------------------------------

/// The one address-space instance and processing element this image models.
const SPACE_ID: u64 = 0;
const PE_ID: u8 = 0;

const A_MARKER: u64 = 0x4141_4141_4141_4141;
const B_MARKER: u64 = 0x4242_4242_4242_4242;
const FILL_BYTE: u8 = 0x41;
const PAGE_BYTES: usize = 4096;
const PAGE_WORDS: usize = PAGE_BYTES / 8;

// --- Composition entry point -----------------------------------------------

/// Composition entry point, called once from the reviewed M1 boot trampoline
/// (`arch_aarch64::boot::keruba_arch_entry`).
///
/// `#[unsafe(no_mangle)]` fixes the symbol the boot assembly reaches; the ABI is
/// contractually `extern "C" fn(Uart) -> !`, entered at EL1h with DAIF masked,
/// one core running, `.bss` zeroed, `SP_EL1` selected and a valid stack.
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(mut uart: Uart) -> ! {
    core::hint::black_box(MODE_MARKER.as_bytes());

    check_boot_contract();
    let _ = writeln!(
        uart,
        "M2B FRAME: boot ok, el={} daif_masked={} aff0={}",
        cpu::current_el(),
        yes(read_daif() & DAIF_ALL == DAIF_ALL),
        cpu::mpidr_aff0(),
    );
    uart.sync();

    let setup = prepare();
    if !setup.ok() {
        panic!("M2b frame: translation regime readback failed: {setup:?}");
    }
    let _ = writeln!(
        uart,
        "M2B FRAME: regime active, mair_ok={} tcr_ok={} ttbr0_ok={} ttbr1_zero={} \
         mmu_on={} wxn_set={} pool_unmapped={} scratch_leaf_invalid={}",
        yes(setup.mair_ok),
        yes(setup.tcr_ok),
        yes(setup.ttbr0_ok),
        yes(setup.ttbr1_zero),
        yes(setup.mmu_on),
        yes(setup.wxn_set),
        yes(setup.pool_unmapped),
        yes(setup.scratch_leaf_invalid),
    );
    uart.sync();

    let mut pool = Pool::new(Space(SPACE_ID), Pe(PE_ID));
    probe(&mut uart, &mut pool);

    // The A/B sequence is complete. The negative phase below still runs: the
    // completion line keeps its historical position so the first fifteen lines
    // stay an exact prefix of every later output.
    let _ = writeln!(uart, "M2B FRAME: probe complete, outcome=ab");
    uart.sync();

    negative_phase(&mut uart, &mut pool);
    psci::system_off()
}

// --- Boot contract ---------------------------------------------------------

fn check_boot_contract() {
    if cpu::current_el() != 1 {
        panic!("M2b frame: the image must enter at EL1");
    }
    if cpu::sp_sel() != 1 {
        panic!("M2b frame: SP_EL1 must be selected (EL1h)");
    }
    if cpu::mpidr_aff0() != 0 {
        panic!("M2b frame: only affinity 0 may run (QEMU -smp 1)");
    }
    if read_daif() & DAIF_ALL != DAIF_ALL {
        panic!("M2b frame: the translation regime must be installed with DAIF masked");
    }
}

// --- Fixed translation regime ----------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Setup {
    mair_ok: bool,
    tcr_ok: bool,
    ttbr0_ok: bool,
    ttbr1_zero: bool,
    mmu_on: bool,
    wxn_set: bool,
    pool_unmapped: bool,
    scratch_leaf_invalid: bool,
}

impl Setup {
    fn ok(&self) -> bool {
        self.mair_ok
            && self.tcr_ok
            && self.ttbr0_ok
            && self.ttbr1_zero
            && self.mmu_on
            && self.wxn_set
            && self.pool_unmapped
            && self.scratch_leaf_invalid
    }
}

/// Build the tables, install the vectors, enable the regime and read it all back.
fn prepare() -> Setup {
    let tgran4 = (read_id_aa64mmfr0() & ID_AA64MMFR0_TGRAN4_MASK) >> ID_AA64MMFR0_TGRAN4_SHIFT;
    if tgran4 != 0 {
        panic!(
            "M2b frame: the CPU does not support the 4 KiB translation granule: \
             ID_AA64MMFR0_EL1.TGran4={tgran4:#x}"
        );
    }
    if read_sctlr() & SCTLR_M != 0 {
        panic!("M2b frame: the MMU must be off before the fixed regime is installed");
    }

    let l1 = build_tables();

    let vbar = addr_of!(__m2bf_vectors) as u64;
    if vbar != VECTORS_ADDR || vbar & 0x7ff != 0 {
        panic!("M2b frame: vector table is at {vbar:#x}, not the 2 KiB aligned contract address");
    }
    check_vector_layout(vbar);
    let record = addr_of!(__m2bf_exception_record) as u64;
    if record != RECORD_ADDR || record & 0xf != 0 {
        panic!(
            "M2b frame: exception record is at {record:#x}, not the pinned, aligned {RECORD_ADDR:#x}"
        );
    }
    if record + RECORD_BYTES > STACK_LO {
        panic!(
            "M2b frame: exception record {record:#x}+{RECORD_BYTES:#x} overlaps the stack at {STACK_LO:#x}"
        );
    }
    write_vbar(vbar);
    isb();
    if read_vbar() != vbar {
        panic!("M2b frame: VBAR_EL1 readback does not match the installed vectors");
    }

    // SAFETY: the L1 table is page aligned, the tables describe an identity map
    // of the text we are executing and of the stack we are using, the vector
    // table is installed, and the fixed values are the contract's.
    unsafe { __m2bf_enable_mmu(l1, MAIR_EL1_VALUE, TCR_EL1_VALUE) };

    let l2_ram = tables_base() + L2_RAM_PAGE * 0x1000;
    let l3_scratch = tables_base() + L3_SCRATCH_PAGE * 0x1000;
    let sctlr = read_sctlr();
    Setup {
        mair_ok: read_mair() == MAIR_EL1_VALUE,
        tcr_ok: read_tcr() == TCR_EL1_VALUE,
        ttbr0_ok: read_ttbr0() == l1,
        ttbr1_zero: read_ttbr1() == 0,
        mmu_on: sctlr & SCTLR_M != 0,
        wxn_set: sctlr & SCTLR_MUST_BE_SET == SCTLR_MUST_BE_SET && sctlr & SCTLR_MUST_BE_CLEAR == 0,
        pool_unmapped: entry(l2_ram, POOL_BLOCK_INDEX) == 0,
        scratch_leaf_invalid: entry(l3_scratch, 0) == 0,
    }
}

fn build_tables() -> u64 {
    let base = tables_base();
    let l1 = base + L1_PAGE * 0x1000;
    let l2_low = base + L2_LOW_PAGE * 0x1000;
    let l2_ram = base + L2_RAM_PAGE * 0x1000;
    let l3_image = base + L3_IMAGE_PAGE * 0x1000;
    let l3_scratch = base + L3_SCRATCH_PAGE * 0x1000;

    // The five tables are consecutive pages of the reserved arena, in order.
    let order = [l1, l2_low, l2_ram, l3_image, l3_scratch];
    let mut index = 0;
    while index < order.len() {
        let expected = TABLES_LO + (index as u64) * 0x1000;
        if order[index] != expected {
            panic!(
                "M2b frame: table {index} is at {:#x}, not the arena contract address {expected:#x}",
                order[index]
            );
        }
        index += 1;
    }
    if addr_of!(__m2bf_tables) as u64 != TABLES_LO || addr_of!(__m2bf_tables_end) as u64 > TABLES_HI
    {
        panic!(
            "M2b frame: the tables section is not inside the arena: {:#x}..{:#x}",
            addr_of!(__m2bf_tables) as u64,
            addr_of!(__m2bf_tables_end) as u64,
        );
    }

    // The linked image envelope, which the runner checks statically as well.
    if addr_of!(__image_start) as u64 != IMAGE_BASE
        || addr_of!(__image_end) as u64 != IMAGE_END
        || addr_of!(__stack_top) as u64 != IMAGE_END
        || addr_of!(__stack_bottom) as u64 != STACK_LO
    {
        panic!(
            "M2b frame: the image envelope is {:#x}..{:#x} with stack {:#x}..{:#x}",
            addr_of!(__image_start) as u64,
            addr_of!(__image_end) as u64,
            addr_of!(__stack_bottom) as u64,
            addr_of!(__stack_top) as u64,
        );
    }

    for base in order {
        clear_table(base);
    }

    // Level 1: entry 0 covers 0..1 GiB (the UART block), entry 1 covers 1..2 GiB
    // (the admitted bank and the scratch window). Every other 512 GiB slice is
    // invalid.
    set_entry(l1, 0, l2_low | DESC_TABLE);
    set_entry(l1, 1, l2_ram | DESC_TABLE);

    // Level 2 low: one Device block for the PL011 and nothing else.
    set_entry(l2_low, UART_BLOCK_INDEX, UART_PA | DEVICE_BLOCK);

    // Level 2 RAM: block 0 is the image (a leaf table), block 32 is the pool and
    // stays invalid, and the rest of the admitted bank is Normal RW/NX identity
    // RAM. A block, not page leaves: the image pages get their own leaf table
    // and the remaining RAM has one permission set.
    set_entry(l2_ram, 0, l3_image | DESC_TABLE);
    let mut block = 1;
    while block < RAM_BLOCKS {
        if block != POOL_BLOCK_INDEX {
            set_entry(
                l2_ram,
                block,
                (RAM_BASE + ((block as u64) << 21)) | RAM_BLOCK,
            );
        }
        block += 1;
    }
    // The scratch window's 2 MiB slice gets one leaf table; its only managed
    // entry is index 0 (`0x5000_0000`) and starts invalid.
    set_entry(l2_ram, SCRATCH_L2_INDEX, l3_scratch | DESC_TABLE);

    // Level 3 image (`0x4000_0000`..`0x4020_0000`), page index 128 onwards.
    let mut page = 0;
    while page < 8 {
        set_entry(
            l3_image,
            128 + page,
            (IMAGE_BASE + ((page as u64) << 12)) | PAGE_KERNEL_TEXT,
        );
        page += 1;
    }
    page = 0;
    while page < 4 {
        set_entry(
            l3_image,
            136 + page,
            (RO_BASE + ((page as u64) << 12)) | PAGE_KERNEL_RO,
        );
        page += 1;
    }
    page = 0;
    while page < 8 {
        set_entry(
            l3_image,
            140 + page,
            (RW_LO + ((page as u64) << 12)) | PAGE_KERNEL_RW,
        );
        page += 1;
    }
    page = 0;
    while page < 16 {
        set_entry(
            l3_image,
            148 + page,
            (STACK_LO + ((page as u64) << 12)) | PAGE_KERNEL_RW,
        );
        page += 1;
    }

    l1
}

fn page_base(page: *mut u8) -> u64 {
    let base = page as u64;
    if base & 0xfff != 0 {
        panic!("M2b frame: a fixed page is not 4 KiB aligned");
    }
    if base >= 1 << 32 {
        panic!("M2b frame: a fixed page is outside the 32-bit physical address size");
    }
    base
}

fn clear_table(table: u64) {
    let entries = table as *mut u64;
    let mut index = 0;
    while index < TABLE_ENTRIES {
        // SAFETY: `table` is one fixed 4 KiB page and `index` is in bounds.
        unsafe { entries.add(index).write_volatile(0) };
        index += 1;
    }
    index = 0;
    while index < TABLE_ENTRIES {
        if entry(table, index) != 0 {
            panic!("M2b frame: a page-table entry did not read back as zero");
        }
        index += 1;
    }
}

fn set_entry(table: u64, index: usize, value: u64) {
    let entries = table as *mut u64;
    // SAFETY: `table` is one fixed 4 KiB page and `index` is in bounds.
    unsafe { entries.add(index).write_volatile(value) };
    if entry(table, index) != value {
        panic!("M2b frame: page-table entry {index} did not read back");
    }
}

fn entry(table: u64, index: usize) -> u64 {
    // SAFETY: `table` is one fixed 4 KiB page and `index` is in bounds; the
    // tables are identity mapped RW, so this read is valid before and after the
    // regime is enabled.
    unsafe { core::ptr::read_volatile((table as *const u64).add(index)) }
}

fn check_vector_layout(base: u64) {
    let slots: [(u64, u64); 16] = [
        (0x000, addr_of!(__m2bf_vector_sp0_sync) as u64),
        (0x080, addr_of!(__m2bf_vector_sp0_irq) as u64),
        (0x100, addr_of!(__m2bf_vector_sp0_fiq) as u64),
        (0x180, addr_of!(__m2bf_vector_sp0_serror) as u64),
        (0x200, addr_of!(__m2bf_vector_spx_sync) as u64),
        (0x280, addr_of!(__m2bf_vector_spx_irq) as u64),
        (0x300, addr_of!(__m2bf_vector_spx_fiq) as u64),
        (0x380, addr_of!(__m2bf_vector_spx_serror) as u64),
        (0x400, addr_of!(__m2bf_vector_lower_a64_sync) as u64),
        (0x480, addr_of!(__m2bf_vector_lower_a64_irq) as u64),
        (0x500, addr_of!(__m2bf_vector_lower_a64_fiq) as u64),
        (0x580, addr_of!(__m2bf_vector_lower_a64_serror) as u64),
        (0x600, addr_of!(__m2bf_vector_lower_a32_sync) as u64),
        (0x680, addr_of!(__m2bf_vector_lower_a32_irq) as u64),
        (0x700, addr_of!(__m2bf_vector_lower_a32_fiq) as u64),
        (0x780, addr_of!(__m2bf_vector_lower_a32_serror) as u64),
    ];
    for (offset, address) in slots {
        if address.wrapping_sub(base) != offset {
            panic!("M2b frame: vector slot {offset:#05x} is at {address:#x} (base {base:#x})");
        }
    }
}

// --- The section 4 sequence -------------------------------------------------

fn probe(uart: &mut Uart, pool: &mut Pool) {
    // Section 3: no pool page is clean until the private scrub path publishes
    // it. Both extents start uninitialized and unleased.
    let a_initial = initialize_extent(pool, Frame::A);
    log_init(uart, pool, Frame::A, a_initial);
    let b_initial = initialize_extent(pool, Frame::B);
    log_init(uart, pool, Frame::B, b_initial);

    // --- Step 1: seed B through the window, read it, retire that mapping.
    let b_write = map_window(pool, b_initial, Perms::ReadWrite);
    must(pool.write_word(b_write, 0, B_MARKER), "step1 write B");
    window_write(0, B_MARKER);
    let observed = window_read(0);
    if observed != B_MARKER {
        panic!("M2b frame: step1 B did not read back its seed: {observed:#x}");
    }
    cross_check(pool, b_write, 0, observed);
    let _ = writeln!(
        uart,
        "M2B FRAME: step1 B seed pa={:#x} va={:#x} rev={} word={:#x} load={:#x}",
        Frame::B.pa(),
        WINDOW_VA,
        b_write.revision.0,
        B_MARKER,
        observed,
    );
    uart.sync();
    let (b_seed_receipt, _b_seed_ack) = withdraw_ack(pool);
    let _ = writeln!(
        uart,
        "M2B FRAME: step1 B retired rev={}",
        b_seed_receipt.revision.0,
    );
    uart.sync();

    // --- Step 1: fill and check A with 0x41, then load its marker.
    let a_write = map_window(pool, a_initial, Perms::ReadWrite);
    must(pool.fill_page(a_write, FILL_BYTE), "step1 fill A");
    window_fill(FILL_BYTE);
    if !window_page_is(FILL_BYTE) {
        panic!("M2b frame: step1 A did not read back as a full 0x41 page");
    }
    let observed = window_read(0);
    if observed != A_MARKER {
        panic!("M2b frame: step1 A did not load its marker: {observed:#x}");
    }
    cross_check(pool, a_write, 0, observed);
    let _ = writeln!(
        uart,
        "M2B FRAME: step1 A fill pa={:#x} va={:#x} rev={} byte={:#x} page=yes load={:#x}",
        Frame::A.pa(),
        WINDOW_VA,
        a_write.revision.0,
        FILL_BYTE,
        observed,
    );
    uart.sync();

    // --- Step 2: revoke A, refuse stale authority, withdraw A, then install a
    // fresh read-only mapping of B at the same VA and offset.
    must(pool.revoke(a_initial), "step2 revoke A");
    must_refuse(
        pool.reserve(a_initial, Perms::ReadOnly),
        Refusal::StaleGrant,
        "step2 stale reserve",
    );
    must_refuse(
        pool.read_word(a_write, 0),
        Refusal::StaleGrant,
        "step2 stale read",
    );
    let _ = writeln!(
        uart,
        "M2B FRAME: step2 A revoked lease={} stale_reserve=StaleGrant stale_read=StaleGrant",
        a_initial.lease.0,
    );
    uart.sync();
    let (a_receipt, a_ack) = withdraw_ack(pool);
    let _ = writeln!(
        uart,
        "M2B FRAME: step2 A withdrawn rev={} ack=yes",
        a_receipt.revision.0,
    );
    uart.sync();

    // The fresh mapping is read-only and B was never initialized through the
    // window after this install: a stale A translation, zero, any other value or
    // a fault fails here.
    let b_read = map_window(pool, b_initial, Perms::ReadOnly);
    let observed = window_read(0);
    if observed != B_MARKER {
        panic!("M2b frame: step2 the fresh load at the same VA is {observed:#x}, not B's marker");
    }
    cross_check(pool, b_read, 0, observed);
    let _ = writeln!(
        uart,
        "M2B FRAME: step2 B remap pa={:#x} va={:#x} rev={} perms=ro load={:#x}",
        Frame::B.pa(),
        WINDOW_VA,
        b_read.revision.0,
        observed,
    );
    uart.sync();

    // --- Step 3: unmap B and keep its lease live; close and scrub A.
    let (b_unmap_receipt, _b_unmap_ack) = withdraw_ack(pool);
    if pool.grant(Frame::B) != Some(b_initial) {
        panic!("M2b frame: step3 B lost its lease across the unmap");
    }
    let _ = writeln!(
        uart,
        "M2B FRAME: step3 B unmapped rev={} lease={}",
        b_unmap_receipt.revision.0, b_initial.lease.0,
    );
    uart.sync();

    let pass = must(pool.scrub_open(a_ack, Frame::A), "step3 scrub A");
    let completion = provider_scrub(pool, pass);
    let _ = writeln!(
        uart,
        "M2B FRAME: step3 A scrub pa={:#x} bytes={} zero=yes",
        Frame::A.pa(),
        PAGE_BYTES,
    );
    uart.sync();

    // Reallocate the only eligible page: B is still leased, so the model's
    // allocation can only hand out A, and it must be a fresh identity.
    let a_new = must(pool.allocate(completion), "step3 allocate A");
    must_refuse(
        pool.revoke(a_initial),
        Refusal::StaleGrant,
        "step3 old A grant",
    );
    must_refuse(
        pool.acknowledge(a_receipt),
        Refusal::UnknownReceipt,
        "step3 old A receipt",
    );
    must_refuse(
        pool.read_word(a_write, 0),
        Refusal::NotMapped,
        "step3 old A mapping",
    );
    if a_new.incarnation == a_initial.incarnation || a_new.lease == a_initial.lease {
        panic!("M2b frame: step3 A was reissued with its old identity");
    }
    let _ = writeln!(
        uart,
        "M2B FRAME: step3 A reallocate inc={} lease={} old_inc={} old_lease={} \
         old_revoke=StaleGrant old_receipt=UnknownReceipt old_read=NotMapped",
        a_new.incarnation.0, a_new.lease.0, a_initial.incarnation.0, a_initial.lease.0,
    );
    uart.sync();

    // A full-page zero read through the fresh checked mapping.
    let a_zero = map_window(pool, a_new, Perms::ReadOnly);
    if !window_page_is(0) {
        panic!("M2b frame: step3 A is not a full page of zeroes");
    }
    cross_check(pool, a_zero, 0, 0);
    cross_check(pool, a_zero, PAGE_BYTES - 8, 0);
    let _ = writeln!(
        uart,
        "M2B FRAME: step3 A zero read pa={:#x} va={:#x} rev={} perms=ro words={} zero=yes",
        Frame::A.pa(),
        WINDOW_VA,
        a_zero.revision.0,
        PAGE_WORDS,
    );
    uart.sync();
}

/// The one deliberate fault, after the A/B sequence.
///
/// Withdraw the final read-only mapping through the model and the reviewed
/// leaf sequence, clear the pinned record, read the withdrawn VA through the
/// pinned two-instruction loader, and require the recoverable vector to have
/// recorded exactly the expected syndrome and an EL1h SPSR. The read does not
/// complete: the vector fixes ELR_EL1 to the instruction after the load and
/// erets, so the call returns with its argument still in x0 and the value is
/// ignored. Nothing here is a proof about faults in general.
fn negative_phase(uart: &mut Uart, pool: &mut Pool) {
    if cpu::current_el() != 1 || cpu::sp_sel() != 1 {
        panic!("M2b frame: the negative phase must run at EL1h (current-EL SP_ELx)");
    }

    // The ledger stays consistent: the last read-only mapping is withdrawn and
    // acknowledged through the same model rule the earlier steps use, and the
    // reviewed leaf sequence invalidates the translation before the access.
    let _ = withdraw_ack(pool);

    let record = record_base();
    record_write(record, RECORD_ELR, 0);
    record_write(record, RECORD_SPSR, 0);
    record_write(record, RECORD_ESR, 0);
    record_write(record, RECORD_FAR, 0);

    let _ = writeln!(
        uart,
        "M2B FRAME: fault access withdrawn va={:#x} spsel={}",
        WINDOW_VA,
        cpu::sp_sel(),
    );
    uart.sync();

    // SAFETY: the VA's leaf has just been invalidated with the reviewed
    // withdrawal sequence; the deliberate translation fault is recovered by the
    // vector, which resumes at the `ret` after the load.
    unsafe { __m2bf_probe_read(WINDOW_VA) };

    let elr = record_read(record, RECORD_ELR);
    let spsr = record_read(record, RECORD_SPSR);
    let esr = record_read(record, RECORD_ESR);
    let far = record_read(record, RECORD_FAR);

    if esr == 0 && far == 0 && elr == 0 {
        panic!("M2b frame: the withdrawn access did not fault; the record is empty");
    }
    if esr != EXPECTED_FAULT_ESR {
        panic!("M2b frame: captured ESR is {esr:#x}, expected {EXPECTED_FAULT_ESR:#x}");
    }
    if far != WINDOW_VA {
        panic!("M2b frame: captured FAR is {far:#x}, expected {WINDOW_VA:#x}");
    }
    let probe = __m2bf_probe_read as *const () as usize as u64;
    if elr != probe {
        panic!("M2b frame: captured ELR is {elr:#x}, not the pinned instruction {probe:#x}");
    }
    if spsr & 0xf != EL1H_MODE {
        panic!(
            "M2b frame: captured SPSR mode is {:#x}, not EL1h",
            spsr & 0xf
        );
    }

    // The full SPSR is printed, not just the mode: its flags are part of the
    // observed exception state, and the runner pins the whole value (section 6
    // of the contract says so). The ELR is the linked address of the pinned
    // fault site; the runner reads that label from the same image, so the pin is
    // consistency, not a contractual address.
    let _ = writeln!(
        uart,
        "M2B FRAME: fault recovered esr={esr:#x} far={far:#x} elr={elr:#x} spsr={spsr:#x}",
    );
    uart.sync();
}

/// Base of the pinned exception record as a raw `u64` pointer.
fn record_base() -> *mut u64 {
    addr_of!(__m2bf_exception_record) as *mut u64
}

fn record_read(base: *mut u64, offset: usize) -> u64 {
    // SAFETY: the record is one mapped 0x120-byte object at 0x4009_3000 and the
    // offsets are the pinned slot addresses.
    unsafe { base.add(offset / 8).read_volatile() }
}

fn record_write(base: *mut u64, offset: usize, value: u64) {
    // SAFETY: as `record_read`; the record is writable and the offsets are in it.
    unsafe { base.add(offset / 8).write_volatile(value) }
}

/// Initialize one never-scrubbed extent through the private scrub path.
fn initialize_extent(pool: &mut Pool, frame: Frame) -> Grant {
    let pass = must(pool.initialize_open(frame), "initialize_open");
    let completion = provider_scrub(pool, pass);
    must(
        pool.allocate(completion),
        "allocate after the initial scrub",
    )
}

/// The provider's exclusive scrub: map the frame at the window, zero all 4096
/// bytes, verify every word, retire that mapping with the withdrawal sequence,
/// and close the pass. The pass, not a grant, is what holds the window.
fn provider_scrub(pool: &mut Pool, pass: ScrubPass) -> Scrub {
    publish_leaf(pass.frame, Perms::ReadWrite);
    window_zero();
    if !window_page_is(0) {
        panic!("M2b frame: the scrub did not zero every byte");
    }
    withdraw_leaf();
    must(pool.scrub_close(pass), "scrub_close")
}

/// Reserve through the model, publish the real leaf, and report the install.
fn map_window(pool: &mut Pool, grant: Grant, perms: Perms) -> Mapping {
    let request = must(pool.reserve(grant, perms), "reserve");
    publish_leaf(grant.frame, perms);
    must(pool.publish(request), "publish")
}

/// Issue the provider's withdrawal sequence, then take the receipt and record
/// the ledger's single acknowledgement.
fn withdraw_ack(pool: &mut Pool) -> (Receipt, Ack) {
    withdraw_leaf();
    let receipt = must(pool.withdraw(), "withdraw");
    let ack = must(pool.acknowledge(receipt), "acknowledge");
    (receipt, ack)
}

/// The modelled page and the real one must agree. This is a consistency check,
/// not the value oracle: what the runner accepts is the hardware load printed in
/// the observation lines.
fn cross_check(pool: &Pool, mapping: Mapping, offset: usize, hardware: u64) {
    match pool.read_word(mapping, offset) {
        Ok(modelled) if modelled == hardware => {}
        Ok(modelled) => panic!(
            "M2b frame: ledger and hardware disagree at +{offset:#x}: {modelled:#x} != {hardware:#x}"
        ),
        Err(refusal) => panic!("M2b frame: the ledger refused its own mapping: {refusal:?}"),
    }
}

fn log_init(uart: &mut Uart, pool: &Pool, frame: Frame, grant: Grant) {
    if pool.page(frame).iter().any(|byte| *byte != 0) {
        panic!("M2b frame: the modelled page is not clean after its scrub");
    }
    let _ = writeln!(
        uart,
        "M2B FRAME: init {} pa={:#x} va={:#x} inc={} lease={} zero=yes",
        match frame {
            Frame::A => "A",
            Frame::B => "B",
        },
        frame.pa(),
        WINDOW_VA,
        grant.incarnation.0,
        grant.lease.0,
    );
    uart.sync();
}

// --- The live scratch window -------------------------------------------------

fn scratch_descriptor(frame: Frame, perms: Perms) -> u64 {
    let attrs = match perms {
        Perms::ReadWrite => PAGE_KERNEL_RW,
        Perms::ReadOnly => PAGE_KERNEL_RO,
    };
    frame.pa() | attrs
}

fn scratch_leaf() -> u64 {
    tables_base() + L3_SCRATCH_PAGE * 0x1000
}

/// One aligned 64-bit store plus `DSB ISHST; ISB`, then a readback of the
/// published descriptor against the intended frame and permissions.
fn publish_leaf(frame: Frame, perms: Perms) {
    let leaf = scratch_leaf();
    let intended = scratch_descriptor(frame, perms);
    // SAFETY: `leaf` is the base of the scratch leaf table (page aligned, entry
    // 0 = `0x5000_0000`), it is invalid before this call, and the helper issues
    // exactly one naturally aligned 64-bit store followed by the publication
    // barriers.
    unsafe { __m2bf_publish_leaf(leaf, intended) };
    let published = entry(leaf, 0);
    if published != intended {
        panic!("M2b frame: published scratch descriptor is {published:#x}, expected {intended:#x}");
    }
}

/// The broad local invalidation: `DSB ISH`, the invalid store,
/// `DSB ISHST; TLBI VMALLE1; DSB ISH; ISB`, then a readback of the leaf.
fn withdraw_leaf() {
    let leaf = scratch_leaf();
    // SAFETY: `leaf` is the scratch leaf table base; entry 0 currently holds a
    // valid descriptor that this sequence replaces with the invalid one, and no
    // scratch access is in flight.
    unsafe { __m2bf_withdraw_leaf(leaf) };
    let published = entry(leaf, 0);
    if published != 0 {
        panic!("M2b frame: the scratch descriptor is still {published:#x} after withdrawal");
    }
}

fn window_read(offset: usize) -> u64 {
    // SAFETY: the caller has published a scratch leaf for the whole page, and
    // `offset` is an aligned word inside it.
    unsafe { core::ptr::read_volatile((WINDOW_VA + offset as u64) as *const u64) }
}

fn window_write(offset: usize, value: u64) {
    // SAFETY: the caller has published a writable scratch leaf for the whole
    // page, and `offset` is an aligned word inside it.
    unsafe { core::ptr::write_volatile((WINDOW_VA + offset as u64) as *mut u64, value) }
}

fn window_fill(byte: u8) {
    let word = u64::from_le_bytes([byte; 8]);
    let mut offset = 0;
    while offset < PAGE_BYTES {
        window_write(offset, word);
        offset += 8;
    }
}

fn window_zero() {
    let mut offset = 0;
    while offset < PAGE_BYTES {
        window_write(offset, 0);
        offset += 8;
    }
}

/// True when every one of the 512 words of the mapped page is exactly `byte`
/// repeated eight times (so `0` means a full page of zeroes).
fn window_page_is(byte: u8) -> bool {
    let word = u64::from_le_bytes([byte; 8]);
    let mut offset = 0;
    while offset < PAGE_BYTES {
        if window_read(offset) != word {
            return false;
        }
        offset += 8;
    }
    true
}

// --- Fail-stop paths ---------------------------------------------------------

fn must<T>(result: Result<T, Refusal>, what: &str) -> T {
    match result {
        Ok(value) => value,
        Err(refusal) => panic!("M2b frame: {what} refused: {refusal:?}"),
    }
}

fn must_refuse<T>(result: Result<T, Refusal>, expected: Refusal, what: &str) {
    match result {
        Err(refusal) if refusal == expected => {}
        Err(refusal) => panic!("M2b frame: {what} refused with {refusal:?}, expected {expected:?}"),
        Ok(_) => panic!("M2b frame: {what} was accepted, expected {expected:?}"),
    }
}

/// Terminal path for every vector.
#[unsafe(no_mangle)]
extern "C" fn m2bf_unexpected(kind: u64) -> ! {
    panic!(
        "M2b frame: unexpected exception kind={} esr={:#x} elr={:#x} spsr={:#x} far={:#x}",
        kind,
        read_esr(),
        read_elr(),
        read_spsr(),
        read_far(),
    )
}

/// Terminal path when the MMU is already on before the fixed regime is installed.
#[unsafe(no_mangle)]
extern "C" fn m2bf_mmu_already_on() -> ! {
    panic!("M2b frame: the MMU was already enabled");
}

// --- System-register access ------------------------------------------------

macro_rules! read_sysreg {
    ($name:ident, $register:literal) => {
        fn $name() -> u64 {
            let value: u64;
            // SAFETY: the register is readable at EL1 and has no side effect.
            unsafe {
                asm!(concat!("mrs {}, ", $register), out(reg) value,
                     options(nomem, nostack, preserves_flags));
            }
            value
        }
    };
}

read_sysreg!(read_id_aa64mmfr0, "id_aa64mmfr0_el1");
read_sysreg!(read_sctlr, "sctlr_el1");
read_sysreg!(read_mair, "mair_el1");
read_sysreg!(read_tcr, "tcr_el1");
read_sysreg!(read_ttbr0, "ttbr0_el1");
read_sysreg!(read_ttbr1, "ttbr1_el1");
read_sysreg!(read_vbar, "vbar_el1");
read_sysreg!(read_esr, "esr_el1");
read_sysreg!(read_elr, "elr_el1");
read_sysreg!(read_spsr, "spsr_el1");
read_sysreg!(read_far, "far_el1");
read_sysreg!(read_daif, "daif");

fn write_vbar(value: u64) {
    // SAFETY: the address is the checked 2 KiB aligned vector block; installing
    // it before the regime is enabled is the contract.
    unsafe {
        asm!("msr vbar_el1, {vbar}", vbar = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn isb() {
    // SAFETY: `isb` is a context-synchronization barrier with no memory operand.
    unsafe {
        asm!("isb", options(nomem, nostack, preserves_flags));
    }
}

fn yes(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Panic banner instead of unwinding: the image links no unwinder and aborts
/// panics. The banner goes out through the reviewed M1 emergency path, the one
/// documented ambient console access, because a panic handler cannot receive the
/// `Uart` capability.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report(PANIC_BANNER, info)
}
