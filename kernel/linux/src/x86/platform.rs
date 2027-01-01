//! CPU boundary for q35. Spaces have private user intervals and common
//! supervisor mappings. No supervisor direct map of private user RAM.
#![allow(unsafe_code)]
use super::{Effect, Ledger, Memory, Perm, Registers, user_leaf};
#[cfg(keruba_runtime)]
#[path = "boot_memory.rs"]
mod boot_memory;
#[cfg(keruba_runtime)]
#[path = "../xavier/dynamic.rs"]
pub(super) mod dynamic;
use core::{
    arch::{asm, global_asm},
    panic::PanicInfo,
    ptr::{addr_of_mut, read_volatile, write_volatile},
};
use keruba_linux::{
    layout::{self, PAGE, POOL},
    pvh,
};

#[path = "../shared_leaf.rs"]
mod shared_leaf;
#[cfg(keruba_fixed_server)]
use super::text_leaf;

#[path = "cpu.rs"]
mod cpu;
#[path = "workers.rs"]
mod workers;
pub use cpu::{Tick, Uart, counter_hz, nanos, poweroff, realtime_seconds};
pub(super) use workers::{await_trap, complete, healthy, park, post};

global_asm!(
    include_str!("boot.S"),
    include_str!("entry.S"),
    options(att_syntax)
);
include!("../platform_common.rs");

const OFFSET: usize = 1 << 30;
const BLOCK: usize = 1 << 21;
const PCI_BASE: usize = 0xc000_0000;
#[cfg(feature = "bootstrap")]
const HIGH_USER_PDP: core::ops::Range<usize> = 4..8;
#[cfg(keruba_runtime)]
const HIGH_USER_PDP: core::ops::Range<usize> =
    super::HIGH_USER_START / OFFSET..super::USER_LIMIT / OFFSET;
// A separate supervisor slot lets all CPU 0 roots share one heap and
// metadata directory without installing either aperture on a worker.
#[cfg(keruba_runtime)]
const RUNTIME_PML4: usize = 1;
#[cfg(keruba_runtime)]
const RUNTIME_WINDOW: usize = RUNTIME_PML4 * 512 * OFFSET;
#[cfg(keruba_runtime)]
const HEAP: usize = RUNTIME_WINDOW + 256 * OFFSET;
#[cfg(keruba_runtime)]
const _: () = {
    #[cfg(keruba_high_pci)]
    {
        assert!(layout::RUNTIME_PCI.start == HEAP - OFFSET);
        assert!(layout::RUNTIME_PCI.end == layout::RUNTIME_PCI.start + BLOCK);
    }
    assert!(super::USER_LIMIT.is_multiple_of(OFFSET));
    assert!(HIGH_USER_PDP.start >= 4 && HIGH_USER_PDP.end <= 512);
};
#[cfg(feature = "bootstrap")]
const _: () = {
    assert!(HIGH_USER_PDP.start * OFFSET == crate::vm::START);
    assert!(HIGH_USER_PDP.end * OFFSET == crate::vm::END);
    assert!(crate::vm::END == layout::BOOTSTRAP_PCI.start);
};
const SCRATCH: usize = 0x6000_0000;
const NX: u64 = 1 << 63;
const PRESENT: u64 = 1 | 0x20;
const RW: u64 = 2 | 0x40;
const USER: u64 = 4;
const HUGE: u64 = 0x80;
const KERNEL: u64 = NX | PRESENT | RW;
pub const SPACES: usize = if cfg!(feature = "server-root") {
    40
} else {
    24
};
pub const REGIONS: usize = if cfg!(keruba_runtime) {
    super::USER_LIMIT / BLOCK
} else if cfg!(feature = "bootstrap") {
    1024
} else {
    32
};
pub const FRAMES: usize = layout::user_pool_bytes() / PAGE;
const _: () = {
    assert!((POOL.start - OFFSET) as u64 == user_leaf::BASE);
    assert!(PAGE as u64 == user_leaf::PAGE_BYTES);
    let banks = if cfg!(feature = "server-root") {
        4
    } else if cfg!(feature = "large-root") {
        2
    } else {
        1
    };
    #[cfg(feature = "bootstrap")]
    let banks = banks + layout::BOOTSTRAP_POOL_BYTES / (user_leaf::FRAME_COUNT * PAGE);
    assert!(FRAMES == user_leaf::FRAME_COUNT * banks);
    #[cfg(keruba_fixed_server)]
    assert!(text_leaf::FRAMES * PAGE == layout::TEXT.end - layout::TEXT.start);
    assert!(layout::INPUTS.start == POOL.end);
    assert!(layout::INPUTS.end == OFFSET + pvh::RAM_END);
};

