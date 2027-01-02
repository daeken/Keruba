//! Trusted CPU boundary. All hardware table writes and user-pointer
//! dereferences stay here. The Linux personality only receives checked copies.
#![allow(unsafe_code)]
#[cfg(not(any(keruba_xavier, keruba_runtime)))]
use super::user_leaf;
#[cfg(all(keruba_runtime, not(keruba_xavier)))]
#[path = "virt_ram.rs"]
mod virt_ram;

#[cfg(all(keruba_runtime, not(keruba_xavier)))]
const INPUT_TABLES: usize = virt_ram::INPUT_TABLES;
// The Xavier image has room for a 16 MiB archive and the FDT.
#[cfg(all(keruba_runtime, keruba_xavier))]
const INPUT_TABLES: usize = 11;
#[cfg(all(keruba_xavier, not(keruba_runtime)))]
use super::xavier_leaf as user_leaf;
#[cfg(keruba_runtime)]
#[path = "xavier/dynamic.rs"]
pub(super) mod dynamic;
use super::{Effect, Ledger, Memory, Perm, Registers};
#[path = "shared_leaf.rs"]
mod shared_leaf;
#[cfg(keruba_fixed_server)]
#[path = "text_leaf.rs"]
mod text_leaf;
#[cfg(keruba_fixed_server)]
const _: () = {
    assert!(text_leaf::START as usize == layout::TEXT.start);
    assert!(text_leaf::FRAMES * PAGE == layout::TEXT.end - layout::TEXT.start);
};
#[cfg(feature = "xavier-capture")]
#[path = "xavier/capture.rs"]
mod capture;
#[cfg(feature = "xavier-ethernet")]
#[path = "xavier/entropy.rs"]
mod entropy;
#[cfg(feature = "xavier-ethernet")]
#[path = "xavier/ethernet.rs"]
mod ethernet;
#[cfg(feature = "xavier-gpu")]
#[path = "xavier/gpu.rs"]
mod gpu;
#[cfg(keruba_gv11b_gr)]
pub(crate) use gpu::{Hardware, render_barrier, render_kind, render_revision};
#[cfg(feature = "xavier-kms")]
#[path = "xavier/kms.rs"]
mod kms;
#[cfg(feature = "xavier-kms")]
pub(crate) use kms::install_drm;
#[cfg(feature = "xavier-storage")]
#[path = "xavier/ports.rs"]
mod ports;
#[cfg(keruba_xavier)]
#[path = "xavier/runtime.rs"]
mod runtime;
use arch_aarch64::cpu;
#[cfg(not(keruba_xavier))]
use arch_aarch64::{
    console::Uart,
    emergency,
    runtime::{self, Tick},
};
use core::{
    arch::{asm, global_asm},
    panic::PanicInfo,
    ptr::{addr_of_mut, read_volatile, write_volatile},
};
#[cfg(not(any(keruba_xavier, keruba_runtime)))]
use keruba_linux::layout::{INPUTS, POOL};
#[cfg(all(keruba_xavier, not(keruba_runtime)))]
use keruba_linux::xavier::layout::INPUTS;
#[cfg(keruba_xavier)]
use keruba_linux::xavier::{
    Board,
    layout::{self, PAGE, POOL},
};
#[cfg(not(keruba_xavier))]
use keruba_linux::{
    fdt,
    layout::{self, PAGE},
};
#[cfg(keruba_xavier)]
pub use runtime::{Tick, Uart};

const _: () = assert!(super::MAX_CPUS.is_power_of_two());
global_asm!(
    include_str!("entry.S"),
    xavier = const cfg!(keruba_xavier) as usize,
    last_cpu = const super::MAX_CPUS - 1,
);

#[path = "workers.rs"]
mod workers;
pub(super) use workers::{await_trap, complete, healthy, park, post};

unsafe extern "C" {
    static __image_end: u8;
    #[cfg(feature = "bootstrap")]
    static __bootstrap_state_start: u8;
    #[cfg(feature = "bootstrap")]
    static __bootstrap_state_end: u8;
    static __ro_start: u8;
    static __rw_start: u8;
    #[cfg(keruba_fixed_server)]
    static __server_start: u8;
    #[cfg(keruba_fixed_server)]
    static __server_end: u8;
    #[cfg(keruba_fixed_server)]
    static __staging_start: u8;
    #[cfg(keruba_fixed_server)]
    static __staging_end: u8;
    static __stack_bottom: u8;
    static __secondary_stacks: u8;
    static __emergency_stacks: u8;
    fn enter_user(regs: &mut Registers) -> u64;
}

fn cpu_index() -> usize {
    #[cfg(keruba_xavier)]
    return runtime::logical_id();
    #[cfg(not(keruba_xavier))]
    return cpu::mpidr_aff0() as usize;
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    #[cfg(feature = "diagnostics")]
    crate::diagnostics::panic();
    if cpu_index() != 0 {
        workers::fail()
    }
    #[cfg(keruba_xavier)]
    runtime::fatal(info);
    #[cfg(not(keruba_xavier))]
    emergency::report("Keruba", info)
}

#[unsafe(no_mangle)]
extern "C" fn linux_fatal(slot: usize, esr: usize, pc: usize, far: usize) -> ! {
    panic!("EL1 exception slot={slot} esr={esr:#x} pc={pc:#x} far={far:#x}")
}

pub fn poweroff() -> ! {
    cpu::full_barrier();
    #[cfg(keruba_xavier)]
    runtime::reset();
    #[cfg(not(keruba_xavier))]
    arch_aarch64::psci::system_off()
}

