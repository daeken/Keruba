//! The M3 fixture probe: frozen pages at their VAs, one EL0 entry, one stop.
//!
//! # What this module does, in order
//!
//! 1. Checks the boot contract it was handed (EL1h, affinity 0, one core,
//!    DAIF masked) and the CPU's support for the 4 KiB translation granule.
//! 2. Requires `SCTLR_EL1.M=0`, keeps the whole boot value in
//!    `M3FP_BOOT_SCTLR` for the refusal banner, then copies the two generated
//!    pages from their named symbols into two 4 KiB-aligned `.bss` frames while
//!    every access is still Device-nGnRnE (no cache to make stale).
//! 3. Builds five fixed page tables in BSS: an identity map of the image and
//!    the rest of RAM, one Device block for the PL011 console, and one user
//!    region whose mapped pages are the code frame at `0x40_0000` and the stack
//!    frame at `0x42_0000`; `0x41_0000` stays invalid. Every store is read back.
//! 4. Installs the vector table, verifies all sixteen slot offsets, and reads
//!    VBAR_EL1 back.
//! 5. Enables the translation regime in the reviewed assembly (ordered
//!    `DSB SY; TLBI VMALLE1; DSB SY; ISB` before and after the writes), reads
//!    MAIR/TCR/TTBR0/TTBR1/SCTLR back, and then checks the machine-readable
//!    regime the tables actually installed: the two user entries only, the code
//!    entry with `UXN` clear and `AP[1]` set, the stack entry with `UXN` set,
//!    `L3_USER[1]` invalid, and every identity page EL1-only and execute-never.
//! 6. Reads both user pages back through their user VAs and compares all 4096
//!    bytes to the same two source symbols, and requires the entry and the
//!    first `svc` word explicitly.
//! 7. Prints the three pre-entry evidence lines and enters EL0 once through the
//!    self-checking transition leaf: `ELR_EL1=0x400078`, the scenario's
//!    `SP_EL0`/`SPSR_EL1`, all three read back and compared, every general
//!    register zeroed, `IC IALLU; DSB SY; ISB; ERET`.
//!
//! # Failure containment
//!
//! Every other slot (current-EL and lower-EL IRQ/FIQ/SError, lower-EL AArch32)
//! is a terminal stop carrying its kind. The lower-EL AArch64 synchronous slot
//! is one direct branch to the capture body; the body saves the protected frame
//! and calls the Rust stop, which compares exactly the nine gate fields plus the
//! captured `SPSR_EL1`/`SP_EL0` against the installed literals, prints one
//! banner line and powers the machine off. There is no service, no second entry
//! and no return to EL0.
//!
//! # Trust
//!
//! Unproved, in `docs/m3-fixture-probe.md`: the table contents are reviewed Rust
//! constants, the vectors, the capture body and the MMU-enable sequence are
//! reviewed line by line, and the architecture behaviour (descriptor fields,
//! TCR/MAIR/SCTLR effects, exception entry, ERET, the preferred return
//! addresses) is external specification, not a proof. Nothing here claims a
//! general EL0, isolation, ownership or Linux-ABI property.

#![allow(unsafe_code)]

use core::arch::{asm, global_asm};
use core::fmt::Write as _;
use core::panic::PanicInfo;
use core::ptr::{addr_of, addr_of_mut};
use core::sync::atomic::{AtomicU64, Ordering};

use arch_aarch64::console::Uart;
use arch_aarch64::{cpu, emergency};

global_asm!(include_str!("vectors.s"));

// The generator's output: the two page arrays and the gate vector, each one
// `#[used]` static in its own dedicated section. Never committed, never parsed
// here; `build.rs` re-hashes the emitted bytes before the image links.
include!(concat!(env!("OUT_DIR"), "/m3fp_pages.rs"));

// --- Symbols defined by the assembly and the linker script ------------------

unsafe extern "C" {
    static __m3fp_vectors: u8;
    static __m3fp_vector_sp0_sync: u8;
    static __m3fp_vector_sp0_irq: u8;
    static __m3fp_vector_sp0_fiq: u8;
    static __m3fp_vector_sp0_serror: u8;
    static __m3fp_vector_spx_sync: u8;
    static __m3fp_vector_spx_irq: u8;
    static __m3fp_vector_spx_fiq: u8;
    static __m3fp_vector_spx_serror: u8;
    static __m3fp_vector_lower_a64_sync: u8;
    static __m3fp_vector_lower_a64_irq: u8;
    static __m3fp_vector_lower_a64_fiq: u8;
    static __m3fp_vector_lower_a64_serror: u8;
    static __m3fp_vector_lower_a32_sync: u8;
    static __m3fp_vector_lower_a32_irq: u8;
    static __m3fp_vector_lower_a32_fiq: u8;
    static __m3fp_vector_lower_a32_serror: u8;
    fn m3f_enable_mmu(l1: u64, mair: u64, tcr: u64);
    fn m3f_entry_self_check(pc: u64, sp: u64, spsr: u64) -> !;
}

// --- Fixed addresses and contract values (link-time asserted) ---------------

const PANIC_BANNER: &str = "\u{a1}AY KERUBA!";
const DAIF_ALL: u64 = 0x3c0;