#[cfg(feature = "bootstrap")]
const _: () = {
    assert!(layout::BOOTSTRAP_STATE.start >= SCRATCH + BLOCK);
    assert!(layout::BOOTSTRAP_STATE.end <= 2 * OFFSET);
    assert!(layout::REMAP_SCRATCH.start == 2 * OFFSET);
    assert!(layout::REMAP_SCRATCH.end <= 3 * OFFSET);
    assert!(layout::REMAP_SCRATCH.end - OFFSET == layout::BOOTSTRAP_POOLS[0].start);
    assert!(layout::REMAP_SCRATCH.end.is_multiple_of(BLOCK));
    assert!(layout::REMAP_SCRATCH.start.is_multiple_of(BLOCK));
    assert!(
        layout::REMAP_SCRATCH
            .start
            .is_multiple_of(keruba_linux::ext4::BLOCK_SIZE)
    );
};

#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct Table([u64; 512]);
const ZERO: Table = Table([0; 512]);
impl Table {
    fn physical(&self) -> u64 {
        let p = self as *const Self as usize;
        #[cfg(keruba_runtime)]
        if p >= HEAP {
            return dynamic::table_address(p);
        }
        let admitted = (OFFSET..POOL.start).contains(&p);
        #[cfg(feature = "bootstrap")]
        let admitted = admitted || bootstrap_state().contains(&p);
        assert!(admitted);
        (p - OFFSET) as u64
    }
    fn descriptor(&self) -> u64 {
        self.physical() | PRESENT | RW | USER
    }
    fn supervisor(&self) -> u64 {
        self.physical() | PRESENT | RW
    }
    fn set(&mut self, i: usize, word: u64) {
        // SAFETY: aligned and uniquely owned. A/D bits are preset so
        // the CPU never needs to write a present descriptor.
        unsafe { write_volatile(&mut self.0[i], word) };
    }
    fn get(&self, i: usize) -> u64 {
        // SAFETY: aligned observed entry in the same live table.
        unsafe { read_volatile(&self.0[i]) }
    }
}

