// Shared boot resources and leaf life cycle. Each platform supplies its
// own root switch, leaf encoding, withdrawal barrier and entry assembly.
#[cfg(all(keruba_x86, feature = "large-root"))]
use super::banks::{address as frame_address, decode as decode_leaf, encode as encode_leaf};
#[cfg(all(not(keruba_x86), feature = "server-root"))]
use super::server_leaf::{address as frame_address, decode as decode_leaf, encode as encode_leaf};
#[cfg(not(feature = "large-root"))]
use user_leaf::{address as frame_address, decode as decode_leaf, encode as encode_leaf};
#[cfg(all(feature = "large-root", not(keruba_x86), not(feature = "server-root")))]
use user_leaf::{
    profile_address as frame_address, profile_decode as decode_leaf, profile_encode as encode_leaf,
};

static mut LEDGER: Ledger = Ledger::EMPTY;
#[cfg(keruba_shared)]
static mut SHARED_TABLES: super::shared::Tables = super::shared::Tables::EMPTY;
static mut RESERVATIONS: super::ReservationTable = [[super::ReservedPages::EMPTY; REGIONS]; SPACES];
// The linker includes the entire writeback arena in the kernel-only BSS.
#[cfg(feature = "disk")]
#[cfg_attr(feature = "server-root", unsafe(link_section = ".bss.keruba_staging"))]
static mut STAGING: [keruba_linux::ext4::Block; keruba_linux::vfs::disk::STAGE_BLOCKS] =
    [[0; keruba_linux::ext4::BLOCK_SIZE]; keruba_linux::vfs::disk::STAGE_BLOCKS];
#[cfg(feature = "disk")]
#[cfg_attr(feature = "server-root", unsafe(link_section = ".bss.keruba_server"))]
static mut DISK_TABLES: keruba_linux::vfs::DiskTables = keruba_linux::vfs::DiskTables::EMPTY;
#[cfg(keruba_shared)]
static mut READ_CACHE: crate::disk::cache::Store = crate::disk::cache::empty();
#[cfg_attr(feature = "server-root", unsafe(link_section = ".bss.keruba_server"))]
static mut FILES: [u8; layout::FILE_ARENA] = [0; layout::FILE_ARENA];

pub(super) struct Mmu {
    tables: &'static mut Tables,
    active: Option<usize>,
}

pub struct Boot {
    pub cmdline: keruba_linux::vfs::info::CommandLine,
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
    #[cfg(keruba_shared)]
    pub read_cache: &'static mut crate::disk::cache::Store,
    pub memory: Memory,
    pub archive: &'static [u8],
    #[cfg(feature = "disk")]
    pub disk_tables: &'static mut keruba_linux::vfs::DiskTables,
    pub files: &'static mut [u8],
}

struct Inputs {
    cmdline: keruba_linux::vfs::info::CommandLine,
    cpus: usize,
    audit: bool,
    root: Option<bool>,
    #[cfg(feature = "server-root")]
    extra_shared: bool,
    archive: core::ops::Range<usize>,
}

/// Called once after boot inputs and the final supervisor root are checked.
unsafe fn start_personality(
    tables: &'static mut Tables,
    uart: Uart,
    tick: Tick,
    inputs: Inputs,
) -> ! {
    let Inputs {
        cmdline,
        cpus,
        audit,
        root,
        #[cfg(feature = "server-root")]
        extra_shared,
        archive,
    } = inputs;
    let archive = if let Some(ro) = root {
        uart.write_args(format_args!(
            "Keruba root /dev/vda ext4 read_only={ro}, {} frames\n",
            FRAMES
        ));
        &[][..]
    } else {
        uart.write_args(format_args!(
            "Keruba initrd {:#x}..{:#x}, {} frames\n",
            archive.start, archive.end, FRAMES
        ));
        // SAFETY: validated nonempty input inside the read-only reservation.
        unsafe { core::slice::from_raw_parts(archive.start as *const u8, archive.len()) }
    };
    // SAFETY: these zero-initialized objects are in a dedicated NOBITS
    // section outside the low Image on server builds. Boot admission has
    // excluded the loader inputs and verified the linker bounds. Only the
    // bootstrap CPU maps these pages, and no references exist yet.
    #[cfg(feature = "server-root")]
    unsafe {
        core::ptr::write_bytes(addr_of_mut!(FILES), 0, 1);
        core::ptr::write_bytes(addr_of_mut!(STAGING), 0, 1);
        core::ptr::write_bytes(addr_of_mut!(DISK_TABLES), 0, 1);
    }
    // SAFETY: the FS arena is separately linked in BSS and passed on once.
    let files = unsafe { &mut *addr_of_mut!(FILES) };
    let ledger = unsafe { &mut *addr_of_mut!(LEDGER) };
    // SAFETY: this separate BSS array belongs to the one boot memory bank.
    let reservations = unsafe { &mut *addr_of_mut!(RESERVATIONS) };
    let memory = Memory::new(
        Mmu {
            tables,
            active: None,
        },
        ledger,
        reservations,
        // SAFETY: one boot invocation, disjoint zero-initialized table.
        #[cfg(keruba_shared)]
        unsafe {
            &mut *addr_of_mut!(SHARED_TABLES)
        },
    );
    #[cfg(feature = "server-root")]
    let mut memory = memory;
    #[cfg(feature = "server-root")]
    if extra_shared {
        memory.enable_extra_shared();
    }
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
        cmdline,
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
        // SAFETY: exclusive boot borrow of disjoint, CPU-only kernel BSS.
        #[cfg(keruba_shared)]
        read_cache: unsafe { &mut *addr_of_mut!(READ_CACHE) },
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

fn descriptor(e: Effect) -> u64 {
    encode_leaf(e.frame, e.perm).expect("managed frame")
}

impl Mmu {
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
        decode_leaf(word)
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
        self.scratch_frame(frame_address(e.frame).expect("managed frame"), op);
    }
    fn scratch_frame(&mut self, address: u64, op: impl FnOnce(&mut [u8; PAGE])) {
        assert_eq!(self.tables.scratch.get(0), 0);
        let word = address | KERNEL | 3;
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
        // A fork can copy temporarily hidden text. It may be executed later.
        if e.text {
            sync_code();
        }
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
        // SAFETY: CPU 0 holds the context and has activated its private root.
        unsafe { run_user(regs) }
    }
}
