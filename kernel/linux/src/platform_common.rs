// Shared boot resources and leaf life cycle. Each platform supplies its
// own root switch, leaf encoding, withdrawal barrier and entry assembly.
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
use super::arm_bootstrap_leaf::{
    address as frame_address, decode as decode_leaf, encode as encode_leaf,
};
#[cfg(all(keruba_x86, keruba_shared))]
use super::banks::{address as frame_address, decode as decode_leaf, encode as encode_leaf};
#[cfg(all(not(keruba_x86), keruba_fixed_server, not(feature = "bootstrap")))]
use super::server_leaf::{address as frame_address, decode as decode_leaf, encode as encode_leaf};
#[cfg(keruba_runtime)]
use dynamic::{decode_leaf, encode_leaf, frame_address};
#[cfg(not(any(keruba_shared, keruba_runtime)))]
use user_leaf::{address as frame_address, decode as decode_leaf, encode as encode_leaf};
#[cfg(all(keruba_shared, not(keruba_x86), not(keruba_fixed_server)))]
use user_leaf::{
    profile_address as frame_address, profile_decode as decode_leaf, profile_encode as encode_leaf,
};

#[cfg_attr(feature = "bootstrap", unsafe(link_section = ".bss.keruba_bootstrap"))]
#[cfg(not(keruba_runtime))]
static mut LEDGER: Ledger = Ledger::EMPTY;
#[cfg_attr(feature = "bootstrap", unsafe(link_section = ".bss.keruba_bootstrap"))]
#[cfg(not(keruba_runtime))]
static mut SHARED_TABLES: super::shared::Tables = super::shared::Tables::EMPTY;
#[cfg(keruba_runtime)]
static mut SHARED_TABLES: core::mem::MaybeUninit<super::shared::Tables> =
    core::mem::MaybeUninit::uninit();
#[cfg_attr(feature = "bootstrap", unsafe(link_section = ".bss.keruba_bootstrap"))]
#[cfg(not(keruba_runtime))]
static mut RESERVATIONS: super::ReservationTable = [super::Reservations::EMPTY; SPACES];
// Fixed images include writeback staging in BSS. Runtime disks charge it
// to the physical page allocator once the boot map has been inventoried.
#[cfg(all(feature = "disk", not(any(feature = "bootstrap", keruba_runtime))))]
#[cfg_attr(keruba_fixed_server, unsafe(link_section = ".bss.keruba_staging"))]
static mut STAGING: [keruba_linux::ext4::Block; keruba_linux::vfs::disk::STAGE_BLOCKS] =
    [[0; keruba_linux::ext4::BLOCK_SIZE]; keruba_linux::vfs::disk::STAGE_BLOCKS];
#[cfg(keruba_separate_tables)]
#[cfg_attr(keruba_fixed_server, unsafe(link_section = ".bss.keruba_server"))]
static mut VFS_TABLES: keruba_linux::vfs::KernelTables = keruba_linux::vfs::KernelTables::EMPTY;
#[cfg(keruba_shared)]
static mut READ_CACHE: crate::disk::cache::Store = crate::disk::cache::empty();
#[cfg_attr(
    all(keruba_fixed_server, not(feature = "bootstrap")),
    unsafe(link_section = ".bss.keruba_server")
)]
#[cfg_attr(feature = "bootstrap", unsafe(link_section = ".bss.keruba_bootstrap"))]
#[cfg(not(keruba_runtime))]
static mut FILES: [u8; layout::FILE_ARENA] = [0; layout::FILE_ARENA];

// Local socket queues can occupy 1.5 MiB on Server. Keep their data off
// the guarded boot stack even when the optimizer inlines network setup.
#[cfg(keruba_network)]
static mut UNIX_BUFFERS: crate::unix::Buffers = [[0; crate::unix::BUFFER]; crate::unix::SOCKETS];

pub(super) struct Mmu {
    tables: &'static mut Tables,
    active: Option<usize>,
}

#[cfg(feature = "xavier-root")]
pub enum RootBlock {
    Virt(crate::virtio::Block),
    Physical(crate::xavier_root::Volume<ports::Ports>),
}