#[derive(Clone, Copy)]
struct Root {
    pml4: Table,
    pdp: Table,
}
struct UserTables {
    root: Root,
    #[cfg(keruba_runtime)]
    worker_root: Root,
    l2: Table,
    #[cfg(any(feature = "bootstrap", keruba_runtime))]
    high_l2: [Table; HIGH_USER_PDP.end - HIGH_USER_PDP.start],
    #[cfg(not(keruba_runtime))]
    leaves: [Table; REGIONS],
    #[cfg(keruba_runtime)]
    leaves: dynamic::RegionPages<Table>,
}
struct Tables {
    idle: Root,
    ram: Table,
    #[cfg(keruba_runtime)]
    worker_idle: Root,
    #[cfg(keruba_runtime)]
    worker_ram: Table,
    #[cfg(keruba_runtime)]
    cpu0_high: Table,
    #[cfg(keruba_runtime)]
    inputs: [Table; boot_memory::INPUT_TABLES],
    #[cfg(keruba_runtime)]
    metadata: [Table; super::runtime_plan::MAX_METADATA_DIRS],
    #[cfg(feature = "bootstrap")]
    remap: Table,
    pci: Table,
    #[cfg(keruba_high_pci)]
    pci_high: Table,
    image: [Table; 32],
    scratch: Table,
    users: [UserTables; SPACES],
}
const EMPTY_ROOT: Root = Root {
    pml4: ZERO,
    pdp: ZERO,
};
#[cfg_attr(feature = "bootstrap", unsafe(link_section = ".bss.keruba_bootstrap"))]
static mut TABLES: Tables = Tables {
    idle: EMPTY_ROOT,
    ram: ZERO,
    #[cfg(keruba_runtime)]
    worker_idle: EMPTY_ROOT,
    #[cfg(keruba_runtime)]
    worker_ram: ZERO,
    #[cfg(keruba_runtime)]
    cpu0_high: ZERO,
    #[cfg(keruba_runtime)]
    inputs: [ZERO; boot_memory::INPUT_TABLES],
    #[cfg(keruba_runtime)]
    metadata: [ZERO; super::runtime_plan::MAX_METADATA_DIRS],
    #[cfg(feature = "bootstrap")]
    remap: ZERO,
    pci: ZERO,
    #[cfg(keruba_high_pci)]
    pci_high: ZERO,
    image: [ZERO; 32],
    scratch: ZERO,
    users: [const {
        UserTables {
            root: EMPTY_ROOT,
            #[cfg(keruba_runtime)]
            worker_root: EMPTY_ROOT,
            l2: ZERO,
            #[cfg(any(feature = "bootstrap", keruba_runtime))]
            high_l2: [ZERO; HIGH_USER_PDP.end - HIGH_USER_PDP.start],
            #[cfg(not(keruba_runtime))]
            leaves: [ZERO; REGIONS],
            #[cfg(keruba_runtime)]
            leaves: dynamic::RegionPages::EMPTY,
        }
    }; SPACES],
};

unsafe extern "C" {
    static __image_start: u8;
    static __ro_start: u8;
    static __rw_start: u8;
    static __stack_bottom: u8;
    static __secondary_stacks: u8;
    static __image_end: u8;
    static ap_start: u8;
    static ap_end: u8;
    #[cfg(feature = "bootstrap")]
    static __bootstrap_state_start: u8;
    #[cfg(feature = "bootstrap")]
    static __bootstrap_state_end: u8;
    #[cfg(feature = "bootstrap")]
    static mut boot_pd: Table;
}

#[cfg(feature = "bootstrap")]
fn bootstrap_state() -> core::ops::Range<usize> {
    (&raw const __bootstrap_state_start) as usize..(&raw const __bootstrap_state_end) as usize
}

#[cfg(feature = "bootstrap")]
fn initialize_bootstrap_state(high_mmio: Option<&core::ops::Range<usize>>) {
    use core::arch::x86_64::__cpuid;

    let end = high_mmio.map_or(layout::BOOTSTRAP_POOLS[1].end, |range| range.end);
    let bits = usize::BITS - (end - 1).leading_zeros();
    let width = if __cpuid(0x8000_0000).eax >= 0x8000_0008 {
        __cpuid(0x8000_0008).eax & 0xff
    } else {
        0
    };
    assert!(
        width >= bits,
        "physical width {width}, bootstrap requires {bits}"
    );
    let state = bootstrap_state();
    assert!(state.start == layout::BOOTSTRAP_STATE.start && state.start < state.end);
    assert!(state.end <= layout::BOOTSTRAP_STATE.end);
    assert!(state.start.is_multiple_of(BLOCK) && state.end.is_multiple_of(BLOCK));
    // SAFETY: this is the BSP, after PVH admitted the whole arena. The boot
    // directory is identity mapped at its physical address, APs are still
    // stopped, and Rust has not borrowed any of the high statics yet.
    let boot = unsafe { &mut *addr_of_mut!(boot_pd) };
    for va in state.clone().step_by(BLOCK) {
        let pa = va - OFFSET;
        assert_eq!(boot.get(pa / BLOCK), 0);
        boot.set(pa / BLOCK, pa as u64 | KERNEL | HUGE);
    }
    switch_root(current_root());
    // SAFETY: the activated supervisor arena is writable and contains the
    // zero-initialized NOBITS objects. No references to them exist yet.
    unsafe { core::ptr::write_bytes(state.start as *mut u8, 0, state.len()) };
}