pub fn nanos() -> u64 {
    let ticks: u64;
    let hz: u64;
    // SAFETY: the fixed EL1 counter is read-only, with nonzero CNTFRQ.
    unsafe {
        asm!("mrs {}, cntpct_el0", "mrs {}, cntfrq_el0", out(reg) ticks, out(reg) hz, options(nostack));
    }
    ticks / hz * 1_000_000_000 + (ticks % hz) * 1_000_000_000 / hz
}

const BLOCK: usize = 1 << 21;
const ACCESS: u64 = 0x700;
const RO: u64 = 1 << 7;
const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;
const KERNEL: u64 = ACCESS | PXN | UXN;
const DEVICE: u64 = 0x405 | PXN | UXN;
const SCRATCH: usize = layout::RAM.end;
#[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
const SCANOUT: usize = SCRATCH + BLOCK;
pub const SPACES: usize = super::ARM_TABLE_SLOTS;
pub const REGIONS: usize = if cfg!(keruba_runtime) {
    super::USER_LIMIT / BLOCK
} else if cfg!(feature = "bootstrap") {
    1024
} else {
    32
};
pub const FRAMES: usize = layout::user_pool_bytes() / PAGE;

#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct Table([u64; 512]);
const ZERO: Table = Table([0; 512]);

impl Table {
    fn descriptor(&self) -> u64 {
        #[cfg(keruba_runtime)]
        return dynamic::table_address(core::ptr::from_ref(self).addr()) | 3;
        #[cfg(not(keruba_runtime))]
        return (self as *const Self as u64) | 3;
    }
    fn set(&mut self, i: usize, word: u64) {
        // SAFETY: unique table owner and a naturally aligned 64-bit store.
        // No hardware access-flag or dirty-bit updates in this regime.
        unsafe { write_volatile(&mut self.0[i], word) };
    }
    fn get(&self, i: usize) -> u64 {
        // SAFETY: as for set. Readback witnesses an actual descriptor.
        unsafe { read_volatile(&self.0[i]) }
    }
    #[cfg(not(keruba_xavier))]
    fn devices(&mut self) {
        const _: () = assert!(keruba_linux::elf::MAIN_END <= 0x0800_0000);
        for base in [0x0800_0000usize, 0x0900_0000] {
            self.set(base / BLOCK, base as u64 | DEVICE);
        }
    }
}

#[cfg_attr(any(feature = "bootstrap", keruba_runtime), repr(C))]
struct UserTables {
    l2: Table,
    #[cfg(any(feature = "bootstrap", keruba_runtime))]
    high_l2: [Table; HIGH_USER_DIRECTORIES.end - HIGH_USER_DIRECTORIES.start],
    #[cfg(not(keruba_runtime))]
    leaves: [Table; REGIONS],
    #[cfg(keruba_runtime)]
    leaves: dynamic::RegionPages<Table>,
}
struct Tables {
    root: Table,
    idle: Table,
    ram: Table,
    worker_ram: Table,
    #[cfg(keruba_xavier)]
    worker_gic: Table,
    #[cfg(feature = "bootstrap")]
    staging_ram: Table,
    image: [Table; 32],
    #[cfg(keruba_runtime)]
    inputs: [Table; INPUT_TABLES],
    #[cfg(keruba_runtime)]
    metadata: [Table; super::runtime_plan::MAX_METADATA_DIRS],
    scratch: Table,
    #[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
    loopback: [Table; 4],
    #[cfg(any(keruba_network, feature = "disk"))]
    transports: Table,
    users: [UserTables; SPACES],
}
#[cfg_attr(feature = "bootstrap", unsafe(link_section = ".bss.keruba_bootstrap"))]
static mut TABLES: Tables = Tables {
    root: ZERO,
    idle: ZERO,
    ram: ZERO,
    worker_ram: ZERO,
    #[cfg(keruba_xavier)]
    worker_gic: ZERO,
    #[cfg(feature = "bootstrap")]
    staging_ram: ZERO,
    image: [ZERO; 32],
    #[cfg(keruba_runtime)]
    inputs: [ZERO; INPUT_TABLES],
    #[cfg(keruba_runtime)]
    metadata: [ZERO; super::runtime_plan::MAX_METADATA_DIRS],
    scratch: ZERO,
    #[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
    loopback: [ZERO; 4],
    #[cfg(any(keruba_network, feature = "disk"))]
    transports: ZERO,
    users: [const {
        UserTables {
            l2: ZERO,
            #[cfg(any(feature = "bootstrap", keruba_runtime))]
            high_l2: [ZERO; HIGH_USER_DIRECTORIES.end - HIGH_USER_DIRECTORIES.start],
            #[cfg(not(keruba_runtime))]
            leaves: [ZERO; REGIONS],
            #[cfg(keruba_runtime)]
            leaves: dynamic::RegionPages::EMPTY,
        }
    }; SPACES],
};
include!("platform_common.rs");

fn publish() {
    // SAFETY: complete the owner's descriptor stores before possible use.
    unsafe { asm!("dsb ishst", "isb", options(nostack)) }
}
fn invalidate() {
    // SAFETY: this CPU owns the top-level entry. A paired entry
    // withdraws its own translations independently. Shared user table
    // edits require both local invalidations to have completed.
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vmalle1",
            "dsb ish",
            "isb",
            options(nostack)
        )
    }
}

