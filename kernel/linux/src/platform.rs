//! Trusted CPU boundary. All hardware table writes and user-pointer
//! dereferences stay here. The Linux personality only receives checked copies.
#![allow(unsafe_code)]
use super::{Effect, Ledger, Memory, Perm, Registers, user_leaf};
#[path = "shared_leaf.rs"]
mod shared_leaf;
#[cfg(feature = "server-root")]
#[path = "text_leaf.rs"]
mod text_leaf;
#[cfg(feature = "server-root")]
const _: () = {
    assert!(text_leaf::START as usize == layout::TEXT.start);
    assert!(text_leaf::FRAMES * PAGE == layout::TEXT.end - layout::TEXT.start);
};
use arch_aarch64::{
    console::Uart,
    cpu, emergency,
    runtime::{self, Tick},
};
use core::{
    arch::{asm, global_asm},
    panic::PanicInfo,
    ptr::{addr_of_mut, read_volatile, write_volatile},
};
use keruba_linux::{
    fdt,
    layout::{self, INPUTS, PAGE, POOL},
};

global_asm!(include_str!("entry.S"));

#[path = "workers.rs"]
mod workers;
pub(super) use workers::{await_trap, complete, healthy, park, post};

unsafe extern "C" {
    static __image_end: u8;
    static __ro_start: u8;
    static __rw_start: u8;
    #[cfg(feature = "server-root")]
    static __server_start: u8;
    #[cfg(feature = "server-root")]
    static __server_end: u8;
    #[cfg(feature = "server-root")]
    static __staging_start: u8;
    #[cfg(feature = "server-root")]
    static __staging_end: u8;
    static __stack_bottom: u8;
    static __secondary_stacks: u8;
    static __emergency_stacks: u8;
    fn enter_user(regs: &mut Registers) -> u64;
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    #[cfg(feature = "diagnostics")]
    crate::diagnostics::panic();
    if cpu::mpidr_aff0() != 0 {
        workers::fail()
    }
    emergency::report("Keruba", info)
}

#[unsafe(no_mangle)]
extern "C" fn linux_fatal(slot: usize, esr: usize, pc: usize, far: usize) -> ! {
    panic!("EL1 exception slot={slot} esr={esr:#x} pc={pc:#x} far={far:#x}")
}

