//! Trusted CPU boundary. All hardware table writes and user-pointer
//! dereferences stay here. The Linux personality only receives checked copies.
#![allow(unsafe_code)]
use super::{Effect, Ledger, Memory, Perm, Registers, user_leaf};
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
    static __stack_bottom: u8;
    static __secondary_stacks: u8;
    static __emergency_stacks: u8;
    fn enter_user(regs: &mut Registers) -> u64;
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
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
pub const SPACES: usize = 24;
pub const REGIONS: usize = 32;
pub const FRAMES: usize = (POOL.end - POOL.start) / PAGE;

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
static mut LEDGER: Ledger = Ledger::EMPTY;
// The linker includes the entire writeback arena in the kernel-only BSS.
#[cfg(feature = "disk")]
static mut STAGING: [keruba_linux::ext4::Block; keruba_linux::vfs::disk::STAGE_BLOCKS] =
    [[0; keruba_linux::ext4::BLOCK_SIZE]; keruba_linux::vfs::disk::STAGE_BLOCKS];
#[cfg(feature = "disk")]
static mut DISK_TABLES: keruba_linux::vfs::DiskTables = keruba_linux::vfs::DiskTables::EMPTY;
static mut FILES: [u8; layout::MAX_ARCHIVE] = [0; layout::MAX_ARCHIVE];

fn publish() {
    // SAFETY: complete the owner's descriptor stores before possible use.
    unsafe { asm!("dsb ishst", "isb", options(nostack)) }
}
fn invalidate() {
    // SAFETY: this CPU owns the root. Any previous CPU has already
    // invalidated its local translations before returning the context.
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
        for pa in (INPUTS.start..INPUTS.end).step_by(BLOCK) {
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
pub(super) struct Mmu {
    tables: &'static mut Tables,
    active: Option<usize>,
}

pub struct Boot {
    pub cpus: usize,
    pub audit: bool,
    pub uart: Uart,
    pub tick: Tick,
    #[cfg(keruba_network)]
    pub devices: (crate::virtio::Nic, crate::virtio::Rng),
    #[cfg(feature = "disk")]
    pub disk_root: Option<bool>,
    #[cfg(feature = "disk")]
    pub block: crate::virtio::Block,
    #[cfg(feature = "disk")]
    pub staging: &'static mut [keruba_linux::ext4::Block],
    pub memory: Memory,
    pub archive: &'static [u8],
    #[cfg(feature = "disk")]
    pub disk_tables: &'static mut keruba_linux::vfs::DiskTables,
    pub files: &'static mut [u8],
}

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
        Ok((plan, audit, cpus, root))
    })();
    let (plan, audit, cpus, root) = match result {
        Ok(value) => value,
        Err(msg) => {
            uart.write_args(format_args!("Keruba boot refused {msg}\n"));
            poweroff()
        }
    };
    let archive = if let Some(ro) = root {
        uart.write_args(format_args!(
            "Keruba root /dev/vda ext4 read_only={ro}, {} frames\n",
            FRAMES
        ));
        &[][..]
    } else {
        uart.write_args(format_args!(
            "Keruba initrd {:#x}..{:#x}, {} frames\n",
            plan.archive.start, plan.archive.end, FRAMES
        ));
        // SAFETY: validated nonempty input inside the read-only reservation.
        unsafe { core::slice::from_raw_parts(plan.archive.start as *const u8, plan.archive.len()) }
    };
    // SAFETY: the FS arena is separately linked in BSS and passed on once.
    let files = unsafe { &mut *addr_of_mut!(FILES) };
    let ledger = unsafe { &mut *addr_of_mut!(LEDGER) };
    let memory = Memory::new(
        Mmu {
            tables,
            active: None,
        },
        ledger,
    );
    // SAFETY: one bootstrap entry, transport pages mapped above. The
    // disk profile reserves a distinct queue and DMA storage for the disk.
    #[cfg(feature = "disk")]
    let block = match unsafe { crate::virtio::claim_block() } {
        Ok(block) => block,
        Err(e) => {
            uart.write_args(format_args!("Keruba boot refused VirtIO block errno {e}\n"));
            poweroff()
        }
    };
    #[cfg(feature = "disk")]
    uart.write_args(format_args!(
        "Keruba vda sectors={} read_only={}\n",
        block.sectors(),
        block.is_read_only()
    ));
    // SAFETY: distinct bootstrap claims for the NIC and entropy device.
    #[cfg(keruba_network)]
    let devices = unsafe { crate::virtio::claim() };
    crate::start(Boot {
        cpus,
        uart,
        tick,
        memory,
        archive,
        files,
        // SAFETY: the boot owner lends these distinct BSS arrays once to the VFS.
        #[cfg(feature = "disk")]
        disk_tables: unsafe { &mut *addr_of_mut!(DISK_TABLES) },
        #[cfg(feature = "disk")]
        disk_root: root,
        #[cfg(feature = "disk")]
        block,
        // SAFETY: the unique mutable borrow lasts for this boot.
        #[cfg(feature = "disk")]
        staging: unsafe { &mut *addr_of_mut!(STAGING) },
        audit,
        #[cfg(keruba_network)]
        devices,
    })
}

/// Issued only after the exact leaf was cleared, prior accesses completed
/// and the local invalidate returned. This type is deliberately not Copy.
pub(super) struct Withdrawal(Effect);
impl Withdrawal {
    pub(super) fn effect(&self) -> Effect {
        self.0
    }
}