impl Root {
    fn build(&mut self, ram: &Table, pci: &Table) {
        self.pdp.set(1, ram.supervisor());
        self.pdp.set(3, pci.supervisor());
        self.pml4.set(0, self.pdp.descriptor());
    }
}
impl Tables {
    unsafe fn activate(
        &mut self,
        #[cfg(keruba_high_pci)] high_mmio: Option<usize>,
        #[cfg(keruba_runtime)] archive: core::ops::Range<usize>,
    ) {
        let start = (&raw const __image_start) as usize;
        let ro = (&raw const __ro_start) as usize;
        let rw = (&raw const __rw_start) as usize;
        let guard = (&raw const __stack_bottom) as usize - PAGE;
        let ap = (&raw const __secondary_stacks) as usize;
        let end = (&raw const __image_end) as usize;
        assert!(start == OFFSET + BLOCK && end <= POOL.start);
        for va in (start..end).step_by(PAGE) {
            if va == guard || (va >= ap && (va - ap).is_multiple_of(0x21000)) {
                continue;
            }
            let pa = va - OFFSET;
            let flags = match va {
                v if v < ro => PRESENT,
                v if v < rw => PRESENT | NX,
                _ => KERNEL,
            };
            self.image[pa / BLOCK].set(pa / PAGE % 512, pa as u64 | flags);
        }
        for (i, pt) in self.image.iter().enumerate() {
            self.ram.set(i, pt.supervisor());
        }
        #[cfg(keruba_runtime)]
        {
            self.worker_ram = self.ram;
            boot_memory::map_inputs(self, archive);
        }
        #[cfg(not(any(keruba_runtime, keruba_shared)))]
        {
            // The final image table is empty. Replace its pointer with
            // the privileged, non-executable anonymous frame window.
            assert!(end <= layout::SHARED.start);
            let pa = layout::SHARED.start - OFFSET;
            self.ram.set(pa / BLOCK, pa as u64 | KERNEL | HUGE);
        }
        // Keep private frames unmapped in the supervisor window. PVH
        // admits archives only above the last reserved bank.
        #[cfg(not(any(feature = "server-root", keruba_runtime)))]
        for va in layout::INPUTS.step_by(BLOCK) {
            #[cfg(keruba_shared)]
            if va < layout::SHARED.end {
                continue;
            }
            let pa = va - OFFSET;
            self.ram.set(pa / BLOCK, pa as u64 | PRESENT | NX | HUGE);
        }
        #[cfg(keruba_shared)]
        for range in [
            layout::SHARED,
            layout::SHARED_EXTRA,
            layout::WORKSPACE,
            layout::WRITEBACK,
        ] {
            assert!(range.start.is_multiple_of(BLOCK) && range.end.is_multiple_of(BLOCK));
            for va in range.step_by(BLOCK) {
                let pa = va - OFFSET;
                self.ram.set(pa / BLOCK, pa as u64 | KERNEL | HUGE);
            }
        }
        #[cfg(keruba_fixed_server)]
        for va in layout::TEXT.step_by(BLOCK) {
            let index = (va - layout::TEXT.start) / PAGE;
            let pa = text_leaf::encode(index, Perm::None).expect("snapshot mapping");
            assert!(pa.is_multiple_of(BLOCK as u64));
            self.ram
                .set((va - OFFSET) / BLOCK, pa | PRESENT | NX | HUGE);
        }
        self.ram
            .set((SCRATCH - OFFSET) / BLOCK, self.scratch.supervisor());
        #[cfg(feature = "bootstrap")]
        for va in bootstrap_state().step_by(BLOCK) {
            let pa = va - OFFSET;
            self.ram.set(pa / BLOCK, pa as u64 | KERNEL | HUGE);
        }
        #[cfg(feature = "bootstrap")]
        for va in layout::REMAP_SCRATCH.step_by(BLOCK) {
            let pa = va - OFFSET;
            self.remap
                .set((va - 2 * OFFSET) / BLOCK, pa as u64 | KERNEL | HUGE);
        }
        // The 32-bit PCI window also covers the xAPIC.
        // PAT index 3 (PCD and PWT) selects uncached device access.
        for i in 0..512 {
            self.pci
                .set(i, (PCI_BASE + i * BLOCK) as u64 | KERNEL | HUGE | 0x18);
        }
        #[cfg(keruba_high_pci)]
        if let Some(pa) = high_mmio {
            self.pci_high.set(0, pa as u64 | KERNEL | HUGE | 0x18);
            #[cfg(keruba_runtime)]
            {
                // Share the uncached supervisor mapping across CPU 0's roots.
                // The worker roots never reference this directory.
                let slot = (layout::RUNTIME_PCI.start - RUNTIME_WINDOW) / OFFSET;
                assert_eq!(self.cpu0_high.get(slot), 0);
                self.cpu0_high.set(slot, self.pci_high.supervisor());
            }
        }
        self.idle.build(&self.ram, &self.pci);
        #[cfg(keruba_runtime)]
        {
            self.idle
                .pml4
                .set(RUNTIME_PML4, self.cpu0_high.supervisor());
            self.worker_idle.build(&self.worker_ram, &self.pci);
        }
        #[cfg(feature = "bootstrap")]
        {
            self.idle.pdp.set(2, self.remap.supervisor());
            if high_mmio.is_some() {
                self.idle.pdp.set(
                    layout::BOOTSTRAP_PCI.start / OFFSET,
                    self.pci_high.supervisor(),
                );
            }
        }
        for u in &mut self.users {
            u.root.build(&self.ram, &self.pci);
            u.root.pdp.set(0, u.l2.descriptor());
            #[cfg(keruba_runtime)]
            {
                u.root.pml4.set(RUNTIME_PML4, self.cpu0_high.supervisor());
                u.worker_root.build(&self.worker_ram, &self.pci);
                u.worker_root.pdp.set(0, u.l2.descriptor());
                for (i, directory) in HIGH_USER_PDP.zip(&u.high_l2) {
                    let descriptor = directory.descriptor();
                    u.root.pdp.set(i, descriptor);
                    u.worker_root.pdp.set(i, descriptor);
                }
            }
            #[cfg(feature = "bootstrap")]
            {
                u.root.pdp.set(2, self.remap.supervisor());
                if high_mmio.is_some() {
                    u.root.pdp.set(
                        layout::BOOTSTRAP_PCI.start / OFFSET,
                        self.pci_high.supervisor(),
                    );
                }
                for (i, directory) in HIGH_USER_PDP.zip(&u.high_l2) {
                    u.root.pdp.set(i, directory.descriptor());
                }
            }
        }
        switch_root(self.idle.pml4.physical());
        #[cfg(keruba_high_pci)]
        if let Some(pa) = high_mmio {
            crate::virtio::bind_high_aperture(pa);
        }
    }
}