pub fn poweroff() -> ! {
    cpu::full_barrier();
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
const SCRATCH: usize = 0x6000_0000;
pub const SPACES: usize = if cfg!(feature = "server-root") {
    40
} else {
    24
};
pub const REGIONS: usize = 32;
pub const FRAMES: usize = layout::user_pool_bytes() / PAGE;

#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct Table([u64; 512]);
const ZERO: Table = Table([0; 512]);

impl Table {
    fn descriptor(&self) -> u64 {
        (self as *const Self as u64) | 3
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
    fn devices(&mut self) {
        for base in [0x0800_0000usize, 0x0900_0000] {
            self.set(base / BLOCK, base as u64 | DEVICE);
        }
    }
}

#[derive(Clone, Copy)]
struct UserTables {
    l2: Table,
    leaves: [Table; REGIONS],
}
struct Tables {
    root: Table,
    idle: Table,
    ram: Table,
    worker_ram: Table,
    image: [Table; 32],
    scratch: Table,
    #[cfg(any(keruba_network, feature = "disk"))]
    transports: Table,
    users: [UserTables; SPACES],
}
static mut TABLES: Tables = Tables {
    root: ZERO,
    idle: ZERO,
    ram: ZERO,
    worker_ram: ZERO,
    image: [ZERO; 32],
    scratch: ZERO,
    #[cfg(any(keruba_network, feature = "disk"))]
    transports: ZERO,
    users: [UserTables {
        l2: ZERO,
        leaves: [ZERO; REGIONS],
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

impl Tables {
    /// Run only before taking the RAM bank. The entire candidate pool stays
    /// unmapped. The upper, withheld input region is read-only and XN.
    unsafe fn activate(&mut self) {
        let ro = (&raw const __ro_start) as usize;
        let rw = (&raw const __rw_start) as usize;
        let end = (&raw const __image_end) as usize;
        let guard = (&raw const __stack_bottom) as usize - PAGE;
        let secondary = (&raw const __secondary_stacks) as usize;
        let emergency = (&raw const __emergency_stacks) as usize;
        assert_eq!(emergency, secondary + 3 * 0x21000);
        assert_eq!(end, emergency + 4 * 0x9000);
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
            self.image[b].set((pa / PAGE) % 512, pa as u64 | flags | 3);
            self.ram.set(b, self.image[b].descriptor());
        }
        // This immutable view stops at the linked image. The input
        // reservation and transient scratch alias belong only to CPU 0.
        self.worker_ram = self.ram;
        #[cfg(not(keruba_shared))]
        {
            // Reserve a privileged, non-executable CPU 0 view. A worker
            // uses only the individual user leaves for shared pages.
            assert!(end <= layout::SHARED.start);
            let pa = layout::SHARED.start;
            let block = (pa / BLOCK) % 512;
            assert_eq!(self.ram.get(block), 0);
            self.ram.set(block, pa as u64 | KERNEL | 1);
        }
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
        self.idle.devices();
        for user in &mut self.users {
            user.l2.devices()
        }
        #[cfg(any(keruba_network, feature = "disk"))]
        {
            // Only the 32 fixed MMIO slots. All remain privileged Device-nGnRnE
            // with PXN and UXN in every address space, including the idle one.
            const BASE: usize = 0x0a00_0000;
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
        self.root.set(0, self.idle.descriptor());
        self.root.set(1, self.ram.descriptor());
        // SAFETY: the identity mappings cover all CPU 0 bootstrap state.
        unsafe { enable_mmu(self.root.descriptor() & !3) }
    }

    #[cfg(feature = "server-root")]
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
    sctlr = (sctlr & !0x0700001a) | 0x81005;
    // SAFETY: initial entry, no prior translation or cached data. The
    // executable, live stack and all table pages have identity mappings.
    unsafe {
        asm!("dsb sy", "msr mair_el1, {mair}", "msr tcr_el1, {tcr}",
                 "msr ttbr0_el1, {ttbr}", "msr ttbr1_el1, xzr",
                 "msr cpacr_el1, {fp}", "isb", "tlbi vmalle1", "ic iallu",
                 "dsb sy", "isb", "msr sctlr_el1, {ctl}", "isb",
                 mair=in(reg) 0xffu64, tcr=in(reg) 0xb5903519u64,
                 ttbr=in(reg) base, fp=in(reg) 3u64<<20, ctl=in(reg) sctlr,
                 options(nostack));
    }
    let ctl: u64;
    let root: u64;
    unsafe { asm!("mrs {}, sctlr_el1","mrs {}, ttbr0_el1",out(reg) ctl, out(reg) root) };
    assert_eq!(ctl & 0x81005, 0x81005);
    assert_eq!(root, base);
}

/// The only handle to this boot's table storage. It never escapes the memory
/// owner, which serializes access with execution and keeps its own effect log.
#[unsafe(no_mangle)]
unsafe extern "C" fn linux_boot(dtb: usize) -> ! {
    // SAFETY: single boot entry after BSS initialization, no earlier reference.
    let tables = unsafe { &mut *addr_of_mut!(TABLES) };
    unsafe { tables.activate() };
    let (uart, tick) = unsafe { runtime::claim() }.expect("virt platform");
    uart.write_args(format_args!("Keruba arm64 / FDT {dtb:#x}\n"));
    let image_end = (&raw const __image_end) as usize;
    let result = (|| {
        layout::dtb_range(dtb, 40).map_err(|_| "DTB placement")?;
        // SAFETY: boot input range validated and mapped read-only above.
        let size = unsafe { u32::from_be(read_volatile((dtb + 4) as *const u32)) } as usize;
        layout::dtb_range(dtb, size).map_err(|_| "DTB length")?;
        let tree = unsafe { core::slice::from_raw_parts(dtb as *const u8, size) };
        let (info, cpus) = fdt::parse_platform(tree).map_err(|_| "DTB or missing initrd")?;
        let plan = layout::admit(&info, image_end, dtb, size).map_err(|_| "boot layout")?;
        if plan.pool != POOL {
            return Err("pool mismatch");
        }
        #[cfg(feature = "large-root")]
        if plan.extra_pool != layout::POOL_EXTRA {
            return Err("supplemental pool mismatch");
        }
        #[cfg(feature = "server-root")]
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
    #[cfg(feature = "server-root")]
    if plan.extra_shared {
        tables.enable_extra_shared_cache();
    }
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
                root,
                #[cfg(feature = "server-root")]
                extra_shared: plan.extra_shared,
                archive: plan.archive,
            },
        )
    }
}

// The checked leaf format is tied to this profile, including the high
// address bits above the frame index.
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
        assert!(
            FRAMES
                == user_leaf::FRAME_COUNT
                    + user_leaf::EXTRA_FRAMES
                    + (layout::SERVER_POOL.end - layout::SERVER_POOL.start) / PAGE
        );
    }
    #[cfg(not(feature = "large-root"))]
    assert!(FRAMES == user_leaf::FRAME_COUNT);
    #[cfg(feature = "server-root")]
    {
        assert!(layout::SHARED_EXTRA.start.is_multiple_of(BLOCK));
        assert!(layout::SHARED_EXTRA.end.is_multiple_of(BLOCK));
    }
};

fn clear(table: &mut Table, i: usize) {
    // SAFETY: mask held. Only this CPU can use its top-level slot.
    // Clearing a shared lower-level slot requires all its users idle.
    unsafe { asm!("dsb ish", options(nostack)) };
    table.set(i, 0);
    invalidate();
    assert_eq!(table.get(i), 0);
}
impl Mmu {
    pub(super) fn start_workers(&self, count: usize) {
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
        clear(&mut self.tables.root, 0);
        self.tables.root.set(0, next);
        publish();
        self.active = slot;
    }
}
fn sync_code() {
    // QEMU TCG has coherent RAM and no modeled dirty D-cache.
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