// The checked leaf format is tied to this profile, including the high
// address bits above the frame index.
const _: () = {
    assert!(POOL.start as u64 == user_leaf::BASE);
    assert!(PAGE as u64 == user_leaf::PAGE_BYTES);
    assert!(FRAMES == user_leaf::FRAME_COUNT);
    assert!(POOL.end == POOL.start + FRAMES * PAGE);
};

fn descriptor(e: Effect) -> u64 {
    user_leaf::encode(e.frame, e.perm).expect("managed frame")
}
fn clear(table: &mut Table, i: usize) {
    // SAFETY: mask held and no outstanding user continuation can run.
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
    pub(super) fn attach(&mut self, slot: usize, region: usize, va: usize) {
        let u = &mut self.tables.users[slot];
        assert_eq!(u.l2.get(va / BLOCK), 0);
        assert!(u.leaves[region].0.iter().all(|p| *p == 0));
        u.l2.set(va / BLOCK, u.leaves[region].descriptor());
        publish();
    }
    pub(super) fn detach(&mut self, slot: usize, region: usize, va: usize) {
        let u = &mut self.tables.users[slot];
        assert_eq!(u.l2.get(va / BLOCK), u.leaves[region].descriptor());
        assert!(u.leaves[region].0.iter().all(|p| *p == 0));
        clear(&mut u.l2, va / BLOCK);
    }
    pub(super) fn frame(&self, slot: usize, region: usize, va: usize) -> Option<usize> {
        let u = &self.tables.users[slot];
        assert_eq!(u.l2.get(va / BLOCK), u.leaves[region].descriptor());
        let word = u.leaves[region].get(va / PAGE % 512);
        user_leaf::decode(word)
            .expect("unexpected user leaf")
            .map(|(frame, _)| frame)
    }
    pub(super) fn verify(&self, e: Effect, region: usize) {
        let u = &self.tables.users[e.space.slot];
        assert_eq!(u.l2.get(e.va / BLOCK), u.leaves[region].descriptor());
        assert_eq!(u.leaves[region].get(e.va / PAGE % 512), descriptor(e));
    }
    pub(super) fn install(&mut self, e: Effect, r: usize) {
        let leaf = &mut self.tables.users[e.space.slot].leaves[r];
        let i = e.va / PAGE % 512;
        assert_eq!(leaf.get(i), 0);
        leaf.set(i, descriptor(e));
        publish();
        self.verify(e, r);
    }
    pub(super) fn withdraw(&mut self, e: Effect, r: usize) -> Withdrawal {
        self.verify(e, r);
        clear(
            &mut self.tables.users[e.space.slot].leaves[r],
            e.va / PAGE % 512,
        );
        Withdrawal(e)
    }
    fn scratch(&mut self, e: Effect, op: impl FnOnce(&mut [u8; PAGE])) {
        assert_eq!(self.tables.scratch.get(0), 0);
        let word = user_leaf::address(e.frame).expect("managed frame") | KERNEL | 3;
        self.tables.scratch.set(0, word);
        publish();
        assert_eq!(self.tables.scratch.get(0), word);
        // SAFETY: only a newly reserved, fully withdrawn, or PROT_NONE
        // page may reach this private method. The bounded reference is
        // exclusive for this call and cannot be returned to a client.
        op(unsafe { &mut *(SCRATCH as *mut [u8; PAGE]) });
        clear(&mut self.tables.scratch, 0);
    }
    pub(super) fn initialize(&mut self, e: Effect, bytes: &[u8], clean: bool) {
        if !clean || !bytes.is_empty() {
            self.scratch(e, |p| {
                p[..bytes.len()].copy_from_slice(bytes);
                if !clean {
                    p[bytes.len()..].fill(0)
                }
            });
        }
        if e.perm == Perm::Execute {
            // QEMU TCG has coherent RAM and no modeled dirty D-cache.
            unsafe { asm!("dsb sy", "ic ialluis", "dsb sy", "isb", options(nostack)) };
        }
    }
    pub(super) fn scrub(&mut self, withdrawn: Withdrawal) {
        self.scratch(withdrawn.0, |p| {
            p.fill(0);
            // SAFETY: Only the private scratch alias exists. Each access is
            // within a single naturally aligned frame while EL0 is stopped.
            let words = p.as_ptr().cast::<u64>();
            unsafe { asm!("dsb ish", options(nostack)) };
            for i in 0..PAGE / 8 {
                assert_eq!(unsafe { read_volatile(words.add(i)) }, 0, "scrub readback");
            }
        });
    }
    pub(super) fn read_hidden(&mut self, e: Effect, out: &mut [u8; PAGE]) {
        assert_eq!(e.perm, Perm::None);
        self.scratch(e, |p| out.copy_from_slice(p));
    }
    pub(super) fn read(&self, addr: usize, out: &mut [u8]) {
        if !out.is_empty() {
            // SAFETY: caller validated every page of the bound current
            // user mapping, or the exact readable page being forked.
            unsafe {
                core::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len())
            }
        }
    }
    pub(super) fn write(&mut self, addr: usize, bytes: &[u8]) {
        if !bytes.is_empty() {
            // SAFETY: as above with write access, no overlapping source.
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, bytes.len()) }
        }
    }
    pub(super) fn enter(&mut self, regs: &mut Registers) -> bool {
        assert!(self.active.is_some());
        // SAFETY: CPU 0 holds the context and has activated its private root.
        unsafe { run_user(regs) }
    }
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