/// CR4.PCIDE and CR4.PGE stay clear. Every root load is a full local
/// invalidation. Workers return to the idle root before returning a ticket.
fn switch_root(pa: u64) {
    assert_eq!(pa & 4095, 0);
    // SAFETY: called only with private, built roots sharing the current
    // kernel mappings. MOV CR3 serializes previous accesses.
    unsafe { asm!("mov cr3, {}",in(reg) pa,options(nostack,preserves_flags)) };
}
fn current_root() -> u64 {
    // SAFETY: kernel mode, PCID disabled. The address is page aligned.
    let current: u64;
    unsafe { asm!("mov {}, cr3", out(reg) current, options(nostack, preserves_flags)) };
    current
}

fn publish() {
    // SAFETY: normal write-back page tables. Pair with the worker release
    // or an IRET on this CPU before using a newly published translation.
    unsafe { asm!("mfence", options(nostack, preserves_flags)) };
}
fn clear(table: &mut Table, i: usize) {
    table.set(i, 0);
    // SAFETY: only CPU 0 can have this user mapping or use the scratch
    // window. No worker retains translations from its last ticket.
    unsafe { asm!("mov {t}, cr3","mov cr3, {t}", t=out(reg) _,options(nostack,preserves_flags)) };
    assert_eq!(table.get(i), 0);
}
#[cfg(keruba_runtime)]
fn clear_leaf(table: &mut Table, va: usize) {
    assert!(va.is_multiple_of(PAGE));
    let index = va / PAGE % 512;
    table.set(index, 0);
    // SAFETY: CPU 0 owns the heap and scratch apertures. User aliases can
    // be edited only after other CPUs have acknowledged leaving the root.
    unsafe { asm!("invlpg [{}]", in(reg) va, options(nostack, preserves_flags)) };
    assert_eq!(table.get(index), 0);
}