fn map_image(ram: &mut Table, image: &mut [Table; 32]) {
    let ro = (&raw const __ro_start) as usize;
    let rw = (&raw const __rw_start) as usize;
    let end = (&raw const __image_end) as usize;
    let guard = (&raw const __stack_bottom) as usize - PAGE;
    let secondary = (&raw const __secondary_stacks) as usize;
    let emergency = (&raw const __emergency_stacks) as usize;
    assert_eq!(emergency, secondary + (super::MAX_CPUS - 1) * 0x21000);
    assert_eq!(end, emergency + super::MAX_CPUS * 0x9000);
    for pa in (layout::IMAGE.start..end).step_by(PAGE) {
        if pa == guard
            || (secondary..emergency).contains(&pa) && (pa - secondary).is_multiple_of(0x21000)
            || pa >= emergency && (pa - emergency).is_multiple_of(0x9000)
        {
            continue;
        }
        let flags = if pa < ro {
            ACCESS | RO | UXN
        } else if pa < rw {
            KERNEL | RO
        } else {
            KERNEL
        };
        let b = (pa - layout::RAM.start) / BLOCK;
        image[b].set((pa / PAGE) % 512, pa as u64 | flags | 3);
        ram.set(b, image[b].descriptor());
    }
}

#[cfg(feature = "bootstrap")]
fn bootstrap_state() -> core::ops::Range<usize> {
    (&raw const __bootstrap_state_start) as usize..(&raw const __bootstrap_state_end) as usize
}

#[cfg(feature = "bootstrap")]
fn map_supervisor(directory: &mut Table, extent: core::ops::Range<usize>) {
    assert!(extent.start.is_multiple_of(BLOCK) && extent.end.is_multiple_of(BLOCK));
    for pa in extent.step_by(BLOCK) {
        let slot = pa / BLOCK % 512;
        assert_eq!(directory.get(slot), 0);
        directory.set(slot, pa as u64 | KERNEL | 1);
    }
}

// The temporary root has no user mappings and admits only the linked image,
// the early devices, and one read-only FDT block. High data is still absent.
#[cfg(feature = "bootstrap")]
struct BootTables {
    root: Table,
    devices: Table,
    ram: Table,
    image: [Table; 32],
}

#[cfg(feature = "bootstrap")]
static mut BOOT_TABLES: BootTables = BootTables {
    root: ZERO,
    devices: ZERO,
    ram: ZERO,
    image: [ZERO; 32],
};

#[cfg(feature = "bootstrap")]
impl BootTables {
    unsafe fn activate(&mut self) {
        const _: () = assert!(layout::MAX_DTB == BLOCK && INPUTS.start.is_multiple_of(BLOCK));
        map_image(&mut self.ram, &mut self.image);
        self.devices.devices();
        self.ram.set(
            INPUTS.start / BLOCK % 512,
            INPUTS.start as u64 | KERNEL | RO | 1,
        );
        self.root.set(0, self.devices.descriptor());
        self.root.set(1, self.ram.descriptor());
        // SAFETY: the low image and the current stack are identity-mapped.
        unsafe { enable_mmu(self.root.descriptor() & !3) };
    }

    unsafe fn initialize_state(&mut self) {
        let state = bootstrap_state();
        assert!(state.start == layout::BOOTSTRAP_STATE.start && state.start < state.end);
        assert!(state.end <= layout::BOOTSTRAP_STATE.end);
        map_supervisor(&mut self.ram, state.clone());
        invalidate();
        // SAFETY: the FDT has admitted this distinct kernel-only workspace.
        // No working references to any of its statics have been created yet.
        unsafe { core::ptr::write_bytes(state.start as *mut u8, 0, state.len()) };
    }
}