#[cfg(feature = "xavier-root")]
impl RootBlock {
    pub fn media(&mut self) -> &mut dyn crate::disk::Media {
        match self {
            Self::Virt(block) => block,
            Self::Physical(block) => block,
        }
    }
}

pub struct Boot {
    #[cfg(feature = "xavier-capture")]
    pub hdmi: Option<crate::video::Device>,
    #[cfg(feature = "xavier-storage")]
    pub realtime_offset: u64,
    #[cfg(keruba_xavier_raw)]
    pub storage: Option<ports::Ports>,
    pub cmdline: keruba_linux::vfs::info::CommandLine,
    pub cpus: usize,
    pub audit: bool,
    pub uart: Uart,
    pub tick: Tick,
    #[cfg(keruba_network)]
    pub devices: crate::net::Devices,
    #[cfg(keruba_network)]
    pub unix_buffers: &'static mut crate::unix::Buffers,
    #[cfg(feature = "disk")]
    pub disk_root: Option<bool>,
    #[cfg(all(feature = "disk", not(feature = "xavier-root")))]
    pub block: crate::virtio::Block,
    #[cfg(feature = "xavier-root")]
    pub block: RootBlock,
    #[cfg(feature = "disk")]
    pub staging: &'static mut [keruba_linux::ext4::Block],
    #[cfg(keruba_shared)]
    pub read_cache: &'static mut crate::disk::cache::Store,
    pub memory: Memory,
    pub archive: &'static [u8],
    #[cfg(keruba_separate_tables)]
    pub vfs_tables: &'static mut keruba_linux::vfs::KernelTables,
    #[cfg(not(keruba_runtime))]
    pub files: &'static mut [u8],
}

struct Inputs {
    #[cfg(feature = "xavier-storage")]
    clocks: keruba_linux::xavier::Clocks,
    #[cfg(feature = "xavier-ethernet")]
    rng1_available: bool,
    #[cfg(feature = "xavier-capture")]
    capture_available: bool,
    #[cfg(feature = "xavier-ethernet")]
    ethernet_mac: Option<[u8; 6]>,
    cmdline: keruba_linux::vfs::info::CommandLine,
    cpus: usize,
    audit: bool,
    root: Option<bool>,
    #[cfg(keruba_fixed_server)]
    extra_shared: bool,
    archive: core::ops::Range<usize>,
    #[cfg(all(keruba_pvh_ram, not(keruba_runtime)))]
    pvh_ram: keruba_linux::pvh::MemoryMap,
    #[cfg(keruba_runtime)]
    pages: dynamic::BootPages,
}

