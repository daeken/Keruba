//! CPU boundary for q35. Every space has a private user interval below
//! 1 GiB and common supervisor mappings. No direct map of user RAM.
#![allow(unsafe_code)]
use super::{Effect, Ledger, Memory, Perm, Registers, user_leaf};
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
#[cfg(feature = "server-root")]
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
pub const REGIONS: usize = 32;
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
    assert!(FRAMES == user_leaf::FRAME_COUNT * banks);
    #[cfg(feature = "server-root")]
    assert!(text_leaf::FRAMES * PAGE == layout::TEXT.end - layout::TEXT.start);
    assert!(layout::INPUTS.start == POOL.end);
    assert!(layout::INPUTS.end == OFFSET + pvh::RAM_END);
};

#[derive(Clone, Copy)]
#[repr(C, align(4096))]
struct Table([u64; 512]);
const ZERO: Table = Table([0; 512]);
impl Table {
    fn physical(&self) -> u64 {
        let p = self as *const Self as usize;
        assert!((OFFSET..POOL.start).contains(&p));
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
#[derive(Clone, Copy)]
struct UserTables {
    root: Root,
    l2: Table,
    leaves: [Table; REGIONS],
}
struct Tables {
    idle: Root,
    ram: Table,
    pci: Table,
    image: [Table; 32],
    scratch: Table,
    users: [UserTables; SPACES],
}
const EMPTY_ROOT: Root = Root {
    pml4: ZERO,
    pdp: ZERO,
};
static mut TABLES: Tables = Tables {
    idle: EMPTY_ROOT,
    ram: ZERO,
    pci: ZERO,
    image: [ZERO; 32],
    scratch: ZERO,
    users: [UserTables {
        root: EMPTY_ROOT,
        l2: ZERO,
        leaves: [ZERO; REGIONS],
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
}

impl Root {
    fn build(&mut self, ram: &Table, pci: &Table) {
        self.pdp.set(1, ram.supervisor());
        self.pdp.set(3, pci.supervisor());
        self.pml4.set(0, self.pdp.descriptor());
    }
}
impl Tables {
    unsafe fn activate(&mut self) {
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
        #[cfg(not(keruba_shared))]
        {
            // The final image table is empty. Replace its pointer with
            // the privileged, non-executable anonymous frame window.
            assert!(end <= layout::SHARED.start);
            let pa = layout::SHARED.start - OFFSET;
            self.ram.set(pa / BLOCK, pa as u64 | KERNEL | HUGE);
        }
        // Keep private frames unmapped in the supervisor window. PVH
        // admits archives only above the last reserved bank.
        #[cfg(not(feature = "server-root"))]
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
        #[cfg(feature = "server-root")]
        for va in layout::TEXT.step_by(BLOCK) {
            let index = (va - layout::TEXT.start) / PAGE;
            let pa = text_leaf::encode(index, Perm::None).expect("snapshot mapping");
            assert!(pa.is_multiple_of(BLOCK as u64));
            self.ram
                .set((va - OFFSET) / BLOCK, pa | PRESENT | NX | HUGE);
        }
        self.ram
            .set((SCRATCH - OFFSET) / BLOCK, self.scratch.supervisor());
        // q35, 512 MiB. The 32-bit PCI window also covers the xAPIC.
        // PAT index 3 (PCD and PWT) selects uncached device access.
        for i in 0..512 {
            self.pci
                .set(i, (0xc000_0000 + i * BLOCK) as u64 | KERNEL | HUGE | 0x18);
        }
        self.idle.build(&self.ram, &self.pci);
        for u in &mut self.users {
            u.root.build(&self.ram, &self.pci);
            u.root.pdp.set(0, u.l2.descriptor());
        }
        switch_root(self.idle.pml4.physical());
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
fn sync_zero() {
    publish()
}
fn sync_code() {
    publish()
}

impl Mmu {
    pub(super) fn start_workers(&self, count: usize) {
        workers::start(count, self.tables.idle.pml4.physical());
    }
    #[cfg(feature = "paired")]
    pub(super) fn idle_table(&self) -> u64 {
        self.tables.idle.pml4.physical()
    }
    #[cfg(feature = "paired")]
    pub(super) fn observed_root(&self) -> (Option<usize>, u64) {
        (self.active, current_root())
    }
    pub(super) fn user_table(&self, slot: usize) -> u64 {
        assert!(!self.active(slot));
        self.tables.users[slot].root.pml4.physical()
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
    let plan = match pvh::admit(info, |pa| {
        // SAFETY: admit limits each byte to the temporary 512 MiB map.
        unsafe { read_volatile((pa + OFFSET) as *const u8) }
    }) {
        Ok(plan) => plan,
        Err(e) => cpu::emergency(format_args!("Keruba boot refused {e}\n")),
    };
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
    // SAFETY: single owner after assembly zeroed BSS. The kernel stack,
    // code and UART remain reachable with the new root.
    let tables = unsafe { &mut *addr_of_mut!(TABLES) };
    unsafe { tables.activate() };
    let tick = unsafe { cpu::init(0) };
    let inputs = Inputs {
        #[cfg(feature = "server-root")]
        extra_shared: true,
        cmdline: plan.cmdline,
        cpus,
        audit: plan.audit,
        root: plan.root,
        archive: plan.archive.start + OFFSET..plan.archive.end + OFFSET,
    };
    // SAFETY: validated immutable inputs, distinct BSS arenas, one BSP.
    unsafe { start_personality(tables, uart, tick, inputs) }
}