const IMAGE_BASE: u64 = 0x0000_0000_4008_0000;
const VECTORS_ADDR: u64 = 0x0000_0000_4008_1000;
const RX_END: u64 = 0x0000_0000_4008_8000;
const RO_BASE: u64 = 0x0000_0000_4008_8000;
/// The RW `PT_LOAD` starts one page after the R-only one ends, so the RO LOAD
/// holds the gate vector, the two generated pages and **two** pages of
/// `.rodata`: the panic and evidence strings for the whole boot path are live
/// code's operands and do not fit in a single page.
const RW_BASE: u64 = 0x0000_0000_4008_d000;
const RW_END: u64 = 0x0000_0000_4009_9000;

const RAM_BASE: u64 = 0x0000_0000_4000_0000;
const RAM_BLOCKS: usize = 64;
const UART_BLOCK_INDEX: usize = 72;
const UART_PA: u64 = 0x0000_0000_0900_0000;

/// The fixture's own load and entry virtual addresses, and its stack page.
const USER_CODE_VA: u64 = 0x0000_0000_0040_0000;
const USER_STACK_VA: u64 = 0x0000_0000_0040_2000;
const USER_GAP_VA: u64 = 0x0000_0000_0040_1000;
const ENTRY_PC: u64 = 0x0000_0000_0040_0078;
const USER_L2_INDEX: usize = 2;

/// The two literals a scenario may override; every other build uses the first.
#[cfg(feature = "sp-el0")]
const INSTALLED_SP: u64 = 0x0000_0000_0040_2f80;
#[cfg(not(feature = "sp-el0"))]
const INSTALLED_SP: u64 = 0x0000_0000_0040_2f70;
#[cfg(feature = "spsr-nzcv")]
const INSTALLED_SPSR: u64 = 0x0000_0000_8000_03c0;
#[cfg(not(feature = "spsr-nzcv"))]
const INSTALLED_SPSR: u64 = 0x3c0;

const SVC_SITE_OFFSET: u64 = 0x88;
const ENTRY_SITE_OFFSET: u64 = 0x78;

const MAIR_EL1_VALUE: u64 = 0x00ff;
const TCR_EL1_VALUE: u64 = 0xb590_3519;

const ID_AA64MMFR0_TGRAN4_SHIFT: u32 = 28;
const ID_AA64MMFR0_TGRAN4_MASK: u64 = 0xf << ID_AA64MMFR0_TGRAN4_SHIFT;
const SCTLR_M: u64 = 1 << 0;
const SCTLR_C: u64 = 1 << 2;
const SCTLR_I: u64 = 1 << 12;
const SCTLR_WXN: u64 = 1 << 19;
/// A | SA | SA0 | E0E | EE | UCI, bits 1, 3, 4, 24, 25 and 26. `E0E` shifts
/// explicit data accesses at EL0 to big-endian when set, so it is part of the
/// register contract rather than left to whatever the boot value happens to be.
const SCTLR_MUST_BE_CLEAR: u64 =
    (1 << 1) | (1 << 3) | (1 << 4) | (1 << 24) | (1 << 25) | (1 << 26);
const SCTLR_MUST_BE_SET: u64 = SCTLR_M | SCTLR_C | SCTLR_I | SCTLR_WXN;

const ATTR_NORMAL: u64 = 0; // MAIR attr0: Normal WB non-transient RA/WA
const ATTR_DEVICE: u64 = 1 << 2; // MAIR attr1: Device-nGnRnE
const SH_INNER: u64 = 0b11 << 8;
const AF: u64 = 1 << 10;
const AP_EL1_RW: u64 = 0b00 << 6;
const AP_EL0_RW: u64 = 0b01 << 6;
const AP_EL1_RO: u64 = 0b10 << 6;
const AP_EL0_RO: u64 = 0b11 << 6;
// `AP[1]` (bit 6) is the field that grants EL0 access; bit 7 is `AP[2]`,
// read-only. The constant is named for what it tests, not for its index, so a
// reader cannot mistake one for the other.
const AP_EL0_BIT: u64 = 1 << 6;
const NG: u64 = 1 << 11;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;

const DESC_BLOCK: u64 = 0b01;
const DESC_TABLE: u64 = 0b11;
const DESC_PAGE: u64 = 0b11;

const RAM_BLOCK: u64 = DESC_BLOCK | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RW | PXN | UXN;
const DEVICE_BLOCK: u64 = DESC_BLOCK | ATTR_DEVICE | AF | AP_EL1_RW | PXN | UXN;
const PAGE_KERNEL_TEXT: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RO | UXN;
const PAGE_KERNEL_RO: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RO | PXN | UXN;
const PAGE_KERNEL_RW: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL1_RW | PXN | UXN;
const PAGE_USER_CODE: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL0_RO | NG | PXN;
const PAGE_USER_RW: u64 = DESC_PAGE | ATTR_NORMAL | SH_INNER | AF | AP_EL0_RW | NG | PXN | UXN;

// The descriptor words are the published `kernel/m3-el0-probe` constants; the
// compile-time equality is what the runner re-derives from the object instead
// of trusting this file.
const _: () = assert!(RAM_BLOCK == 0x0060_0000_0000_0701);
const _: () = assert!(DEVICE_BLOCK == 0x0060_0000_0000_0405);
const _: () = assert!(PAGE_KERNEL_TEXT == 0x0040_0000_0000_0783);
const _: () = assert!(PAGE_KERNEL_RO == 0x0060_0000_0000_0783);
const _: () = assert!(PAGE_KERNEL_RW == 0x0060_0000_0000_0703);
const _: () = assert!(PAGE_USER_CODE == 0x0020_0000_0000_0fc3);
const _: () = assert!(PAGE_USER_RW == 0x0060_0000_0000_0f43);