impl Tables {
    /// Run before creating the frame bank. Admitted GR storage can be mapped
    /// on CPU 0. The rest of the pool stays unmapped and loader inputs are RO/XN.
    unsafe fn activate(
        &mut self,
        #[cfg(keruba_xavier)] board: Board,
        #[cfg(all(keruba_runtime, keruba_xavier))] inputs: [core::ops::Range<usize>; 2],
        #[cfg(all(keruba_runtime, keruba_xavier, keruba_gv11b_gr, not(test)))] gr_dma: Option<
            &core::ops::Range<usize>,
        >,
        #[cfg(all(keruba_runtime, not(keruba_xavier)))] archive: core::ops::Range<usize>,
    ) {
        map_image(&mut self.ram, &mut self.image);
        #[cfg(not(any(keruba_shared, keruba_runtime)))]
        let end = (&raw const __image_end) as usize;
        // This immutable view stops at the linked image. The input
        // reservation and transient scratch alias belong only to CPU 0.
        self.worker_ram = self.ram;
        #[cfg(not(any(keruba_shared, keruba_runtime)))]
        {
            // Reserve a privileged, non-executable CPU 0 view. A worker
            // uses only the individual user leaves for shared pages.
            assert!(end <= layout::SHARED.start);
            let pa = layout::SHARED.start;
            let block = (pa / BLOCK) % 512;
            assert_eq!(self.ram.get(block), 0);
            self.ram.set(block, pa as u64 | KERNEL | 1);
        }
        #[cfg(all(keruba_runtime, keruba_xavier))]
        dynamic::map_inputs(self, inputs);
        #[cfg(all(keruba_runtime, not(keruba_xavier)))]
        virt_ram::map_inputs(self, archive);
        #[cfg(not(keruba_runtime))]
        for pa in (INPUTS.start..INPUTS.end).step_by(BLOCK) {
            #[cfg(feature = "large-root")]
            if layout::POOL_EXTRA.contains(&pa) || layout::SERVER_POOL.contains(&pa) {
                continue;
            }
            // Only CPU 0 sees the file-cache window and high VFS tables.
            // Their kernel aliases are privileged and execute-never.
            #[cfg(keruba_shared)]
            if layout::SHARED.contains(&pa)
                || layout::WORKSPACE.contains(&pa)
                || layout::WRITEBACK.contains(&pa)
            {
                self.ram.set((pa / BLOCK) % 512, pa as u64 | KERNEL | 1);
                continue;
            }
            // The immutable text store, like the remaining loader inputs,
            // has only a privileged read-only, non-executable identity view.
            self.ram
                .set((pa / BLOCK) % 512, pa as u64 | KERNEL | RO | 1);
        }
        self.ram
            .set((SCRATCH / BLOCK) % 512, self.scratch.descriptor());
        #[cfg(keruba_xavier)]
        {
            // Slot zero stays exclusively available for a temporary frame
            // alias. Four privileged device pages live above all user VAs.
            for (index, pa) in board.devices().into_iter().enumerate() {
                let page = pa as u64 | DEVICE | 3;
                self.scratch.set(index + 1, page);
                if index >= 2 {
                    self.worker_gic.set(index + 1, page);
                }
            }
            #[cfg(feature = "xavier-storage")]
            if board == Board::Xavier {
                use keruba_linux::xavier::storage_window::{PAGES, SLOT};
                for (slot, pa) in PAGES.into_iter().enumerate() {
                    assert_eq!(self.scratch.get(SLOT + slot), 0);
                    assert_eq!(self.worker_gic.get(SLOT + slot), 0);
                    let word = pa as u64 | DEVICE | 3;
                    #[cfg(feature = "xavier-gpu")]
                    let word = if keruba_linux::xavier::storage_map::gpu::read_only(pa) {
                        word | RO
                    } else {
                        word
                    };
                    #[cfg(feature = "xavier-kms")]
                    let word = if keruba_linux::xavier::loopback::head::PAGES.contains(&pa) {
                        word | RO
                    } else {
                        word
                    };
                    self.scratch.set(SLOT + slot, word);
                }
            }
            #[cfg(any(feature = "xavier-hdmi-test", feature = "xavier-kms"))]
            if board == Board::Xavier {
                use keruba_linux::xavier::loopback::{BASE, PAGES};
                const _: () = assert!(
                    PAGES.div_ceil(512) == 4
                        && (SCANOUT + 4 * BLOCK - 1) >> 30 == layout::RAM.start >> 30
                );
                // Preflight matched the exact reserved scanout and rejected
                // any overlap with the allocator. Map this diagnostic view
                // as privileged, XN, non-speculative, and only for CPU 0.
                for i in 0..PAGES {
                    self.loopback[i / 512].set(i % 512, (BASE + i * PAGE) as u64 | DEVICE | 3);
                }
                for (i, table) in self.loopback.iter().enumerate() {
                    let slot = (SCANOUT / BLOCK) % 512 + i;
                    assert_eq!(self.ram.get(slot), 0);
                    assert_eq!(self.worker_ram.get(slot), 0);
                    self.ram.set(slot, table.descriptor());
                }
            }
            // No temporary alias, serial, storage or loader inputs on a worker.
            self.worker_ram
                .set((SCRATCH / BLOCK) % 512, self.worker_gic.descriptor());
        }
        #[cfg(not(keruba_xavier))]
        {
            self.idle.devices();
            for user in &mut self.users {
                user.l2.devices()
            }
        }
        #[cfg(any(keruba_network, feature = "disk"))]
        {
            #[cfg(feature = "xavier-ethernet")]
            let use_virtio = board == Board::Virt;
            #[cfg(not(feature = "xavier-ethernet"))]
            let use_virtio = true;
            if use_virtio {
                // Only the 32 fixed MMIO slots. All remain privileged Device-nGnRnE
                // with PXN and UXN in every address space, including the idle one.
                const BASE: usize = 0x0a00_0000;
                const _: () = assert!(keruba_linux::elf::MAIN_END <= BASE);
                const _: () = assert!(BASE + BLOCK <= keruba_linux::elf::INTERP_BASE);
                for i in 0..4 {
                    self.transports
                        .set(i, (BASE + i * PAGE) as u64 | DEVICE | 3);
                }
                let table = self.transports.descriptor();
                self.idle.set(BASE / BLOCK, table);
                for user in &mut self.users {
                    user.l2.set(BASE / BLOCK, table)
                }
            }
        }
        #[cfg(all(keruba_runtime, keruba_xavier, keruba_gv11b_gr, not(test)))]
        if let Some(region) = gr_dma {
            const _: () = {
                assert!(layout::POOL.start >> 30 == layout::RAM.start >> 30);
                assert!((layout::POOL.end - 1) >> 30 == layout::RAM.start >> 30);
            };
            assert!(region.start >= layout::POOL.start && region.end <= layout::POOL.end);
            assert!(region.start.is_multiple_of(BLOCK) && region.end.is_multiple_of(BLOCK));
            // The FDT reservation is ordinary RAM. Install only CPU 0's
            // identity alias after the worker map and other aliases are set.
            for pa in region.clone().step_by(BLOCK) {
                let slot = (pa / BLOCK) % 512;
                assert_eq!(self.ram.get(slot), 0);
                assert_eq!(self.worker_ram.get(slot), 0);
                self.ram.set(slot, pa as u64 | KERNEL | 1);
            }
        }
        self.root.set(0, self.idle.descriptor());
        self.root
            .set(layout::RAM.start >> 30, self.ram.descriptor());
        #[cfg(feature = "bootstrap")]
        {
            map_supervisor(&mut self.ram, bootstrap_state());
            map_supervisor(&mut self.staging_ram, layout::REMAP_SCRATCH);
            self.root.set(2, self.staging_ram.descriptor());
            // SAFETY: the current kernel image, stack and admitted bootstrap
            // statics have unchanged identity mappings in the new root.
            unsafe {
                asm!("dsb ishst", "msr ttbr0_el1, {}", "isb",
                     in(reg) self.root.descriptor() & !3, options(nostack));
            }
            invalidate();
        }
        #[cfg(not(feature = "bootstrap"))]
        // SAFETY: the identity mappings cover all CPU 0 bootstrap state.
        unsafe {
            enable_mmu(self.root.descriptor() & !3)
        }
    }