fn sync_zero() {
    publish()
}
fn sync_code() {
    publish()
}

impl Mmu {
    pub(super) fn start_workers(&self, count: usize) {
        #[cfg(keruba_runtime)]
        let idle = &self.tables.worker_idle;
        #[cfg(not(keruba_runtime))]
        let idle = &self.tables.idle;
        workers::start(count, idle.pml4.physical());
    }
    #[cfg(feature = "paired")]
    pub(super) fn idle_table(&self) -> u64 {
        self.tables.idle.pml4.physical()
    }
    #[cfg(feature = "paired")]
    pub(super) fn observed_root(&self) -> (Option<usize>, u64) {
        let installed = current_root();
        #[cfg(keruba_runtime)]
        if let Some(slot) = self.active {
            let user = &self.tables.users[slot];
            assert_eq!(installed, user.root.pml4.physical());
            // Both roots select the same user directories. The paired
            // protocol names them by the worker root shared with its ticket.
            return (Some(slot), user.worker_root.pml4.physical());
        }
        #[cfg(keruba_runtime)]
        assert_eq!(installed, self.tables.idle.pml4.physical());
        (self.active, installed)
    }
    pub(super) fn user_table(&self, slot: usize) -> u64 {
        assert!(!self.active(slot));
        let user = &self.tables.users[slot];
        #[cfg(keruba_runtime)]
        return user.worker_root.pml4.physical();
        #[cfg(not(keruba_runtime))]
        return user.root.pml4.physical();
    }
    pub(super) fn active(&self, slot: usize) -> bool {
        self.active == Some(slot)
    }
    pub(super) fn switch(&mut self, slot: Option<usize>) {
        if self.active != slot {
            let root = match slot {
                None => &self.tables.idle,
                Some(n) => &self.tables.users[n].root,
            };
            switch_root(root.pml4.physical());
            self.active = slot;
        }
    }
}