// The user code page is EL0-readable and EL0-executable (`UXN` clear), and the
// stack page is EL0-writable and execute-never.
const _: () = assert!(PAGE_USER_CODE & AP_EL0_RO == AP_EL0_RO);
const _: () = assert!(PAGE_USER_CODE & UXN == 0);
const _: () = assert!(PAGE_USER_RW & UXN != 0);
// `AP_EL0_BIT` is `AP[1]`: set in both user descriptors, clear in every kernel
// one. Testing bit 7 would have fired on the read-only kernel text pages and
// passed on read/write ones - the inverted check the first linked build carried,
// which the optimizer proved always-panicking and used to delete the rest of
// the boot path (see docs/m3-fixture-probe.md).
const _: () = assert!(PAGE_USER_CODE & AP_EL0_BIT != 0);
const _: () = assert!(PAGE_USER_RW & AP_EL0_BIT != 0);
const _: () = assert!(PAGE_KERNEL_TEXT & AP_EL0_BIT == 0);
const _: () = assert!(PAGE_KERNEL_RO & AP_EL0_BIT == 0);
const _: () = assert!(PAGE_KERNEL_RW & AP_EL0_BIT == 0);
const _: () = assert!(RAM_BLOCK & AP_EL0_BIT == 0);
const _: () = assert!(DEVICE_BLOCK & AP_EL0_BIT == 0);

// The generated page source and the probe's literals must describe the same
// fixture. These are compile-time identities, not runtime checks.
const _: () = assert!(M3FP_PAGE_BYTES == 4096);
const _: () = assert!(M3FP_FIXTURE_LOAD_BYTES == 0xbb);
const _: () = assert!(M3FP_FIXTURE_LOAD_VA == USER_CODE_VA);
const _: () = assert!(M3FP_FIXTURE_ENTRY_VA == ENTRY_PC);
const _: () = assert!(M3FP_FIXTURE_SVC_ELR == ENTRY_PC + 0x14);
const _: () = assert!(M3FP_FIXTURE_SVC_ESR == (0x15u64 << 26) | (1 << 25));
const _: () = assert!(ENTRY_SITE_OFFSET + 0x10 == SVC_SITE_OFFSET);
const _: () = assert!(VECTORS_ADDR + 0x800 <= RX_END);

const TABLE_ENTRIES: usize = 512;

#[repr(C, align(4096))]
struct Table([u64; TABLE_ENTRIES]);

#[repr(C, align(4096))]
pub struct Frame(pub [u8; 4096]);

static mut L1: Table = Table([0; TABLE_ENTRIES]);
static mut L2_LOW: Table = Table([0; TABLE_ENTRIES]);
static mut L2_RAM: Table = Table([0; TABLE_ENTRIES]);
static mut L3_USER: Table = Table([0; TABLE_ENTRIES]);
static mut L3_IMAGE: Table = Table([0; TABLE_ENTRIES]);

/// The two copy destinations. They are `.bss` frames (no file bytes) inside the
/// RW LOAD; the user entries point at these symbols, never at the generated
/// source objects.
#[unsafe(no_mangle)]
static mut M3FP_CODE_FRAME: Frame = Frame([0; 4096]);
#[unsafe(no_mangle)]
static mut M3FP_STACK_FRAME: Frame = Frame([0; 4096]);

/// The whole `SCTLR_EL1` read once before the MMU is enabled. The refusal
/// banner reads this symbol instead of the register: the stop handler performs
/// no `mrs` at all.
#[unsafe(no_mangle)]
static M3FP_BOOT_SCTLR: AtomicU64 = AtomicU64::new(0);

// --- Build markers ----------------------------------------------------------
//
// One marker literal per build, selected by the discriminator feature. The
// runner refuses an image that lacks its own marker or holds another one.

#[cfg(feature = "svc-imm")]
const MODE_MARKER: &str = "M3 fixture probe: svc-imm";
#[cfg(all(feature = "wrong-site", not(feature = "svc-imm")))]
const MODE_MARKER: &str = "M3 fixture probe: wrong-site";
#[cfg(all(
    feature = "movz-x2",
    not(any(feature = "svc-imm", feature = "wrong-site"))
))]
const MODE_MARKER: &str = "M3 fixture probe: movz-x2";
#[cfg(all(
    feature = "movz-x8",
    not(any(feature = "svc-imm", feature = "wrong-site", feature = "movz-x2"))
))]
const MODE_MARKER: &str = "M3 fixture probe: movz-x8";
#[cfg(all(
    feature = "sp-el0",
    not(any(
        feature = "svc-imm",
        feature = "wrong-site",
        feature = "movz-x2",
        feature = "movz-x8"
    ))
))]
const MODE_MARKER: &str = "M3 fixture probe: sp-el0";
#[cfg(all(
    feature = "spsr-nzcv",
    not(any(
        feature = "svc-imm",
        feature = "wrong-site",
        feature = "movz-x2",
        feature = "movz-x8",
        feature = "sp-el0"
    ))
))]
const MODE_MARKER: &str = "M3 fixture probe: spsr-nzcv";
#[cfg(not(any(
    feature = "svc-imm",
    feature = "wrong-site",
    feature = "movz-x2",
    feature = "movz-x8",
    feature = "sp-el0",
    feature = "spsr-nzcv"
)))]
const MODE_MARKER: &str = "M3 fixture probe: fixture";