    #[cfg(keruba_fixed_server)]
    fn enable_extra_shared_cache(&mut self) {
        // Boot admission has excluded both loader inputs from this region.
        // CPU 0 is still on the bootstrap root and no workers have started.
        // Break the old read-only descriptors before changing permissions.
        for pa in layout::SHARED_EXTRA.step_by(BLOCK) {
            let slot = (pa / BLOCK) % 512;
            assert_eq!(self.worker_ram.get(slot), 0);
            assert_eq!(self.ram.get(slot), pa as u64 | KERNEL | RO | 1);
            self.ram.set(slot, 0);
        }
        invalidate();
        for pa in layout::SHARED_EXTRA.step_by(BLOCK) {
            self.ram.set((pa / BLOCK) % 512, pa as u64 | KERNEL | 1);
        }
        publish();
    }
}

/// Entered once per CPU with its private root and an identity-mapped stack.
unsafe fn enable_mmu(base: u64) {
    let mut sctlr: u64;
    let granule: u64;
    unsafe {
        asm!("mrs {}, sctlr_el1", "mrs {}, id_aa64mmfr0_el1",
                      out(reg) sctlr, out(reg) granule)
    };
    assert_eq!(sctlr & 0x1005, 0);
    assert_eq!((granule >> 28) & 15, 0);
    // The dynamic frame and supervisor mappings carry up to 40 PA bits.
    #[cfg(keruba_runtime)]
    assert!(dynamic::supports_ram());
    let tcr = 0xb5903519u64 | if cfg!(keruba_runtime) { 2u64 << 32 } else { 0 };
    // M, C, I and WXN on every CPU. Xavier has eight homogeneous Carmel
    // cores, so EL0 can use CTR_EL0 directly. Mesa's AArch64 cache_ops
    // reads the writeback granule and uses DC CVAC/CIVAC on mapped buffers
    // when the GPU memory type requires explicit flushes. UCT and UCI are
    // the corresponding Linux arm64 SCTLR_EL1 settings. All address
    // translations still use the caller's EL0 permissions.
    const UCT: u64 = 1 << 15;
    const UCI: u64 = 1 << 26;
    const REQUIRED: u64 = 0x81005 | if cfg!(keruba_xavier) { UCT | UCI } else { 0 };
    sctlr = (sctlr & !0x0700001a) | REQUIRED;
    // SAFETY: initial entry, no prior translation or cached data. The
    // executable, live stack and all table pages have identity mappings.
    unsafe {
        asm!("dsb sy", "msr mair_el1, {mair}", "msr tcr_el1, {tcr}",
                 "msr ttbr0_el1, {ttbr}", "msr ttbr1_el1, xzr",
                 "msr cpacr_el1, {fp}", "isb", "tlbi vmalle1", "ic iallu",
                 "dsb sy", "isb", "msr sctlr_el1, {ctl}", "isb",
                 mair=in(reg) 0xffu64, tcr=in(reg) tcr,
                 ttbr=in(reg) base, fp=in(reg) 3u64<<20, ctl=in(reg) sctlr,
                 options(nostack));
    }
    let ctl: u64;
    let root: u64;
    unsafe { asm!("mrs {}, sctlr_el1","mrs {}, ttbr0_el1",out(reg) ctl, out(reg) root) };
    assert_eq!(ctl & REQUIRED, REQUIRED);
    assert_eq!(root, base);
}