unsafe fn run_user(regs: &mut Registers) -> bool {
    // SAFETY: the selected CPU holds the live context. Any second
    // CPU on this root holds separate registers. A/D bits are preset.
    unsafe { cpu::run(regs) }
}
#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    #[cfg(feature = "diagnostics")]
    crate::diagnostics::panic();
    cpu::emergency(format_args!("Keruba panic {info}\n"))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn x86_boot(info: usize, secondary: usize) -> ! {
    if secondary != 0 {
        workers::secondary(info);
    }
    let uart = cpu::console();
    uart.write_args(format_args!("Keruba x86_64 / PVH {info:#x}\n"));
    let byte = |pa| {
        // SAFETY: admission limits each byte to the temporary 512 MiB map.
        unsafe { read_volatile((pa + OFFSET) as *const u8) }
    };
    #[cfg(keruba_high_pci)]
    let high_mmio = crate::virtio::high_aperture().unwrap_or_else(|errno| {
        cpu::emergency(format_args!("Keruba boot refused PCI BARs errno {errno}\n"))
    });
    #[cfg(not(keruba_high_pci))]
    let high_mmio: Option<core::ops::Range<usize>> = None;
    #[cfg(not(keruba_pvh_ram))]
    let admission = pvh::admit_with_mmio(info, byte, high_mmio.clone());
    #[cfg(all(keruba_pvh_ram, not(keruba_runtime)))]
    let admission = {
        let physical = |span: core::ops::Range<usize>| span.start - OFFSET..span.end - OFFSET;
        let image_end = (&raw const __image_end) as usize;
        let inherited = [
            // The low PVH stub, kernel segments, BSS, stacks and page tables.
            0x10_0000..image_end - OFFSET,
            physical(layout::SHARED),
            #[cfg(keruba_shared)]
            physical(layout::SHARED_EXTRA),
            #[cfg(keruba_shared)]
            physical(layout::WORKSPACE),
            #[cfg(keruba_shared)]
            physical(layout::WRITEBACK),
            #[cfg(keruba_shared)]
            physical(layout::TEXT),
            #[cfg(feature = "bootstrap")]
            physical(bootstrap_state()),
            #[cfg(feature = "bootstrap")]
            physical(layout::REMAP_SCRATCH),
            PCI_BASE..PCI_BASE + OFFSET,
        ];
        pvh::admit_with_ram(info, byte, high_mmio.clone(), &inherited)
    };
    #[cfg(keruba_runtime)]
    let admission = {
        let image = 0x10_0000..(&raw const __image_end) as usize - OFFSET;
        pvh::admit_runtime(
            info,
            byte,
            image,
            &[PCI_BASE..PCI_BASE + OFFSET],
            high_mmio.as_ref(),
        )
    };
    let plan = match admission {
        Ok(plan) => plan,
        Err(e) => cpu::emergency(format_args!("Keruba boot refused {e}\n")),
    };
    #[cfg(keruba_pvh_ram)]
    let (plan, pvh_ram) = plan;
    #[cfg(keruba_runtime)]
    if !boot_memory::supports_ram(&pvh_ram, &plan.archive, high_mmio.as_ref()) {
        cpu::emergency(format_args!("Keruba boot refused PVH physical width\n"));
    }
    #[cfg(keruba_runtime)]
    {
        uart.write_args(format_args!("Keruba PVH RAM {pvh_ram}\n"));
        uart.write_args(format_args!(
            "Keruba PVH initrd physical {:#x}..{:#x}\n",
            plan.archive.start, plan.archive.end
        ));
    }
    let cpus = cpu::count();
    assert!(
        (1..=super::MAX_CPUS).contains(&cpus),
        "unsupported CPU count {cpus}"
    );
    let begin = (&raw const ap_start) as usize;
    let size = (&raw const ap_end) as usize - begin;
    assert!(size <= PAGE);
    // SAFETY: the PVH map admits the reserved SIPI page. All PVH metadata
    // has been consumed, APs still sleep, no user code can run here.
    unsafe {
        core::ptr::copy_nonoverlapping(begin as *const u8, (OFFSET + 0x8000) as *mut u8, size)
    };
    #[cfg(feature = "bootstrap")]
    initialize_bootstrap_state(high_mmio.as_ref());
    // SAFETY: single owner after zeroing all linked kernel memory. The kernel stack,
    // code and UART remain reachable with the new root.
    let tables = unsafe { &mut *addr_of_mut!(TABLES) };
    unsafe {
        tables.activate(
            #[cfg(keruba_high_pci)]
            high_mmio.map(|range| range.start),
            #[cfg(keruba_runtime)]
            plan.archive.clone(),
        );
    }
    let tick = unsafe { cpu::init(0) };
    #[cfg(keruba_runtime)]
    // SAFETY: the final root maps the linked tables; before the service
    // starts, the BSP alone owns the complete admitted RAM inventory.
    let pages = unsafe { dynamic::initialize(tables, &uart, pvh_ram) }
        .unwrap_or_else(|| cpu::emergency(format_args!("Keruba boot refused RAM workspace\n")));
    let inputs = Inputs {
        #[cfg(keruba_fixed_server)]
        extra_shared: true,
        cmdline: plan.cmdline,
        cpus,
        audit: plan.audit,
        root: plan.root,
        #[cfg(not(keruba_runtime))]
        archive: plan.archive.start + OFFSET..plan.archive.end + OFFSET,
        #[cfg(keruba_runtime)]
        archive: boot_memory::ARCHIVE..boot_memory::ARCHIVE + plan.archive.len(),
        #[cfg(all(keruba_pvh_ram, not(keruba_runtime)))]
        pvh_ram,
        #[cfg(keruba_runtime)]
        pages,
    };
    // SAFETY: validated immutable inputs, distinct BSS arenas, one BSP.
    unsafe { start_personality(tables, uart, tick, inputs) }
}