// --- Boot entry -------------------------------------------------------------

/// The composition entry point, reached from the M1 boot assembly
/// (`arch_aarch64::boot::keruba_arch_entry`).
#[unsafe(no_mangle)]
pub extern "C" fn keruba_kernel_main(mut uart: Uart) -> ! {
    // Retain the mode marker in .rodata so the runner can prove which build it
    // booted; it is never printed.
    core::hint::black_box(MODE_MARKER.as_bytes());

    check_boot_contract();

    let setup = prepare();
    if !setup.ok() {
        panic!("M3 fixture probe: translation regime readback failed: {setup:?}");
    }
    let _ = writeln!(
        uart,
        "M3 fixture probe: tables active, mair_ok={} tcr_ok={} ttbr0_ok={} \
         ttbr1_zero={}",
        yes(setup.mair_ok),
        yes(setup.tcr_ok),
        yes(setup.ttbr0_ok),
        yes(setup.ttbr1_zero),
    );
    let _ = writeln!(
        uart,
        "M3 fixture probe: pages read back, code={:#x} stack={:#x} sp={:#x}",
        USER_CODE_VA, USER_STACK_VA, INSTALLED_SP,
    );
    let _ = writeln!(
        uart,
        "M3 fixture probe: entering EL0 at {:#x} sp={:#x} spsr={:#x}",
        ENTRY_PC, INSTALLED_SP, INSTALLED_SPSR,
    );
    uart.sync();

    // SAFETY: the vectors are installed, the two frames are copied, mapped at
    // the user VAs with the compiled permissions, and the three literals are
    // this build's. The leaf never returns: the fixture's first `svc` takes the
    // terminal capture route, which prints the banner and powers off.
    unsafe { m3f_entry_self_check(ENTRY_PC, INSTALLED_SP, INSTALLED_SPSR) }
}

// --- Boot contract ---------------------------------------------------------