/// The only handle to this boot's table storage. It never escapes the memory
/// owner, which serializes access with execution and keeps its own effect log.
#[cfg(any(not(keruba_runtime), keruba_xavier))]
#[unsafe(no_mangle)]
unsafe extern "C" fn linux_boot(dtb: usize) -> ! {
    #[cfg(keruba_xavier)]
    // SAFETY: the sole entry has a firmware-supplied physical FDT. Check
    // the device and RAM windows before activating any device mappings.
    let runtime::Handoff {
        board,
        boot: info,
        #[cfg(feature = "xavier-ethernet")]
        rng1_available,
        #[cfg(feature = "xavier-capture")]
        capture_available,
        #[cfg(feature = "xavier-storage")]
        clocks,
        #[cfg(feature = "xavier-ethernet")]
        ethernet_mac,
        size,
        cpus,
        #[cfg(keruba_runtime)]
        map,
        #[cfg(all(keruba_runtime, keruba_gv11b_gr, not(test)))]
        gr_dma,
    } = unsafe { runtime::preflight(dtb) };
    #[cfg(keruba_runtime)]
    let inputs = {
        let end = (&raw const __image_end) as usize;
        let plan = layout::admit(&info, end, dtb, size).expect("boot input placement");
        [dtb..dtb + size, plan.archive]
    };
    #[cfg(not(feature = "bootstrap"))]
    // SAFETY: single boot entry after BSS initialization, no earlier reference.
    let tables = unsafe { &mut *addr_of_mut!(TABLES) };
    #[cfg(not(feature = "bootstrap"))]
    unsafe {
        tables.activate(
            #[cfg(keruba_xavier)]
            board,
            #[cfg(keruba_runtime)]
            inputs,
            #[cfg(all(keruba_runtime, keruba_gv11b_gr, not(test)))]
            gr_dma.as_ref(),
        )
    };
    #[cfg(feature = "bootstrap")]
    // SAFETY: the BSP alone owns the initialized low boot tables.
    let early = unsafe { &mut *addr_of_mut!(BOOT_TABLES) };
    #[cfg(feature = "bootstrap")]
    unsafe {
        early.activate()
    };
    #[cfg(not(keruba_xavier))]
    let (uart, tick) = unsafe { runtime::claim() }.expect("virt platform");
    #[cfg(keruba_xavier)]
    let (uart, tick) = unsafe { runtime::claim(board) };
    #[cfg(all(keruba_xavier, keruba_runtime, keruba_gv11b_gr, not(test)))]
    if let Some(region) = gr_dma {
        uart.write_args(format_args!(
            "Keruba GR DMA reserved {:#x}..{:#x}\n",
            region.start, region.end
        ));
        // SAFETY: the extent was reserved before FrameMap, is identity mapped
        // on CPU 0, and cannot be reached by any GPU or worker yet.
        unsafe { gpu::init_storage(region) };
    }
    uart.write_args(format_args!("Keruba arm64 / FDT {dtb:#x}\n"));
    let image_end = (&raw const __image_end) as usize;
    let result = (|| {
        #[cfg(not(keruba_xavier))]
        let (info, cpus, size) = {
            #[cfg(feature = "bootstrap")]
            let dtb_range = layout::arm_bootstrap_dtb_range;
            #[cfg(not(feature = "bootstrap"))]
            let dtb_range = layout::dtb_range;
            dtb_range(dtb, 40).map_err(|_| "DTB placement")?;
            // SAFETY: boot input range validated and mapped read-only above.
            let size = unsafe { u32::from_be(read_volatile((dtb + 4) as *const u32)) } as usize;
            dtb_range(dtb, size).map_err(|_| "DTB length")?;
            let tree = unsafe { core::slice::from_raw_parts(dtb as *const u8, size) };
            let (info, cpus) = fdt::parse_platform(tree).map_err(|_| "DTB or missing initrd")?;
            (info, cpus, size)
        };
        #[cfg(feature = "bootstrap")]
        let admit = layout::admit_arm_bootstrap;
        #[cfg(not(feature = "bootstrap"))]
        let admit = layout::admit;
        let plan = admit(&info, image_end, dtb, size).map_err(|_| "boot layout")?;
        if plan.pool != POOL {
            return Err("pool mismatch");
        }
        #[cfg(feature = "large-root")]
        if plan.extra_pool != layout::POOL_EXTRA {
            return Err("supplemental pool mismatch");
        }
        #[cfg(keruba_fixed_server)]
        if (&raw const __server_start) as usize != layout::WORKSPACE.start
            || (&raw const __server_end) as usize > layout::WORKSPACE.end
            || (&raw const __staging_start) as usize != layout::WRITEBACK.start
            || (&raw const __staging_end) as usize > layout::WRITEBACK.end
        {
            return Err("workspace mismatch");
        }
        #[cfg(feature = "disk")]
        let root = info.disk_root();
        #[cfg(not(feature = "disk"))]
        let root = None::<bool>;
        if root.is_none()
            && !info
                .bootargs
                .split(|b| *b == b' ')
                .any(|s| s == b"rdinit=/init")
        {
            return Err("rdinit");
        }
        let audit = info
            .bootargs
            .split(|b| *b == b' ')
            .any(|s| s == b"keruba.audit=memory");
        let cmdline = keruba_linux::vfs::info::CommandLine::new(info.bootargs);
        Ok((plan, audit, cpus, root, cmdline))
    })();
    let (plan, audit, cpus, root, cmdline) = match result {
        Ok(value) => value,
        Err(msg) => {
            uart.write_args(format_args!("Keruba boot refused {msg}\n"));
            poweroff()
        }
    };
    #[cfg(feature = "bootstrap")]
    let tables = unsafe {
        early.initialize_state();
        let tables = &mut *addr_of_mut!(TABLES);
        tables.activate();
        tables
    };
    #[cfg(keruba_fixed_server)]
    if plan.extra_shared {
        tables.enable_extra_shared_cache();
    }
    #[cfg(keruba_runtime)]
    // SAFETY: the complete map was admitted before any loader aliases
    // were installed. CPU 0 owns all pages at this point.
    let pages =
        unsafe { dynamic::initialize(tables, &uart, map) }.expect("physical memory workspace");
    // SAFETY: single owner, validated immutable archive, distinct BSS arenas.
    unsafe {
        start_personality(
            tables,
            uart,
            tick,
            Inputs {
                cmdline,
                cpus,
                audit,
                #[cfg(feature = "xavier-ethernet")]
                rng1_available,
                #[cfg(feature = "xavier-capture")]
                capture_available,
                #[cfg(feature = "xavier-storage")]
                clocks,
                #[cfg(feature = "xavier-ethernet")]
                ethernet_mac,
                root,
                #[cfg(keruba_fixed_server)]
                extra_shared: plan.extra_shared,
                archive: plan.archive,
                #[cfg(keruba_runtime)]
                pages,
            },
        )
    }
}