/// Called once after boot inputs and the final supervisor root are checked.
unsafe fn start_personality(
    tables: &'static mut Tables,
    uart: Uart,
    tick: Tick,
    inputs: Inputs,
) -> ! {
    let Inputs {
        #[cfg(feature = "xavier-storage")]
        clocks,
        #[cfg(feature = "xavier-ethernet")]
        rng1_available,
        #[cfg(feature = "xavier-capture")]
        capture_available,
        #[cfg(feature = "xavier-ethernet")]
        ethernet_mac,
        cmdline,
        cpus,
        audit,
        root,
        #[cfg(keruba_fixed_server)]
        extra_shared,
        archive,
        #[cfg(all(keruba_pvh_ram, not(keruba_runtime)))]
        pvh_ram,
        #[cfg(keruba_runtime)]
        pages,
    } = inputs;
    #[cfg(keruba_runtime)]
    let frames = pages.ledger.total();
    #[cfg(not(keruba_runtime))]
    let frames = FRAMES;
    #[cfg(all(keruba_pvh_ram, not(keruba_runtime)))]
    uart.write_args(format_args!("Keruba PVH RAM {pvh_ram}\n"));
    let archive = if let Some(ro) = root {
        uart.write_args(format_args!(
            "Keruba root /dev/vda ext4 read_only={ro}, {} frames\n",
            frames
        ));
        &[][..]
    } else {
        uart.write_args(format_args!(
            "Keruba initrd {:#x}..{:#x}, {} frames\n",
            archive.start, archive.end, frames
        ));
        // SAFETY: validated nonempty input inside the read-only reservation.
        unsafe { core::slice::from_raw_parts(archive.start as *const u8, archive.len()) }
    };
    // SAFETY: these zero-initialized objects are in a dedicated NOBITS
    // section outside the low Image on server builds. Boot admission has
    // excluded the loader inputs and verified the linker bounds. Only the
    // bootstrap CPU maps these pages, and no references exist yet.
    #[cfg(keruba_fixed_server)]
    unsafe {
        // The developer profile already cleared FILES with its other
        // bootstrap state before installing the final page tables.
        #[cfg(not(feature = "bootstrap"))]
        core::ptr::write_bytes(addr_of_mut!(FILES), 0, 1);
        #[cfg(not(feature = "bootstrap"))]
        core::ptr::write_bytes(addr_of_mut!(STAGING), 0, 1);
        core::ptr::write_bytes(addr_of_mut!(VFS_TABLES), 0, 1);
    }
    // SAFETY: the FS arena is separately linked in BSS and passed on once.
    #[cfg(not(keruba_runtime))]
    let files = unsafe { &mut *addr_of_mut!(FILES) };
    #[cfg(not(keruba_runtime))]
    let ledger = unsafe { &mut *addr_of_mut!(LEDGER) };
    #[cfg(keruba_runtime)]
    let ledger = pages.ledger;
    // SAFETY: this separate BSS array belongs to the one boot memory bank.
    #[cfg(not(keruba_runtime))]
    let reservations = unsafe { &mut *addr_of_mut!(RESERVATIONS) };
    #[cfg(keruba_runtime)]
    let reservations = pages.reservations;
    // SAFETY: one boot invocation and a disjoint initial alias table.
    #[cfg(not(keruba_runtime))]
    let shared = unsafe { &mut *addr_of_mut!(SHARED_TABLES) };
    #[cfg(keruba_runtime)]
    // SAFETY: the small handle lives in BSS. The boot arena transferred
    // ownership of its initialized, disjoint backing tables exactly once.
    let shared = unsafe {
        (&mut *addr_of_mut!(SHARED_TABLES)).write(super::shared::Tables::new(
            pages.shared_frames,
            pages.shared_directories,
        ))
    };
    let memory = Memory::new(
        Mmu {
            tables,
            active: None,
        },
        ledger,
        #[cfg(keruba_runtime)]
        pages.region_storage,
        reservations,
        shared,
    );
    #[cfg(keruba_fixed_server)]
    let mut memory = memory;
    #[cfg(keruba_fixed_server)]
    if extra_shared {
        memory.enable_extra_shared();
    }
    #[cfg(feature = "disk")]
    let claim_virt = || {
        // SAFETY: one bootstrap entry, transport pages mapped above. The
        // disk profile reserves a distinct queue and DMA storage for the disk.
        let block = match unsafe { crate::virtio::claim_block() } {
            Ok(block) => block,
            Err(e) => {
                uart.write_args(format_args!("Keruba boot refused VirtIO block errno {e}\n"));
                poweroff()
            }
        };
        uart.write_args(format_args!(
            "Keruba vda sectors={} read_only={}\n",
            block.sectors(),
            block.is_read_only()
        ));
        block
    };
    #[cfg(all(feature = "disk", not(feature = "xavier-root")))]
    let block = claim_virt();
    #[cfg(feature = "xavier-root")]
    let block = match runtime::board() {
        Board::Virt => RootBlock::Virt(claim_virt()),
        Board::Xavier => {
            let Some(readonly) = root else {
                uart.write_line("Keruba boot refused missing ext4 root");
                poweroff()
            };
            let Some(request) = crate::xavier_root::Request::parse(cmdline.line()) else {
                uart.write_line("Keruba boot refused missing or ambiguous root placement");
                poweroff()
            };
            let disk = request.disk;
            let label = disk.label();
            #[cfg(feature = "xavier-gpu")]
            {
                // SAFETY: Xavier preflight checked the physical FDT. No
                // disk, Ethernet or capture transaction is in progress.
                unsafe { gpu::probe(&uart, counter_hz()) }
            }
            // SAFETY: exclusive ownership of the checked storage mappings.
            // The filesystem keeps this handle through the final flush.
            let mut io = unsafe { ports::Ports::claim() };
            io.open(&uart, Some(disk));
            match crate::xavier_root::Volume::open(io, request, readonly) {
                Ok(volume) => {
                    use keruba_linux::ext4::Device;
                    uart.write_args(format_args!(
                        "Keruba vda {label} guarded blocks={} read_only={readonly}\n",
                        volume.blocks()
                    ));
                    RootBlock::Physical(volume)
                }
                Err(e) => {
                    uart.write_args(format_args!("Keruba boot refused {label} root errno {e}\n"));
                    poweroff()
                }
            }
        }
    };
    #[cfg(feature = "xavier-capture")]
    let hdmi = if runtime::board() == Board::Xavier {
        if capture_available {
            // SAFETY: the physical FDT admitted the slot, clocks, lanes and
            // aliases. Other boot-time BPMP transactions are complete.
            unsafe { capture::inspect(&uart, counter_hz()) }
        } else {
            uart.write_line("Keruba HDMI skipped unexpected C5 device tree");
            None
        }
    } else {
        None
    };
    #[cfg(feature = "xavier-ethernet")]
    let devices = match runtime::board() {
        Board::Xavier => {
            // SAFETY: the physical handoff is confirmed and CPU 0 alone owns
            // the controller and the corresponding EL1 device mappings.
            let devices = match unsafe { ethernet::claim(counter_hz(), ethernet_mac, &uart) } {
                Ok(nic) => crate::net::Devices::xavier(nic),
                Err(error) => {
                    uart.write_args(format_args!("Keruba EQOS unavailable errno {error}\n"));
                    crate::net::Devices::offline()
                }
            };
            // SAFETY: verified physical board. All prior BPMP requests
            // were synchronous. RNG1 is independent of link status.
            unsafe { entropy::attach(devices, counter_hz(), rng1_available, &uart) }
        }
        // SAFETY: the rehearsal is the VirtIO-backed QEMU virt board.
        Board::Virt => unsafe { crate::virtio::claim() }.into(),
    };
    // SAFETY: distinct bootstrap claims for the NIC and entropy device.
    #[cfg(all(keruba_network, not(feature = "xavier-ethernet")))]
    let devices = unsafe { crate::virtio::claim() }.into();
    #[cfg(all(feature = "disk", not(any(feature = "bootstrap", keruba_runtime))))]
    // SAFETY: the unique mutable borrow lasts for this boot.
    let staging = unsafe { &mut *addr_of_mut!(STAGING) };
    #[cfg(all(feature = "disk", keruba_runtime))]
    let staging = {
        extern crate alloc;
        use alloc::vec::Vec;
        use keruba_linux::{ext4::BLOCK_SIZE, vfs::disk::STAGE_BLOCKS};

        let mut staging = Vec::new();
        if staging.try_reserve_exact(STAGE_BLOCKS).is_err() {
            uart.write_args(format_args!(
                "Keruba boot refused disk staging allocation\n"
            ));
            poweroff()
        }
        staging.resize(STAGE_BLOCKS, [0u8; BLOCK_SIZE]);
        // The block driver owns the buffer for the lifetime of this boot.
        staging.leak()
    };
    #[cfg(feature = "bootstrap")]
    let staging = {
        let area = layout::REMAP_SCRATCH;
        let base = area.start as *mut keruba_linux::ext4::Block;
        let blocks = area.len() / keruba_linux::ext4::BLOCK_SIZE;
        // SAFETY: boot admission checked these pages and the CPU 0 root maps
        // them supervisor RW/NX. Only CPU 0 borrows this disjoint arena.
        unsafe {
            core::ptr::write_bytes(base, 0, blocks);
            core::slice::from_raw_parts_mut(base, blocks)
        }
    };
    #[cfg(keruba_xavier_raw)]
    // SAFETY: only the boot CPU comes here. Its EL1 root includes the
    // checked storage pages only for the physical Xavier handoff.
    let storage = (runtime::board() == Board::Xavier).then(|| unsafe { ports::Ports::claim() });
    crate::start(Boot {
        #[cfg(feature = "xavier-capture")]
        hdmi,
        #[cfg(feature = "xavier-storage")]
        realtime_offset: rtc_offset(clocks, &uart),
        #[cfg(keruba_xavier_raw)]
        storage,
        cmdline,
        cpus,
        uart,
        tick,
        memory,
        archive,
        #[cfg(not(keruba_runtime))]
        files,
        // SAFETY: the boot owner lends these distinct BSS arrays once to the VFS.
        #[cfg(keruba_separate_tables)]
        vfs_tables: unsafe { &mut *addr_of_mut!(VFS_TABLES) },
        #[cfg(feature = "disk")]
        disk_root: root,
        #[cfg(feature = "disk")]
        block,
        #[cfg(feature = "disk")]
        staging,
        // SAFETY: exclusive boot borrow of disjoint, CPU-only kernel BSS.
        #[cfg(keruba_shared)]
        read_cache: unsafe { &mut *addr_of_mut!(READ_CACHE) },
        audit,
        #[cfg(keruba_network)]
        devices,
        // SAFETY: only the boot CPU hands this disjoint BSS allocation
        // to the one network provider, once, before entering the scheduler.
        #[cfg(keruba_network)]
        unix_buffers: unsafe { &mut *addr_of_mut!(UNIX_BUFFERS) },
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

fn descriptor(e: Effect) -> u64 {
    encode_leaf(e.frame, e.perm).expect("managed frame")
}

#[cfg(any(feature = "bootstrap", keruba_runtime))]
const USER_DIRECTORY_BYTES: usize = 512 * BLOCK;
#[cfg(any(feature = "bootstrap", keruba_runtime))]
const HIGH_USER_DIRECTORIES: core::ops::Range<usize> =
    (super::HIGH_USER_START / USER_DIRECTORY_BYTES)..(super::USER_LIMIT / USER_DIRECTORY_BYTES);

#[cfg(not(keruba_runtime))]
fn clear_leaf(table: &mut Table, va: usize) {
    clear(table, va / PAGE % 512);
}

impl UserTables {
    #[cfg(any(feature = "bootstrap", keruba_runtime))]
    fn high_directory(va: usize) -> Option<usize> {
        let directory = va / USER_DIRECTORY_BYTES;
        if directory == 0 {
            return None;
        }
        assert!(HIGH_USER_DIRECTORIES.contains(&directory));
        Some(directory - HIGH_USER_DIRECTORIES.start)
    }

    fn user_directory(&self, va: usize) -> (&Table, usize) {
        #[cfg(any(feature = "bootstrap", keruba_runtime))]
        if let Some(directory) = Self::high_directory(va) {
            return (&self.high_l2[directory], va % USER_DIRECTORY_BYTES / BLOCK);
        }
        (&self.l2, va / BLOCK)
    }

    fn user_directory_mut(&mut self, va: usize) -> (&mut Table, usize) {
        #[cfg(any(feature = "bootstrap", keruba_runtime))]
        if let Some(directory) = Self::high_directory(va) {
            return (
                &mut self.high_l2[directory],
                va % USER_DIRECTORY_BYTES / BLOCK,
            );
        }
        (&mut self.l2, va / BLOCK)
    }
}

impl Mmu {
    pub(super) fn attach(&mut self, slot: usize, region: usize, va: usize) {
        let u = &mut self.tables.users[slot];
        #[cfg(keruba_runtime)]
        u.leaves.claim(region, ZERO);
        assert!(u.leaves[region].0.iter().all(|p| *p == 0));
        let descriptor = u.leaves[region].descriptor();
        let (directory, index) = u.user_directory_mut(va);
        assert_eq!(directory.get(index), 0);
        directory.set(index, descriptor);
        publish();
    }
    pub(super) fn detach(&mut self, slot: usize, region: usize, va: usize) {
        let u = &mut self.tables.users[slot];
        assert!(u.leaves[region].0.iter().all(|p| *p == 0));
        let descriptor = u.leaves[region].descriptor();
        let (directory, index) = u.user_directory_mut(va);
        assert_eq!(directory.get(index), descriptor);
        clear(directory, index);
        #[cfg(keruba_runtime)]
        u.leaves.release(region);
    }
    pub(super) fn frame(&self, slot: usize, region: usize, va: usize) -> Option<usize> {
        let u = &self.tables.users[slot];
        let (directory, index) = u.user_directory(va);
        assert_eq!(directory.get(index), u.leaves[region].descriptor());
        let word = u.leaves[region].get(va / PAGE % 512);
        decode_leaf(word)
            .expect("unexpected user leaf")
            .map(|(frame, _)| frame)
    }
    pub(super) fn verify(&self, e: Effect, region: usize) {
        let u = &self.tables.users[e.space.slot];
        let (directory, index) = u.user_directory(e.va);
        assert_eq!(directory.get(index), u.leaves[region].descriptor());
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
        clear_leaf(&mut self.tables.users[e.space.slot].leaves[r], e.va);
        Withdrawal(e)
    }
    fn scratch(&mut self, e: Effect, op: impl FnOnce(&mut [u8; PAGE])) {
        self.scratch_frame(frame_address(e.frame).expect("managed frame"), op);
    }
    fn scratch_frame(&mut self, address: u64, op: impl FnOnce(&mut [u8; PAGE])) {
        assert_eq!(self.tables.scratch.get(0), 0);
        let word = address | KERNEL | 3;
        self.tables.scratch.set(0, word);
        publish();
        assert_eq!(self.tables.scratch.get(0), word);
        // SAFETY: only a newly reserved, fully withdrawn, or PROT_NONE
        // page or a file cache page with all alias users stopped may reach
        // this method. The bounded reference cannot escape the callback.
        op(unsafe { &mut *(SCRATCH as *mut [u8; PAGE]) });
        const _: () = assert!(SCRATCH.is_multiple_of(BLOCK));
        clear_leaf(&mut self.tables.scratch, SCRATCH);
    }
    #[cfg(all(keruba_runtime, feature = "server-root"))]
    fn read_scratch_frame(&mut self, address: u64, read: impl FnOnce(&[u8; PAGE]) -> bool) -> bool {
        assert_eq!(self.tables.scratch.get(0), 0);
        #[cfg(keruba_x86)]
        let word = address | (KERNEL & !RW);
        #[cfg(not(keruba_x86))]
        let word = address | KERNEL | RO | 3;
        self.tables.scratch.set(0, word);
        publish();
        assert_eq!(self.tables.scratch.get(0), word);
        // SAFETY: the runtime text index retains the frame for this
        // comparison. Executable aliases and this scratch mapping are
        // read-only and the borrowed page cannot escape the callback.
        let matches = read(unsafe { &*(SCRATCH as *const [u8; PAGE]) });
        clear_leaf(&mut self.tables.scratch, SCRATCH);
        matches
    }
    pub(super) fn initialize(&mut self, e: Effect, bytes: &[u8], clean: bool) {
        if !clean || !bytes.is_empty() {
            self.scratch(e, |p| {
                p[..bytes.len()].copy_from_slice(bytes);
                if !clean {
                    p[bytes.len()..].fill(0)
                }
                #[cfg(keruba_xavier)]
                if e.text {
                    runtime::clean_code(p);
                }
            });
        }
    }
    // Each private code page is clean to PoU before we withdraw its
    // scratch alias. One instruction-side sync covers all pages prepared
    // while the destination address space remains stopped.
    pub(super) fn sync_code(&mut self) {
        sync_code();
    }
    pub(super) fn scrub(&mut self, withdrawn: Withdrawal) {
        self.scratch(withdrawn.0, |p| {
            p.fill(0);
            // SAFETY: Only the private scratch alias exists. Each access is
            // within a single naturally aligned frame while the user context is stopped.
            let words = p.as_ptr().cast::<u64>();
            sync_zero();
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
        // SAFETY: CPU 0 holds this context and has activated its bound
        // root. Any other user of that root has distinct registers.
        unsafe { run_user(regs) }
    }
}