fn check_boot_contract() {
    if cpu::current_el() != 1 {
        panic!("M3 fixture probe: the image must enter at EL1");
    }
    if cpu::sp_sel() != 1 {
        panic!("M3 fixture probe: SP_EL1 must be selected (EL1h)");
    }
    if cpu::mpidr_aff0() != 0 {
        panic!("M3 fixture probe: only affinity 0 may run (QEMU -smp 1)");
    }
    if read_daif() & DAIF_ALL != DAIF_ALL {
        panic!("M3 fixture probe: the translation regime must be installed with DAIF masked");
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
}

impl Setup {
    fn ok(&self) -> bool {
        self.mair_ok
            && self.tcr_ok
            && self.ttbr0_ok
            && self.ttbr1_zero
            && self.mmu_on
            && self.wxn_set
    }
}

/// Build the tables, install the vectors, enable the regime, check it and read
/// both user pages back. Inlined into the boot function so the single
/// `M3FP_BOOT_SCTLR` store and the `m3f_enable_mmu` call are in one object with
/// their order visible.
#[inline(always)]
fn prepare() -> Setup {
    let tgran4 = (read_id_aa64mmfr0() & ID_AA64MMFR0_TGRAN4_MASK) >> ID_AA64MMFR0_TGRAN4_SHIFT;
    if tgran4 != 0 {
        panic!(
            "M3 fixture probe: the CPU does not support the 4 KiB translation \
             granule: ID_AA64MMFR0_EL1.TGran4={tgran4:#x}"
        );
    }
    let boot_sctlr = read_sctlr();
    if boot_sctlr & SCTLR_M != 0 {
        panic!("M3 fixture probe: SCTLR_EL1.M is already set");
    }
    // The one store to this symbol, before any code can enable the MMU. `C` and
    // `I` are deliberately not compared: the post-enable readback pins the
    // installed value, and the boot value is reported, not asserted.
    M3FP_BOOT_SCTLR.store(boot_sctlr, Ordering::Relaxed);

    // SAFETY: the two source pages are file-backed read-only statics and the two
    // frames are writable `.bss` pages; the MMU is still off, so every store is
    // Device-nGnRnE and there is no cache to make the later fetches stale.
    unsafe { m3f_copy_pages() };

    let l1 = build_tables();

    let vbar = addr_of!(__m3fp_vectors) as u64;
    if vbar != VECTORS_ADDR || vbar & 0x7ff != 0 {
        panic!("M3 fixture probe: vector table is at {vbar:#x}, not the 2 KiB aligned contract address");
    }
    check_vector_layout(vbar);
    write_vbar(vbar);
    isb();
    if read_vbar() != vbar {
        panic!("M3 fixture probe: VBAR_EL1 readback does not match the installed vectors");
    }

    // SAFETY: the L1 table is page aligned, the tables describe an identity map
    // of the text we are executing and of the stack we are using, the vector
    // table is installed, and the fixed values are the contract's.
    unsafe { m3f_enable_mmu(l1, MAIR_EL1_VALUE, TCR_EL1_VALUE) };

    let sctlr = read_sctlr();
    let setup = Setup {
        mair_ok: read_mair() == MAIR_EL1_VALUE,
        tcr_ok: read_tcr() == TCR_EL1_VALUE,
        ttbr0_ok: read_ttbr0() == l1,
        ttbr1_zero: read_ttbr1() == 0,
        mmu_on: sctlr & SCTLR_M != 0,
        wxn_set: sctlr & SCTLR_MUST_BE_SET == SCTLR_MUST_BE_SET
            && sctlr & SCTLR_MUST_BE_CLEAR == 0,
    };

    check_regime();
    check_user_pages();
    setup
}

struct Tables {
    l1: u64,
    code_frame: u64,
    stack_frame: u64,
}

fn build_tables() -> u64 {
    let tables = Tables {
        l1: table_base(addr_of_mut!(L1)),
        code_frame: page_base(addr_of_mut!(M3FP_CODE_FRAME).cast::<u8>()),
        stack_frame: page_base(addr_of_mut!(M3FP_STACK_FRAME).cast::<u8>()),
    };
    let l2_low = table_base(addr_of_mut!(L2_LOW));
    let l2_ram = table_base(addr_of_mut!(L2_RAM));
    let l3_user = table_base(addr_of_mut!(L3_USER));
    let l3_image = table_base(addr_of_mut!(L3_IMAGE));

    let bases = [tables.l1, l2_low, l2_ram, l3_user, l3_image];
    let mut index = 0;
    while index < bases.len() {
        let mut other = index + 1;
        while other < bases.len() {
            if bases[index] == bases[other] {
                panic!("M3 fixture probe: two page tables share a page");
            }
            other += 1;
        }
        index += 1;
    }

    let sources = [
        page_base(addr_of!(M3FP_CODE_PAGE) as *const u8 as *mut u8),
        page_base(addr_of!(M3FP_STACK_PAGE) as *const u8 as *mut u8),
    ];
    if tables.code_frame == tables.stack_frame {
        panic!("M3 fixture probe: the two copy-destination frames share a page");
    }
    for frame in [tables.code_frame, tables.stack_frame] {
        if frame < RW_BASE || frame + 0x1000 > RW_END {
            panic!("M3 fixture probe: a copy-destination frame is outside the RW LOAD: {frame:#x}");
        }
        for source in sources {
            if frame == source {
                panic!("M3 fixture probe: a copy destination is its own source");
            }
        }
    }

    for base in bases {
        clear_table(base);
    }

    // Level 1: entry 0 covers 0..1 GiB (UART block + the user region), entry 1
    // covers 1..2 GiB (RAM). Every other 512 GiB slice is invalid.
    set_entry(tables.l1, 0, l2_low | DESC_TABLE);
    set_entry(tables.l1, 1, l2_ram | DESC_TABLE);

    // Level 2 low: one Device block for the PL011, one table for the user
    // region. Level 2 RAM: block 0 holds the image and gets a level 3 table.
    set_entry(l2_low, UART_BLOCK_INDEX, UART_PA | DEVICE_BLOCK);
    set_entry(l2_low, USER_L2_INDEX, l3_user | DESC_TABLE);
    set_entry(l2_ram, 0, l3_image | DESC_TABLE);
    let mut block = 1;
    while block < RAM_BLOCKS {
        set_entry(
            l2_ram,
            block,
            (RAM_BASE + ((block as u64) << 21)) | RAM_BLOCK,
        );
        block += 1;
    }

    // Level 3 user: the code frame at 0x40_0000, nothing at 0x41_0000, the
    // stack frame at 0x42_0000.
    set_entry(l3_user, 0, tables.code_frame | PAGE_USER_CODE);
    set_entry(l3_user, 2, tables.stack_frame | PAGE_USER_RW);

    // Level 3 image (VA 0x4000_0000..0x4020_0000): the RX LOAD, the RO LOAD and
    // the RW LOAD plus the boot stack, as EL1-only descriptor pages.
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
    while page < 5 {
        set_entry(
            l3_image,
            136 + page,
            (RO_BASE + ((page as u64) << 12)) | PAGE_KERNEL_RO,
        );
        page += 1;
    }
    // The RW LOAD's memory extent plus the boot stack: 0x4008_d000 through
    // __image_end 0x400a_9000 is 28 pages, exactly the RW PT_LOAD's memsz
    // 0x1_c000. Nothing past __image_end is mapped even though it is RAM.
    page = 0;
    while page < 28 {
        set_entry(
            l3_image,
            141 + page,
            (RW_BASE + ((page as u64) << 12)) | PAGE_KERNEL_RW,
        );
        page += 1;
    }

    tables.l1
}

fn table_base(table: *mut Table) -> u64 {
    page_base(table.cast::<u8>())
}

fn page_base(page: *mut u8) -> u64 {
    let base = page as u64;
    if base & 0xfff != 0 {
        panic!("M3 fixture probe: a fixed page is not 4 KiB aligned");
    }
    if base >= 1 << 32 {
        panic!("M3 fixture probe: a fixed page is outside the 32-bit physical address size");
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
        if unsafe { entries.add(index).read_volatile() } != 0 {
            panic!("M3 fixture probe: a page-table entry did not read back as zero");
        }
        index += 1;
    }
}

fn set_entry(table: u64, index: usize, value: u64) {
    let entries = table as *mut u64;
    // SAFETY: `table` is one fixed 4 KiB page and `index` is in bounds.
    unsafe { entries.add(index).write_volatile(value) };
    if unsafe { entries.add(index).read_volatile() } != value {
        panic!("M3 fixture probe: page-table entry {index} did not read back");
    }
}

/// Copy both generated pages into their frames and compare the bytes back.
///
/// Named `M3FP_CODE_PAGE`, `M3FP_STACK_PAGE`, `M3FP_CODE_FRAME` and
/// `M3FP_STACK_FRAME` on purpose: the runner finds those four addresses in this
/// function's object, so the copy cannot read some other source or land in some
/// other frame.
#[inline(never)]
#[unsafe(no_mangle)]
unsafe extern "C" fn m3f_copy_pages() {
    let source = addr_of!(M3FP_CODE_PAGE).cast::<u8>();
    let destination = addr_of_mut!(M3FP_CODE_FRAME).cast::<u8>();
    let mut index = 0;
    while index < M3FP_PAGE_BYTES {
        // SAFETY: both pages are one 4096-byte object and `index` is in bounds.
        let byte = unsafe { core::ptr::read_volatile(source.add(index)) };
        unsafe { core::ptr::write_volatile(destination.add(index), byte) };
        index += 1;
    }
    let source = addr_of!(M3FP_STACK_PAGE).cast::<u8>();
    let destination = addr_of_mut!(M3FP_STACK_FRAME).cast::<u8>();
    let mut index = 0;
    while index < M3FP_PAGE_BYTES {
        // SAFETY: both pages are one 4096-byte object and `index` is in bounds.
        let byte = unsafe { core::ptr::read_volatile(source.add(index)) };
        unsafe { core::ptr::write_volatile(destination.add(index), byte) };
        index += 1;
    }
}

fn check_vector_layout(base: u64) {
    let slots: [(u64, u64); 16] = [
        (0x000, addr_of!(__m3fp_vector_sp0_sync) as u64),
        (0x080, addr_of!(__m3fp_vector_sp0_irq) as u64),
        (0x100, addr_of!(__m3fp_vector_sp0_fiq) as u64),
        (0x180, addr_of!(__m3fp_vector_sp0_serror) as u64),
        (0x200, addr_of!(__m3fp_vector_spx_sync) as u64),
        (0x280, addr_of!(__m3fp_vector_spx_irq) as u64),
        (0x300, addr_of!(__m3fp_vector_spx_fiq) as u64),
        (0x380, addr_of!(__m3fp_vector_spx_serror) as u64),
        (0x400, addr_of!(__m3fp_vector_lower_a64_sync) as u64),
        (0x480, addr_of!(__m3fp_vector_lower_a64_irq) as u64),
        (0x500, addr_of!(__m3fp_vector_lower_a64_fiq) as u64),
        (0x580, addr_of!(__m3fp_vector_lower_a64_serror) as u64),
        (0x600, addr_of!(__m3fp_vector_lower_a32_sync) as u64),
        (0x680, addr_of!(__m3fp_vector_lower_a32_irq) as u64),
        (0x700, addr_of!(__m3fp_vector_lower_a32_fiq) as u64),
        (0x780, addr_of!(__m3fp_vector_lower_a32_serror) as u64),
    ];
    for (offset, address) in slots {
        if address.wrapping_sub(base) != offset {
            panic!("M3 fixture probe: vector slot {offset:#05x} is at {address:#x} (base {base:#x})");
        }
    }
}

/// Check the regime the tables actually installed, entry by entry.
fn check_regime() {
    let l3_user = addr_of_mut!(L3_USER) as u64;
    let l3_image = addr_of_mut!(L3_IMAGE) as u64;
    let code_frame = addr_of_mut!(M3FP_CODE_FRAME) as u64;
    let stack_frame = addr_of_mut!(M3FP_STACK_FRAME) as u64;

    let user = l3_user as *const u64;
    let mut mapped = 0;
    let mut index = 0;
    while index < TABLE_ENTRIES {
        let value = unsafe { user.add(index).read_volatile() };
        if value != 0 {
            if index != 0 && index != 2 {
                panic!("M3 fixture probe: user L3 entry {index} is mapped despite the fixed regime");
            }
            mapped += 1;
        }
        index += 1;
    }
    if mapped != 2 {
        panic!("M3 fixture probe: the fixed regime has {mapped} mapped user entries, expected 2");
    }
    let code = unsafe { user.add(0).read_volatile() };
    let stack = unsafe { user.add(2).read_volatile() };
    if code != code_frame | PAGE_USER_CODE {
        panic!("M3 fixture probe: user L3 entry 0 is {code:#x}, not the code frame {:#x}", code_frame | PAGE_USER_CODE);
    }
    if stack != stack_frame | PAGE_USER_RW {
        panic!("M3 fixture probe: user L3 entry 2 is {stack:#x}, not the stack frame {:#x}", stack_frame | PAGE_USER_RW);
    }
    if code & UXN != 0 || code & AP_EL0_RO != AP_EL0_RO {
        panic!("M3 fixture probe: user L3 entry 0 is not EL0 read+execute: {code:#x}");
    }
    if stack & UXN == 0 || stack & AP_EL0_RW != AP_EL0_RW {
        panic!("M3 fixture probe: user L3 entry 2 is not EL0 read/write and execute-never: {stack:#x}");
    }
    if unsafe { user.add(1).read_volatile() } != 0 {
        panic!("M3 fixture probe: the {USER_GAP_VA:#x} entry is mapped");
    }

    let image = l3_image as *const u64;
    let mut page = 128;
    while page <= 168 {
        let value = unsafe { image.add(page).read_volatile() };
        let expected = match page {
            128..=135 => (IMAGE_BASE + (((page - 128) as u64) << 12)) | PAGE_KERNEL_TEXT,
            136..=140 => (RO_BASE + (((page - 136) as u64) << 12)) | PAGE_KERNEL_RO,
            _ => (RW_BASE + (((page - 141) as u64) << 12)) | PAGE_KERNEL_RW,
        };
        if value != expected {
            panic!("M3 fixture probe: identity L3 entry {page} is {value:#x}, expected {expected:#x}");
        }
        if value & AP_EL0_BIT != 0 {
            panic!("M3 fixture probe: identity L3 entry {page} grants EL0 access");
        }
        if value & UXN == 0 {
            panic!("M3 fixture probe: identity L3 entry {page} is EL0-executable");
        }
        page += 1;
    }

    // The block descriptors outside the image: one Device block for the
    // console and plain Normal RW execute-never RAM, all EL1-only.
    let low = addr_of_mut!(L2_LOW) as *const u64;
    if unsafe { low.add(UART_BLOCK_INDEX).read_volatile() } != UART_PA | DEVICE_BLOCK {
        panic!("M3 fixture probe: the PL011 block is not the fixed Device descriptor");
    }
    let ram = addr_of_mut!(L2_RAM) as *const u64;
    let mut block = 1;
    while block < RAM_BLOCKS {
        let value = unsafe { ram.add(block).read_volatile() };
        let expected = (RAM_BASE + ((block as u64) << 21)) | RAM_BLOCK;
        if value != expected || value & AP_EL0_BIT != 0 || value & UXN == 0 {
            panic!("M3 fixture probe: RAM block {block} is not EL1-only execute-never RAM");
        }
        block += 1;
    }
}

/// Read both user pages back through their user VAs and compare them, byte for
/// byte, with the same source symbols the copy read.
fn check_user_pages() {
    compare_user_page(USER_CODE_VA, addr_of!(M3FP_CODE_PAGE).cast::<u8>());
    compare_user_page(USER_STACK_VA, addr_of!(M3FP_STACK_PAGE).cast::<u8>());

    // The two words the fixture's execution prefix turns on, named explicitly.
    let entry_va = read_u32(USER_CODE_VA + ENTRY_SITE_OFFSET);
    let entry_source = read_source_u32(addr_of!(M3FP_CODE_PAGE).cast::<u8>(), ENTRY_SITE_OFFSET as usize);
    if entry_va != entry_source {
        panic!("M3 fixture probe: the mapped entry word {entry_va:#x} is not the source's {entry_source:#x}");
    }
    let svc_va = read_u32(USER_CODE_VA + SVC_SITE_OFFSET);
    let svc_source = read_source_u32(addr_of!(M3FP_CODE_PAGE).cast::<u8>(), SVC_SITE_OFFSET as usize);
    if svc_va != svc_source {
        panic!("M3 fixture probe: the mapped svc word {svc_va:#x} is not the source's {svc_source:#x}");
    }
}

fn compare_user_page(va: u64, source: *const u8) {
    let mut index = 0;
    while index < M3FP_PAGE_BYTES {
        // SAFETY: `va` is one 4 KiB aligned user page in the fixed map and
        // `source` is one 4096-byte static; `index` is in bounds of both.
        let mapped = unsafe { core::ptr::read_volatile((va as *const u8).add(index)) };
        let wanted = unsafe { core::ptr::read_volatile(source.add(index)) };
        if mapped != wanted {
            panic!("M3 fixture probe: the page at {va:#x} differs from its source at offset {index:#x}");
        }
        index += 1;
    }
}

fn read_u32(va: u64) -> u32 {
    // SAFETY: `va` is a mapped, 4-byte aligned user address.
    unsafe { core::ptr::read_volatile(va as *const u32) }
}

fn read_source_u32(source: *const u8, offset: usize) -> u32 {
    // SAFETY: `source` is one 4096-byte static and `offset` is inside it.
    let word = unsafe { core::ptr::read_volatile(source.add(offset).cast::<u32>()) };
    word
}

// --- Terminal stop and fail-closed handlers ---------------------------------

/// The lower-EL AArch64 synchronous route's Rust half.
///
/// `frame` points at the 0x120-byte protected frame the capture body built on
/// SP_EL1. Every captured scalar is an individual volatile load from its fixed
/// offset, and the nine expected operands are individual volatile loads from
/// `M3FP_GATE`; the handler performs no `mrs`, so a handler that printed live
/// values cannot pass the static check. It never returns.
#[unsafe(no_mangle)]
extern "C" fn m3f_lower_a64_stop(frame: *const u64) -> ! {
    let esr = load_frame(frame, 0x110);
    let elr = load_frame(frame, 0x100);
    let spsr = load_frame(frame, 0x108);
    let sp_el0 = load_frame(frame, 0xf8);
    let x0 = load_frame(frame, 0x00);
    let x1 = load_frame(frame, 0x08);
    let x2 = load_frame(frame, 0x10);
    let x8 = load_frame(frame, 0x40);
    let x30 = load_frame(frame, 0xf0);

    let gate = addr_of!(M3FP_GATE).cast::<u64>();
    let want_esr = load_gate(gate, 0);
    let want_elr = load_gate(gate, 1);
    let want_spsr = load_gate(gate, 2);
    let want_sp_el0 = load_gate(gate, 3);
    let want_x0 = load_gate(gate, 4);
    let want_x1 = load_gate(gate, 5);
    let want_x2 = load_gate(gate, 6);
    let want_x8 = load_gate(gate, 7);
    let want_x30 = load_gate(gate, 8);

    // The nine gate fields, plus the two transparency comparisons the design
    // requires: the captured half of the interrupted state equals the literal
    // this build installed, and the gate pins `SPSR=0x3c0` on top of that.
    let accepted = esr == want_esr
        && elr == want_elr
        && spsr == want_spsr
        && spsr == INSTALLED_SPSR
        && sp_el0 == want_sp_el0
        && sp_el0 == INSTALLED_SP
        && x0 == want_x0
        && x1 == want_x1
        && x2 == want_x2
        && x8 == want_x8
        && x30 == want_x30;

    if accepted {
        panic!(
            "M3 fixture probe: first svc from the fixture esr={esr:#x} elr={elr:#x} \
             spsr={spsr:#x} sp_el0={sp_el0:#x} x0={x0:#x} x1={x1:#x} x2={x2:#x} \
             x8={x8:#x} x30={x30:#x}"
        )
    }
    let sctlr = M3FP_BOOT_SCTLR.load(Ordering::Relaxed);
    panic!(
        "M3 fixture probe: first svc refused esr={esr:#x} elr={elr:#x} \
         spsr={spsr:#x} sp_el0={sp_el0:#x} x0={x0:#x} x1={x1:#x} x2={x2:#x} \
         x8={x8:#x} x30={x30:#x} sctlr={sctlr:#x}"
    )
}

/// One captured scalar from its fixed frame offset. Separate volatile loads so
/// the offsets appear individually in the object and no adjacent pair merges.
#[inline(always)]
fn load_frame(frame: *const u64, offset: usize) -> u64 {
    // SAFETY: the capture body built this frame; every offset is one 8-byte
    // slot inside its 0x120 bytes.
    unsafe { core::ptr::read_volatile(frame.cast::<u8>().add(offset).cast::<u64>()) }
}

/// One gate word, addressed through the exported symbol.
#[inline(always)]
fn load_gate(gate: *const u64, word: usize) -> u64 {
    // SAFETY: `M3FP_GATE` is nine `u64` and `word` is 0..8.
    unsafe { core::ptr::read_volatile(gate.add(word)) }
}

/// Terminal path for every vector slot that is not the fixture's `svc`.
#[unsafe(no_mangle)]
extern "C" fn m3f_unexpected(kind: u64) -> ! {
    panic!(
        "M3 fixture probe: unexpected exception kind={} esr={:#x} elr={:#x} \
         spsr={:#x}",
        kind,
        read_esr(),
        read_elr(),
        read_spsr(),
    )
}

/// Terminal path when the transition leaf's readbacks disagree with its
/// arguments: 1 = PC, 2 = SP_EL0, 3 = SPSR_EL1.
#[unsafe(no_mangle)]
extern "C" fn m3f_entry_refused(field: u64) -> ! {
    panic!("M3 fixture probe: entry self-check refused field={field}")
}

/// Terminal path when the MMU is already on before the fixed regime is installed.
#[unsafe(no_mangle)]
extern "C" fn m3f_mmu_already_on() -> ! {
    panic!("M3 fixture probe: the MMU was already enabled")
}

// --- System-register access ------------------------------------------------

fn read_id_aa64mmfr0() -> u64 {
    let value: u64;
    // SAFETY: ID_AA64MMFR0_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, id_aa64mmfr0_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_sctlr() -> u64 {
    let value: u64;
    // SAFETY: SCTLR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, sctlr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_mair() -> u64 {
    let value: u64;
    // SAFETY: MAIR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, mair_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_tcr() -> u64 {
    let value: u64;
    // SAFETY: TCR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, tcr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_ttbr0() -> u64 {
    let value: u64;
    // SAFETY: TTBR0_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, ttbr0_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_ttbr1() -> u64 {
    let value: u64;
    // SAFETY: TTBR1_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, ttbr1_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_vbar() -> u64 {
    let value: u64;
    // SAFETY: VBAR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, vbar_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn write_vbar(value: u64) {
    // SAFETY: the address is the checked 2 KiB aligned vector block; installing
    // it before the regime is enabled is the contract.
    unsafe {
        asm!("msr vbar_el1, {vbar}", vbar = in(reg) value,
             options(nomem, nostack, preserves_flags));
    }
}

fn read_esr() -> u64 {
    let value: u64;
    // SAFETY: ESR_EL1 describes the current exception and has no side effect.
    unsafe {
        asm!("mrs {}, esr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_elr() -> u64 {
    let value: u64;
    // SAFETY: ELR_EL1 is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, elr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_spsr() -> u64 {
    let value: u64;
    // SAFETY: SPSR_EL1 reports the interrupted state and has no side effect.
    unsafe {
        asm!("mrs {}, spsr_el1", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
}

fn read_daif() -> u64 {
    let value: u64;
    // SAFETY: DAIF is readable at EL1 and has no side effect.
    unsafe {
        asm!("mrs {}, daif", out(reg) value,
             options(nomem, nostack, preserves_flags));
    }
    value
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
/// documented ambient console access, because a panic handler cannot receive
/// the `Uart` capability.
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    emergency::report(PANIC_BANNER, info)
}