// The checked leaf format is tied to this profile, including the high
// address bits above the frame index.
#[cfg(not(keruba_runtime))]
const _: () = {
    assert!(POOL.start as u64 == user_leaf::BASE);
    assert!(PAGE as u64 == user_leaf::PAGE_BYTES);
    assert!(POOL.end == POOL.start + user_leaf::FRAME_COUNT * PAGE);
    #[cfg(feature = "large-root")]
    {
        assert!(layout::POOL_EXTRA.start.is_multiple_of(BLOCK));
        assert!(layout::POOL_EXTRA.end.is_multiple_of(BLOCK));
        assert!(layout::SHARED.start.is_multiple_of(BLOCK));
        assert!(layout::SHARED.end.is_multiple_of(BLOCK));
        assert!(layout::WORKSPACE.end.is_multiple_of(BLOCK));
        assert!(layout::SERVER_POOL.end.is_multiple_of(BLOCK));
        assert!(layout::WRITEBACK.end.is_multiple_of(BLOCK));
        let frames = user_leaf::FRAME_COUNT
            + user_leaf::EXTRA_FRAMES
            + (layout::SERVER_POOL.end - layout::SERVER_POOL.start) / PAGE;
        #[cfg(feature = "bootstrap")]
        let frames = frames + layout::BOOTSTRAP_POOL_BYTES / PAGE;
        assert!(FRAMES == frames);
    }
    #[cfg(not(feature = "large-root"))]
    assert!(FRAMES == user_leaf::FRAME_COUNT);
    #[cfg(keruba_fixed_server)]
    {
        assert!(layout::SHARED_EXTRA.start.is_multiple_of(BLOCK));
        assert!(layout::SHARED_EXTRA.end.is_multiple_of(BLOCK));
    }
};

/// Withdraw one 4 KiB mapping, leaving unrelated translations intact.
/// Keep the full invalidation for clearing a table or switching roots.
#[cfg(keruba_runtime)]
fn clear_leaf(table: &mut Table, va: usize) {
    const _: () = assert!(PAGE == 1 << 12);
    assert!(va.is_multiple_of(PAGE) && va < 1 << 39);
    let page = va / PAGE;
    let index = page % 512;
    // SAFETY: the scratch and heap apertures are private to CPU 0.
    // Editing a user leaf requires all other owners to have withdrawn
    // their roots and completed local invalidations. VAAE1 uses VA[55:12]
    // for every ASID on this PE. Complete the invalidation before the
    // caller can publish the same VA or return its frame to the pool.
    unsafe { asm!("dsb ish", options(nostack)) };
    table.set(index, 0);
    unsafe {
        asm!(
            "dsb ishst",
            "tlbi vaae1, {page}",
            "dsb ish",
            "isb",
            page = in(reg) page,
            options(nostack)
        )
    }
    assert_eq!(table.get(index), 0);
}

fn clear(table: &mut Table, i: usize) {
    // SAFETY: mask held. Only this CPU can use its top-level slot.
    // Clearing a shared lower-level slot requires all its users idle.
    unsafe { asm!("dsb ish", options(nostack)) };
    table.set(i, 0);
    invalidate();
    assert_eq!(table.get(i), 0);
}
#[cfg(any(feature = "bootstrap", keruba_runtime))]
fn switch_user(root: &mut Table, table: u64, idle: u64) {
    const _: () = {
        assert!(core::mem::offset_of!(UserTables, l2) == 0);
        assert!(core::mem::offset_of!(UserTables, high_l2) == PAGE);
    };
    // Remove all user directories before invalidating this CPU's cached
    // translations. The supervisor directories and stack stay reachable.
    unsafe { asm!("dsb ish", options(nostack)) };
    root.set(0, 0);
    for slot in HIGH_USER_DIRECTORIES {
        root.set(slot, 0);
    }
    invalidate();
    assert_eq!(root.get(0), 0);
    root.set(0, table);
    for (offset, slot) in HIGH_USER_DIRECTORIES.enumerate() {
        assert_eq!(root.get(slot), 0);
        if table != idle {
            // The ticket carries the low directory's aligned descriptor.
            // Its high directories follow it in the same UserTables object.
            root.set(slot, table + ((offset + 1) * PAGE) as u64);
        }
    }
    publish();
}

impl Mmu {
    pub(super) fn start_workers(&self, count: usize) {
        #[cfg(keruba_xavier)]
        if count > 1 {
            // Before the first secondary enables its MMU, send all the
            // immutable tables reachable by its initial root to the PoC.
            runtime::publish_boot(&self.tables.image);
            runtime::publish_boot(&self.tables.worker_ram);
            runtime::publish_boot(&self.tables.worker_gic);
            runtime::publish_boot(&self.tables.idle);
        }
        // SAFETY: boot CPU only, after one-time GIC setup and layout
        // validation. Both idle and worker_ram are immutable from here.
        unsafe {
            workers::start(
                count,
                self.tables.idle.descriptor(),
                self.tables.worker_ram.descriptor(),
            )
        }
    }
    #[cfg(feature = "paired")]
    pub(super) fn idle_table(&self) -> u64 {
        self.tables.idle.descriptor()
    }
    #[cfg(feature = "paired")]
    pub(super) fn observed_root(&self) -> (Option<usize>, u64) {
        (self.active, self.tables.root.get(0))
    }
    pub(super) fn user_table(&self, slot: usize) -> u64 {
        assert!(!self.active(slot));
        self.tables.users[slot].l2.descriptor()
    }
    pub(super) fn active(&self, slot: usize) -> bool {
        self.active == Some(slot)
    }
    pub(super) fn switch(&mut self, slot: Option<usize>) {
        if slot == self.active {
            return;
        }
        let next = match slot {
            None => self.tables.idle.descriptor(),
            Some(i) => self.tables.users[i].l2.descriptor(),
        };
        #[cfg(any(feature = "bootstrap", keruba_runtime))]
        switch_user(&mut self.tables.root, next, self.tables.idle.descriptor());
        #[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
        {
            clear(&mut self.tables.root, 0);
            self.tables.root.set(0, next);
            publish();
        }
        self.active = slot;
    }
}
fn sync_code() {
    // The board cleans dirty code to PoU before withdrawing the scratch
    // mapping. QEMU TCG has no modeled dirty D-cache.
    unsafe { asm!("dsb sy", "ic ialluis", "dsb sy", "isb", options(nostack)) };
}

fn sync_zero() {
    // SAFETY: complete the exclusive scratch-page writes before readback.
    unsafe { asm!("dsb ish", options(nostack)) };
}

unsafe fn run_user(regs: &mut Registers) -> bool {
    // Only user NZCV flags may survive into the return state. EL0t,
    // AArch64, IRQ enabled. EL1 always runs with all interrupts masked.
    regs.pstate = (regs.pstate & 0xf0000000) | 0x340;
    // SAFETY: matching live context and space, EL1 stack and vectors
    // installed. The leaf returns only after saving that context.
    let irq = unsafe { enter_user(regs) };
    assert_eq!(regs.pstate & 0x1f, 0);
    irq != 0
}

#[cfg(all(keruba_xavier, not(feature = "xavier-storage")))]
pub fn realtime_seconds() -> u64 {
    0
}

#[cfg(feature = "xavier-storage")]
fn rtc_offset(clocks: keruba_linux::xavier::Clocks, uart: &Uart) -> u64 {
    use keruba_linux::xavier::{rtc, storage_window};
    // CBoot resets the on-chip seconds counter even on a warm reboot.
    // The separate MAX20024 calendar retains UTC if it has been set.
    if clocks.pmic {
        // SAFETY: the board's power I²C bus and PMIC were identified in
        // the DT. CPU 0 has exclusive access to the mapped firmware queue
        // and all preceding storage, Ethernet and RNG requests have ended.
        let mut bus = unsafe {
            ports::host::Bus::new(counter_hz(), |pa| {
                storage_window::alias(pa).expect("BPMP register")
            })
        };
        let sample = ports::bpmp::Channel::open(&mut bus)
            .and_then(|mut channel| channel.calendar(&mut bus))
            .and_then(|fields| rtc::calendar_ns(fields).ok_or(ports::bpmp::Error::Reply));
        match sample {
            Ok(ns) => {
                let offset = ns.saturating_sub(nanos());
                uart.write_args(format_args!(
                    "Keruba MAX20024 RTC {} UTC seconds\n",
                    ns / 1_000_000_000
                ));
                return offset;
            }
            Err(error) => {
                uart.write_args(format_args!("Keruba MAX20024 RTC unavailable {error:?}\n"))
            }
        }
    }
    if !clocks.tegra {
        return 0;
    }
    let alias = storage_window::alias(rtc::BASE).expect("RTC page");
    // Only CPU 0 samples the shared seconds latch. CLOCK_REALTIME then
    // advances from the generic timer independently of the device.
    match rtc::snapshot(|offset| {
        assert!(offset < PAGE && offset.is_multiple_of(4));
        // SAFETY: checked DT bank and aligned in-page address in CPU 0's
        // EL1 Device mapping. Complete each load before the next one.
        unsafe {
            let value = read_volatile((alias + offset) as *const u32);
            asm!("dmb oshld", options(nostack, preserves_flags));
            value
        }
    }) {
        // Treat the reset counter as uptime, never as calendar time.
        Some(ns) if ns >= 946_684_800_000_000_000 => {
            let offset = ns.saturating_sub(nanos());
            uart.write_args(format_args!(
                "Keruba Tegra RTC {}.{:03} UTC seconds\n",
                ns / 1_000_000_000,
                (ns / 1_000_000) % 1000
            ));
            offset
        }
        _ => {
            uart.write_line("Keruba Tegra RTC unavailable or reset");
            0
        }
    }
}

#[cfg(not(keruba_xavier))]
/// Whole seconds since the epoch from the virt board's PL031. Read at boot
/// only, then interpolate using the monotonic counter. The device lives in
/// the same privileged Device block as the UART.
pub fn realtime_seconds() -> u64 {
    // SAFETY: identity-mapped read-only PL031 data register on the fixed board.
    unsafe { read_volatile(0x0901_0000 as *const u32) as u64 }
}
pub fn counter_hz() -> u64 {
    let hz: u64;
    // SAFETY: read-only system counter frequency, checked in Tick::claim.
    unsafe { asm!("mrs {}, cntfrq_el0",out(reg) hz, options(nostack,nomem)) };
    hz
}
