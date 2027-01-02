//! Single-owner, non-reentrant frame and translation service. No Linux objects
//! or raw pointers here. A Space is a linear edit entitlement issued only by
//! this boot's bank. Its private dependencies are checked on every translation.
//! Each user continuation requires its own bound registers. Retirement runs with
//! the affected space stopped and interrupts masked. Hardware failures are
//! terminal. An assigned space returns only through a matched completion.

#[path = "access.rs"]
mod access;
#[path = "authority.rs"]
mod authority;
#[path = "file_tail.rs"]
mod file_tail;
#[cfg_attr(keruba_runtime, allow(dead_code))]
#[path = "frame_ids.rs"]
mod frame_ids;
#[cfg(keruba_gv11b_gr)]
#[path = "runtime_gpu_pages.rs"]
mod gpu_pages;
#[cfg(any(test, keruba_runtime))]
#[path = "runtime_frames.rs"]
mod runtime_frames;
#[cfg(test)]
use runtime_frames::tests::with_test_pool as with_pool;
#[cfg(any(all(test, keruba_xavier), keruba_runtime))]
#[path = "xavier/pool_leaf.rs"]
mod pool_leaf;
#[cfg(any(test, keruba_runtime))]
#[path = "runtime_plan.rs"]
mod runtime_plan;
#[cfg(any(test, keruba_runtime))]
#[path = "slabs.rs"]
mod slabs;
#[cfg(any(test, keruba_runtime))]
#[path = "virtual_buddy.rs"]
mod virtual_buddy;
#[cfg(any(test, feature = "paired"))]
#[macro_use]
#[path = "local_cycle.rs"]
mod local_cycle;
#[cfg(any(test, feature = "paired"))]
#[macro_use]
#[path = "pair_bridge.rs"]
mod pair_bridge;
#[path = "handoff.rs"]
mod handoff;
#[cfg(any(test, feature = "paired"))]
#[path = "paired.rs"]
mod paired;
#[cfg(any(test, feature = "paired"))]
pub(crate) use paired::Pair;
#[macro_use]
#[path = "worker_cycle.rs"]
mod worker_cycle;
#[cfg(all(not(test), not(keruba_x86)))]
#[path = "platform.rs"]
mod platform;
#[cfg(all(not(test), keruba_x86))]
#[path = "x86/platform.rs"]
mod platform;
#[cfg(test)]
#[path = "test_platform.rs"]
mod platform;
#[cfg(any(keruba_file_alias, all(test, keruba_dynamic_disk)))]
#[cfg(any(keruba_runtime, keruba_dynamic_disk))]
#[path = "runtime_file_index.rs"]
mod runtime_file_index;
#[cfg(any(keruba_runtime, all(test, keruba_dynamic_disk)))]
#[path = "runtime_shared_entry.rs"]
mod runtime_shared_entry;
#[cfg(any(test, keruba_runtime))]
#[path = "runtime_shared_frames.rs"]
mod runtime_shared_frames;
#[cfg_attr(not(keruba_runtime), path = "shared.rs")]
#[cfg_attr(keruba_runtime, path = "runtime_shared.rs")]
mod shared;
#[cfg(keruba_file_alias)]
pub(crate) use shared::Mapping;
pub(crate) use shared::SharedWord;
#[cfg(all(keruba_runtime, feature = "server-root"))]
pub(crate) use shared::TextMapping;
#[cfg(all(keruba_x86, feature = "large-root", not(keruba_runtime)))]
#[path = "x86/banks.rs"]
mod banks;
#[path = "range.rs"]
mod range;
#[path = "registers.rs"]
mod registers;
#[path = "retirement.rs"]
mod retirement;
#[path = "sparse.rs"]
mod sparse;
use sparse::Reservations;
#[cfg(keruba_runtime)]
use sparse::RuntimeReservations;
#[cfg(all(not(keruba_x86), feature = "bootstrap"))]
#[path = "arm_bootstrap_leaf.rs"]
mod arm_bootstrap_leaf;
#[cfg(all(not(keruba_x86), keruba_fixed_server))]
#[path = "server_leaf.rs"]
mod server_leaf;
#[cfg(all(keruba_x86, keruba_fixed_server))]
#[path = "x86/text_leaf.rs"]
mod text_leaf;
#[cfg_attr(keruba_x86, path = "x86/user_leaf.rs")]
#[cfg_attr(not(keruba_x86), path = "user_leaf.rs")]
mod user_leaf;
#[cfg(all(keruba_xavier, not(keruba_runtime)))]
#[path = "xavier/user_leaf.rs"]
mod xavier_leaf;

use crate::recipient::{Choice, Recipient};
use authority::Authority;
use core::ops::Range;
pub(crate) use file_tail::FileFault;
use file_tail::ReservedPages;
#[cfg(not(keruba_runtime))]
use frame_ids::FrameIds;
use frame_ids::Step;
use handoff::{Outstanding, Sharing};
use keruba_linux::{elf::INTERP_BASE, layout::PAGE};
#[cfg(not(test))]
pub use platform::Boot;
#[cfg(keruba_runtime)]
pub(crate) use platform::dynamic::pool_bytes;
#[cfg(keruba_runtime)]
use platform::dynamic::with_pool;
#[cfg(all(feature = "xavier-kms", not(test)))]
pub(crate) use platform::install_drm;
#[cfg(not(any(test, feature = "xavier-storage")))]
pub use platform::realtime_seconds;
#[cfg(test)]
pub(crate) use platform::with_timed_pair;
use platform::{FRAMES, Mmu, REGIONS, SPACES, Withdrawal};

// UserTables includes physically contiguous low and high directories. On
// Xavier these live in the 64 MiB linked image window. Keep the original
// forty roots, including temporary roots needed for exec. A CLONE_VM
// worker needs a principal and task slot, but no new hardware tables.
#[cfg(any(test, not(keruba_x86)))]
const ARM_TABLE_SLOTS: usize = if cfg!(feature = "xavier-root") {
    40
} else {
    crate::TASKS + 8
};
#[cfg(keruba_gv11b_gr)]
pub(crate) use platform::{Hardware, render_barrier, render_kind, render_revision};
#[cfg(any(test, keruba_x86, keruba_xavier))]
pub use platform::{Tick, Uart};
pub use platform::{counter_hz, nanos, poweroff};
use range::LIMIT;
pub(crate) const USER_LIMIT: usize = LIMIT;
#[cfg(any(feature = "bootstrap", keruba_runtime))]
pub(crate) const HIGH_USER_START: usize = range::HIGH_START;
#[cfg(keruba_x86)]
pub(crate) fn user_byte_address(addr: usize) -> bool {
    matches!(range::plan(addr, 1), range::Plan::Pages(_))
}
pub use registers::Registers;
pub(crate) use retirement::Perm;
use retirement::{Effect, SpaceKey};

const REGION: usize = file_tail::REGION_BYTES;
#[cfg(keruba_runtime)]
const REGION_PAGES: usize = 3;
#[cfg(keruba_runtime)]
const _: () = assert!(REGIONS * REGION == LIMIT && LIMIT == crate::vm::END);
pub(crate) const MAX_CPUS: usize = handoff::CPUS;
const _: () = assert!(PAGE == range::PAGE_SIZE && PAGE == file_tail::PAGE_BYTES);
const _: () = assert!(FRAMES <= frame_ids::FrameIndex::MAX as usize + 1);
const EMPTY: usize = usize::MAX;
const NO_MEMORY: i32 = 12;
const BAD_ADDRESS: i32 = 14;
const SPACE_IDS: u64 = 2; // space generation and prospective principal
const FRAME_IDS: u64 = 2; // lease and initial mapping revision
type Result<T> = core::result::Result<T, i32>;

struct IdBatch {
    last: u64,
    end: u64,
}

impl IdBatch {
    fn take(&mut self) -> u64 {
        assert!(self.last < self.end, "identity batch was undersized");
        self.last += 1;
        self.last
    }
}

/// One preflighted operation on a stopped address space. No caller may
/// enter userspace or hand the new root to a worker until finish returns.
struct InstallBatch {
    ids: IdBatch,
    text: bool,
}

impl InstallBatch {
    fn new(ids: IdBatch) -> Self {
        Self { ids, text: false }
    }

    fn finish(self, mmu: &mut Mmu) {
        debug_assert_eq!(self.ids.last, self.ids.end);
        if self.text {
            mmu.sync_code();
        }
    }
}

#[derive(Clone, Copy)]
struct Region {
    base: usize,
    count: usize,
}
const UNUSED: Region = Region {
    base: EMPTY,
    count: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageStats {
    pub mapped: usize,
    pub resident: usize,
}

impl PageStats {
    pub const EMPTY: Self = Self {
        mapped: 0,
        resident: 0,
    };
}

/// Attributes retained by the CPU address space. File offsets are bytes.
#[cfg(feature = "xavier-root")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct MapAttrs {
    pub perm: Perm,
    pub shared: bool,
    pub file: Option<(keruba_linux::vfs::Node, usize)>,
}

pub struct Space {
    key: SpaceKey,
    reserved_principal: u64,
    #[cfg(not(keruba_runtime))]
    regions: [Region; REGIONS],
    #[cfg(keruba_runtime)]
    regions: &'static mut [Region],
    // mmaps in the developer guest span hundreds of regions. Do not
    // rescan every slot on every page probe. Zero means no hardware table.
    #[cfg(feature = "bootstrap")]
    directory: [u16; LIMIT / REGION],
    resident: usize,
    file_tails: usize,
    sparse: usize,
    shared: usize,
    #[cfg(feature = "server-root")]
    snapshots: usize,
}
impl Space {
    #[cfg(feature = "bootstrap")]
    fn region(&self, addr: usize) -> Option<usize> {
        const _: () = assert!(REGIONS <= u16::MAX as usize && LIMIT == crate::vm::END);
        let index = self.directory.get(addr / REGION)?.checked_sub(1)? as usize;
        debug_assert_eq!(self.regions[index].base, addr & !(REGION - 1));
        Some(index)
    }
    #[cfg(keruba_runtime)]
    fn region(&self, addr: usize) -> Option<usize> {
        let index = addr / REGION;
        (self.regions.get(index)?.base != EMPTY).then_some(index)
    }
    #[cfg(not(any(feature = "bootstrap", keruba_runtime)))]
    fn region(&self, addr: usize) -> Option<usize> {
        let base = addr & !(REGION - 1);
        self.regions.iter().position(|r| r.base == base)
    }
    /// Extra physical pages required before materializing the range.
    /// The static tables charge no frame budget. The runtime tables need
    /// one page each for leaves, file tails, and alias entries.
    fn region_cost(&self, start: usize, end: usize) -> Result<usize> {
        let missing = (start & !(REGION - 1)..end)
            .step_by(REGION)
            .filter(|&va| self.region(va).is_none())
            .count();
        #[cfg(keruba_runtime)]
        return Ok(missing * REGION_PAGES);
        #[cfg(not(keruba_runtime))]
        if missing > self.regions.iter().filter(|r| r.base == EMPTY).count() {
            Err(NO_MEMORY)
        } else {
            Ok(0)
        }
    }

    pub fn pages(&self) -> PageStats {
        // Every worker dispatch takes this snapshot, including short
        // system calls. Avoid scanning 34,816 slots for a small process.
        let resident = self.resident();
        debug_assert_eq!(
            resident + self.file_tails,
            self.regions.iter().map(|r| r.count).sum::<usize>()
        );
        PageStats {
            mapped: self.sparse + resident + self.file_tails,
            resident,
        }
    }
    pub fn resident(&self) -> usize {
        self.resident + self.shared
    }
    fn has_aliases(&self) -> bool {
        self.shared != 0
    }
    // Omit unused counters entirely in profiles without these pools.
    fn sharing(&self, owners: usize) -> Sharing {
        #[cfg(feature = "server-root")]
        let snapshots = self.snapshots;
        #[cfg(not(feature = "server-root"))]
        let snapshots = 0;
        Sharing {
            owners,
            aliases: self.shared,
            snapshots,
        }
    }
}

/// Each fresh context gets a separate principal. An exec changes its memory
/// binding, with no conversion from user-chosen PID values to authority.
pub struct ThreadContext {
    principal: u64,
    binding: SpaceKey,
    pub regs: Registers,
}

impl ThreadContext {
    pub fn choice(&self, owner: Recipient) -> Choice {
        choice(owner, self.principal, self.binding)
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn diagnostic_principal(&self) -> u64 {
        self.principal
    }

    /// Only the matching address space can accompany these registers onto
    /// a worker. Neither the registers nor the space can be cloned here.
    pub fn pair(self, space: Space) -> Context {
        assert_eq!(self.binding, space.key);
        Context {
            principal: self.principal,
            binding: self.binding,
            space,
            regs: self.regs,
        }
    }
}

/// A single outstanding dispatch owns the whole translation root.
pub struct Context {
    principal: u64,
    binding: SpaceKey,
    pub space: Space,
    pub regs: Registers,
}

impl Context {
    pub fn split(self) -> (ThreadContext, Space) {
        assert_eq!(self.binding, self.space.key);
        (
            ThreadContext {
                principal: self.principal,
                binding: self.binding,
                regs: self.regs,
            },
            self.space,
        )
    }

    fn choice(&self, owner: Recipient) -> Choice {
        choice(owner, self.principal, self.binding)
    }
}

fn choice(owner: Recipient, principal: u64, binding: SpaceKey) -> Choice {
    Choice {
        owner,
        principal,
        root: binding.slot,
        root_generation: binding.generation,
    }
}

type WorkerRuns = Outstanding<(Recipient, Context)>;

#[derive(Clone, Copy, Default)]
pub struct Slice {
    pub start: u64,
    pub end: u64,
    /// A worker is idle again once it has restored its idle root.
    pub released: u64,
    pub irq: bool,
}

pub struct Memory {
    mmu: Mmu,
    ledger: &'static mut Ledger,
    #[cfg(keruba_runtime)]
    spare: [Option<&'static mut [Region]>; SPACES],
    reservations: &'static mut ReservationTable,
    #[cfg(keruba_runtime)]
    guards: [RuntimeReservations; SPACES],
    shared: &'static mut shared::Tables,
    #[cfg(keruba_gv11b_gr)]
    gpu_store: gpu_pages::Store,
    serial: u64,
    live: [Authority; SPACES],
    retired: u64,
    last: Option<Effect>,
    cpus: usize,
    runs: WorkerRuns,
}

struct CopyPages<'a> {
    memory: &'a Memory,
    space: &'a Space,
}

impl access::PageSource for CopyPages<'_> {
    fn active(&self, slot: usize) -> bool {
        slot == self.space.key.slot && self.memory.mmu.active(slot)
    }

    // The walk has admitted the active space and supplies an aligned page.
    // Share one region lookup between the alias and private-frame paths.
    #[inline]
    fn lookup(&self, page: usize) -> Option<access::Observation> {
        let region = self.space.region(page)?;
        if let Some((entry, kind)) = self.memory.verified_alias(self.space, region, page) {
            return Some(access::Observation::Alias(access::Alias {
                kind,
                space: self.space.key,
                va: page,
                perm: entry.perm(),
            }));
        }
        self.memory
            .private_effect(self.space, region, page)
            .map(access::Observation::Private)
    }
}

#[cfg(not(keruba_runtime))]
type Ledger = FrameIds<FRAMES>;
#[cfg(keruba_runtime)]
type Ledger = runtime_frames::Ledger;
type ReservationTable = [Reservations; SPACES];

impl Memory {
    fn new(
        mmu: Mmu,
        ledger: &'static mut Ledger,
        #[cfg(keruba_runtime)] region_storage: &'static mut [Region],
        reservations: &'static mut ReservationTable,
        shared: &'static mut shared::Tables,
    ) -> Self {
        #[cfg(keruba_runtime)]
        let mut rows = region_storage.chunks_exact_mut(REGIONS);
        Self {
            mmu,
            ledger,
            #[cfg(keruba_runtime)]
            spare: core::array::from_fn(|_| rows.next()),
            reservations,
            #[cfg(keruba_runtime)]
            guards: [const { RuntimeReservations::EMPTY }; SPACES],
            shared,
            #[cfg(keruba_gv11b_gr)]
            gpu_store: gpu_pages::Store::new(),
            serial: 0,
            live: [Authority::EMPTY; SPACES],
            retired: 0,
            last: None,
            cpus: 1,
            runs: Outstanding::new(),
        }
    }
    fn reserve_ids(&mut self, needed: u64) -> Result<IdBatch> {
        let last = self.serial;
        let end = authority::serial_end(last, needed).ok_or(NO_MEMORY)?;
        self.serial = end;
        Ok(IdBatch { last, end })
    }
    fn mapping_ids(pages: usize) -> Result<u64> {
        let pages = u64::try_from(pages).map_err(|_| NO_MEMORY)?;
        pages.checked_mul(FRAME_IDS).ok_or(NO_MEMORY)
    }
    fn vacant_slot(&self) -> Result<usize> {
        self.live
            .iter()
            .copied()
            .position(authority::vacant)
            .ok_or(NO_MEMORY)
    }
    pub fn space(&mut self) -> Result<Space> {
        let slot = self.vacant_slot()?;
        let mut ids = self.reserve_ids(SPACE_IDS)?;
        Ok(self.open_space(slot, &mut ids))
    }
    fn open_space(&mut self, slot: usize, ids: &mut IdBatch) -> Space {
        let key = SpaceKey {
            slot,
            generation: ids.take(),
        };
        let reserved_principal = ids.take();
        debug_assert!(self.reservations[slot].empty());
        #[cfg(keruba_runtime)]
        debug_assert!(self.guards[slot].empty());
        self.live[slot] = authority::issue(self.live[slot], key).expect("fresh space authority");
        Space {
            key,
            reserved_principal,
            #[cfg(not(keruba_runtime))]
            regions: [UNUSED; REGIONS],
            #[cfg(keruba_runtime)]
            regions: self.spare[slot].take().expect("unclaimed region directory"),
            #[cfg(feature = "bootstrap")]
            directory: [0; LIMIT / REGION],
            resident: 0,
            file_tails: 0,
            sparse: 0,
            shared: 0,
            #[cfg(feature = "server-root")]
            snapshots: 0,
        }
    }
    fn authorize(&self, space: &Space) {
        assert!(
            self.runs.may_access(space.key.slot),
            "remote execution excludes mapping access"
        );
        assert!(
            authority::live(self.live[space.key.slot], space.key),
            "stale address space"
        );
    }
    /// Stopped threads and vfork parents also retire during shutdown.
    /// They must have their registers and live root back, just like runners.
    pub fn check_release(&self, thread: &ThreadContext, space: &Space) {
        assert_eq!(thread.binding, space.key);
        self.authorize(space);
    }

    pub fn bind(&mut self, space: Space, regs: Registers) -> Context {
        self.authorize(&space);
        Context {
            principal: space.reserved_principal,
            binding: space.key,
            space,
            regs,
        }
    }
    /// Each thread using a shared root has its own authority to run.
    pub fn thread(&mut self, space: &Space, regs: Registers) -> Result<ThreadContext> {
        self.authorize(space);
        let principal = self.reserve_ids(1)?.take();
        Ok(ThreadContext {
            principal,
            binding: space.key,
            regs,
        })
    }

    pub fn replace(&mut self, ctx: &mut Context, new: Space, regs: Registers) {
        self.authorize(&new);
        assert_eq!(ctx.binding, ctx.space.key);
        let old = core::mem::replace(&mut ctx.space, new);
        ctx.binding = ctx.space.key;
        ctx.regs = regs;
        self.destroy(old);
    }
    /// Signal delivery and syscall service also need the winner's live root.
    /// A context can still be here while its sibling has borrowed that root.
    pub fn resident(&self, selected: Choice, space: &Space) -> bool {
        selected.principal != 0
            && selected.root == space.key.slot
            && selected.root_generation == space.key.generation
            && self.runs.may_access(selected.root)
            && self
                .live
                .get(selected.root)
                .is_some_and(|&current| authority::live(current, space.key))
    }

    /// CPU 0 is the only writer to the reservation table. Check admission
    /// while the thread and root are both still in their original slots.
    pub fn can_enter(&self, placed: Choice, space: &Space, owners: usize) -> bool {
        if !self.resident(placed, space) || owners == 0 {
            return false;
        }
        let ticket = WorkerRuns::request(placed);
        if ticket.cpu == 0 {
            self.runs.available(ticket)
        } else {
            self.runs
                .issue_epoch(ticket, self.cpus, space.sharing(owners))
                .is_some()
        }
    }

    pub fn enter(&mut self, placed: Choice, ctx: &mut ThreadContext, space: &Space) -> bool {
        // No other dispatch is possible until CPU 0 returns from EL0.
        assert_eq!(placed.owner.cpu, 0);
        assert_eq!(placed, ctx.choice(placed.owner));
        assert_eq!(ctx.binding, space.key);
        assert!(self.runs.available(WorkerRuns::request(placed)));
        self.activate(space);
        self.mmu.enter(&mut ctx.regs)
    }
    pub fn activate(&mut self, space: &Space) {
        self.authorize(space);
        self.mmu.switch(Some(space.key.slot));
    }
    pub fn start_workers(&mut self, count: usize) {
        assert_eq!(self.cpus, 1);
        assert!((1..=MAX_CPUS).contains(&count));
        self.mmu.start_workers(count);
        self.cpus = count;
    }
    pub fn busy(&self, cpu: usize) -> bool {
        self.runs.sent(cpu).is_some()
    }
    pub fn free_cpus(&self) -> usize {
        self.runs.free_mask(self.cpus)
    }
    pub fn await_trap(&self, cpu: usize, task: usize) {
        assert_eq!(self.runs.task(cpu), Some(task));
        platform::await_trap(cpu);
    }
    pub fn assign(&mut self, placed: Choice, context: Context, owners: usize) -> (u64, bool) {
        self.authorize(&context.space);
        let owner = placed.owner;
        assert_eq!(placed, context.choice(owner));
        assert_eq!(context.binding, context.space.key);
        let request = WorkerRuns::request(placed);
        let slot = request.slot;
        // CPU 0 must give up its own translations before another CPU can
        // acquire this root. Distinct roots can alias file or anonymous
        // pages. Such a worker must be collected before the next entry.
        let sharing = context.space.sharing(owners);
        if self.mmu.active(slot) {
            self.mmu.switch(None);
        }
        let table = self.mmu.user_table(slot);
        let regs = context.regs;
        let sent = nanos();
        let Ok(ticket) = self
            .runs
            .issue(request, self.cpus, sent, sharing, (owner, context))
        else {
            panic!("exclusive execution reservation");
        };
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::issued(
            ticket.cpu,
            ticket.task,
            ticket.epoch,
            ticket.principal,
            ticket.generation,
            sent,
        );
        platform::post(ticket, table, regs);
        (sent, self.runs.must_wait())
    }
    pub fn collect(&mut self, cpu: usize) -> Option<(Recipient, Context, Slice)> {
        platform::healthy();
        let sent = self.runs.sent(cpu)?;
        let Some((ticket, regs, slice)) = platform::complete(cpu) else {
            assert!(
                nanos().saturating_sub(sent) < 10_000_000_000,
                "EL0 quantum failed to return"
            );
            return None;
        };
        let (owner, ctx) = self
            .runs
            .recover(cpu, ticket, regs)
            .expect("unmatched execution receipt or continuation");
        self.authorize(&ctx.space);
        #[cfg(feature = "diagnostics")]
        crate::diagnostics::collected(cpu, sent, slice.released);
        Some((owner, ctx, slice))
    }
    pub fn park(&mut self) {
        self.no_flights();
        platform::park(self.cpus);
        self.cpus = 1;
    }
    fn no_flights(&self) {
        assert!((0..MAX_CPUS).all(|cpu| self.runs.task(cpu).is_none()));
    }
    fn available(&self) -> usize {
        self.ledger.available()
    }

    /// Total and immediately allocatable bytes in the private user pool.
    /// The frame ledger includes leases held by other CPUs. Summing process
    /// RSS would also charge shared file mappings once per address space,
    /// even though their backing pages come from separate storage.
    pub(crate) fn user_pool_bytes(&self) -> (u64, u64) {
        #[cfg(keruba_runtime)]
        let total = self.ledger.total();
        #[cfg(not(keruba_runtime))]
        let total = FRAMES;
        ((total * PAGE) as u64, (self.available() * PAGE) as u64)
    }

    fn lookup(&self, s: &Space, addr: usize) -> Option<Effect> {
        self.authorize(s);
        self.effect(s, addr)
    }
    fn effect(&self, s: &Space, addr: usize) -> Option<Effect> {
        assert!(authority::owns_effects(self.live[s.key.slot], s.key));
        let va = addr & !(PAGE - 1);
        let region = s.region(va)?;
        if self.alias(s, va).is_some() {
            return None;
        }
        self.private_effect(s, region, va)
    }
    fn private_effect(&self, s: &Space, region: usize, va: usize) -> Option<Effect> {
        let frame = self.mmu.frame(s.key.slot, region, va)?;
        let e = retirement::current(self.ledger.records()[frame]).expect("leaf without live lease");
        assert!(e.space == s.key && e.va == va && e.frame == frame);
        self.mmu.verify(e, region);
        Some(e)
    }
    fn allowed(&self, space: SpaceKey, e: Effect, write: bool) -> bool {
        access::selected(&self.live, self.ledger.records(), space, e, write)
    }
    /// Walk actual CPU mappings in address order. Empty translation regions
    /// can still contain untouched PROT_NONE reservations.
    #[cfg(feature = "xavier-root")]
    pub(crate) fn map_pieces<'a>(
        &'a self,
        s: &'a Space,
    ) -> impl Iterator<Item = (Range<usize>, MapAttrs)> + 'a {
        self.authorize(s);
        let mut addr = 0;
        core::iter::from_fn(move || {
            while addr < USER_LIMIT {
                let start = addr;
                let region_end = (start | (REGION - 1)) + 1;
                let private = |perm| MapAttrs {
                    perm,
                    shared: false,
                    file: None,
                };
                if let Some(region) = s.region(start) {
                    addr += PAGE;
                    if let Some(entry) = self.alias(s, start) {
                        #[cfg(keruba_file_alias)]
                        let file = self
                            .shared_file_page(s, start)
                            .map(|(node, off, _, _)| (node, off));
                        #[cfg(not(keruba_file_alias))]
                        let file = None;
                        #[cfg(all(keruba_runtime, feature = "server-root"))]
                        let shared = !entry.is_text();
                        #[cfg(not(all(keruba_runtime, feature = "server-root")))]
                        let shared = true;
                        return Some((
                            start..addr,
                            MapAttrs {
                                perm: entry.perm(),
                                shared,
                                file,
                            },
                        ));
                    }
                    if let Some(perm) = self
                        .reservation(s, start)
                        .or_else(|| self.private_effect(s, region, start).map(|e| e.perm))
                    {
                        return Some((start..addr, private(perm)));
                    }
                    if self.sparse(s, start) {
                        return Some((start..addr, private(Perm::None)));
                    }
                } else if s.sparse == 0 || region_end <= crate::vm::START || start >= crate::vm::END
                {
                    addr = region_end;
                } else {
                    #[cfg(keruba_runtime)]
                    let (present, end) = self.guards[s.key.slot].span(start, region_end);
                    #[cfg(not(keruba_runtime))]
                    let (present, end) = (self.sparse(s, start), start + PAGE);
                    addr = end;
                    if present {
                        return Some((start..addr, private(Perm::None)));
                    }
                }
            }
            None
        })
    }

    pub fn mapped(&self, s: &Space, addr: usize) -> bool {
        if s.has_aliases() {
            self.authorize(s);
            if self.alias(s, addr).is_some() {
                return true;
            }
        }
        self.lookup(s, addr).is_some()
            || self.reservation(s, addr).is_some()
            || self.sparse(s, addr)
    }
    fn sparse(&self, s: &Space, addr: usize) -> bool {
        #[cfg(not(keruba_runtime))]
        let bitmap = &self.reservations[s.key.slot];
        #[cfg(keruba_runtime)]
        let bitmap = &self.guards[s.key.slot];
        s.sparse != 0 && bitmap.contains(addr)
    }

    fn remove_sparse(&mut self, s: &mut Space, addr: usize) -> bool {
        #[cfg(not(keruba_runtime))]
        let bitmap = &mut self.reservations[s.key.slot];
        #[cfg(keruba_runtime)]
        let bitmap = &mut self.guards[s.key.slot];
        let removed = s.sparse != 0 && bitmap.remove(addr);
        s.sparse -= usize::from(removed);
        removed
    }
    fn reservation(&self, s: &Space, addr: usize) -> Option<Perm> {
        self.reservations[s.key.slot].files[s.region(addr)?].get(addr)
    }
    pub fn file_fault(
        &self,
        s: &Space,
        addr: usize,
        write: bool,
        execute: bool,
    ) -> Option<FileFault> {
        self.authorize(s);
        if self.sparse(s, addr) {
            return Some(FileFault::Permission);
        }
        file_tail::classify(self.reservation(s, addr), write, execute)
    }

    /// Range arithmetic is always done before touching user memory. The bank
    /// borrow and exclusive context ownership pin these mappings for the copy.
    pub fn check(&self, s: &Space, addr: usize, len: usize, write: bool) -> Result<()> {
        if len != 0 {
            self.authorize(s);
        }
        let pages = CopyPages {
            memory: self,
            space: s,
        };
        if access::permits(
            &pages,
            &self.live,
            self.ledger.records(),
            s.key,
            addr,
            len,
            write,
        ) {
            Ok(())
        } else {
            Err(BAD_ADDRESS)
        }
    }
    pub fn read(&self, s: &Space, addr: usize, out: &mut [u8]) -> Result<()> {
        self.check(s, addr, out.len(), false)?;
        self.mmu.read(addr, out);
        Ok(())
    }
    pub fn write(&mut self, s: &Space, addr: usize, data: &[u8]) -> Result<()> {
        self.check(s, addr, data.len(), true)?;
        self.mmu.write(addr, data);
        Ok(())
    }
    pub fn string(&self, s: &Space, addr: usize, out: &mut [u8]) -> Result<usize> {
        let n = self.string_prefix(s, addr, out)?;
        if n == out.len() { Err(36) } else { Ok(n) }
    }
    /// Read through NUL or the requested limit, whichever comes first.
    /// Callers that allow truncation never need to probe the next page.
    pub fn string_prefix(&self, s: &Space, mut addr: usize, out: &mut [u8]) -> Result<usize> {
        let mut pos = 0;
        while pos < out.len() {
            let n = (out.len() - pos).min(PAGE - addr % PAGE);
            self.read(s, addr, &mut out[pos..pos + n])?;
            if let Some(i) = out[pos..pos + n].iter().position(|x| *x == 0) {
                return Ok(pos + i);
            }
            pos += n;
            addr = addr.checked_add(n).ok_or(BAD_ADDRESS)?;
        }
        Ok(pos)
    }
    fn valid(start: usize, end: usize) -> bool {
        start >= 0x10000
            && start < end
            && matches!(range::plan(start, end - start), range::Plan::Pages(_))
            && start.is_multiple_of(PAGE)
            && end.is_multiple_of(PAGE)
            && (end <= keruba_linux::elf::MAIN_END || start >= INTERP_BASE)
    }
    fn ensure_region(&mut self, s: &mut Space, va: usize) -> usize {
        match s.region(va) {
            Some(i) => i,
            None => {
                #[cfg(not(keruba_runtime))]
                let i = s.regions.iter().position(|r| r.base == EMPTY).unwrap();
                #[cfg(keruba_runtime)]
                let i = va / REGION;
                #[cfg(keruba_runtime)]
                {
                    self.reservations[s.key.slot]
                        .files
                        .claim(i, ReservedPages::EMPTY);
                    self.shared.claim_region(s.key.slot, i);
                }
                assert!(self.reservations[s.key.slot].files[i].empty());
                s.regions[i].base = va & !(REGION - 1);
                #[cfg(feature = "bootstrap")]
                {
                    s.directory[va / REGION] = (i + 1) as u16;
                }
                self.mmu.attach(s.key.slot, i, va);
                i
            }
        }
    }
    fn reserve_unbacked(&mut self, s: &mut Space, va: usize, perm: Perm, text: bool) {
        let r = self.ensure_region(s, va);
        let reservations = &mut self.reservations[s.key.slot].files[r];
        assert!(retirement::permitted(text, perm));
        reservations.reserve(va, perm, text);
        s.regions[r].count += 1;
        s.file_tails += 1;
    }
    /// Prepare a private page at a time. The temporary writable mapping is
    /// retired before publishing even a read-only user leaf. No RX/RW aliases.
    fn install(
        &mut self,
        s: &mut Space,
        va: usize,
        perm: Perm,
        text: bool,
        bytes: &[u8],
        batch: &mut InstallBatch,
    ) {
        let r = self.ensure_region(s, va);
        // Reserve both identities and cleanup capacity before initializing
        // the page or publishing its user leaf.
        let (e, clean) = self
            .ledger
            .reserve_frame(s.key, va, batch.ids.take(), batch.ids.take(), perm, text)
            .expect("fresh frame lease");
        s.regions[r].count += 1;
        s.resident += 1;
        self.mmu.initialize(e, bytes, clean);
        // A fork can copy PROT_NONE text that becomes executable later.
        batch.text |= e.text;
        self.mmu.install(e, r);
        assert!(
            self.ledger.advance(e.frame, e, Step::Publish),
            "matching publication"
        );
    }
    pub fn map(
        &mut self,
        s: &mut Space,
        start: usize,
        end: usize,
        perm: Perm,
        bytes: &[u8],
    ) -> Result<()> {
        if !Self::valid(start, end) || bytes.len() > end - start {
            return Err(22);
        }
        self.map_private(s, start..end, perm, end - start, false, |offset| {
            let off = offset.min(bytes.len());
            &bytes[off..bytes.len().min(off + PAGE)]
        })
    }
    /// Dynamic loaders reserve an aligned span with PROT_NONE and then
    /// replace its subranges with file pages. No data or frame needs to
    /// survive in the original untouched anonymous reservation.
    pub fn map_anonymous(
        &mut self,
        s: &mut Space,
        range: Range<usize>,
        perm: Perm,
        replace: bool,
    ) -> Result<()> {
        if perm != Perm::None {
            let len = range.len();
            return self.map_private(s, range, perm, len, replace, |_| &[]);
        }
        self.authorize(s);
        let Range { start, end } = range;
        if !Self::valid(start, end) || !crate::vm::mmap_span(start, end) {
            return Err(22);
        }
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }
        #[cfg(keruba_runtime)]
        {
            let slot = s.key.slot;
            self.guards[slot].prepare(start..end)?;
            if replace {
                // Existing guard bits already represent the replacement.
                // Keeping them set also retains their prepared chunks.
                for base in (start & !(REGION - 1)..end).step_by(REGION) {
                    if s.region(base).is_none() {
                        continue;
                    }
                    for va in (start.max(base)..end.min(base + REGION)).step_by(PAGE) {
                        if !self.sparse(s, va) {
                            self.unmap_page(s, va);
                        }
                    }
                }
            }
            s.sparse += self.guards[slot].insert_range(start..end);
        }
        #[cfg(not(keruba_runtime))]
        {
            if replace {
                self.unmap(s, start, end)?;
            }
            let reservations = &mut self.reservations[s.key.slot];
            for va in (start..end).step_by(PAGE) {
                reservations.insert(va);
            }
            s.sparse += (end - start) / PAGE;
        }
        Ok(())
    }
    /// Replace the overlapping private pages only after validating capacity
    /// and taking all new identities. Every replaced frame goes through the
    /// usual withdrawal and scrub. The byte source has no fallible I/O.
    pub fn map_private<Bytes: AsRef<[u8]>>(
        &mut self,
        s: &mut Space,
        range: Range<usize>,
        perm: Perm,
        backed_bytes: usize,
        replace: bool,
        mut page: impl FnMut(usize) -> Bytes,
    ) -> Result<()> {
        self.authorize(s);
        let Range { start, end } = range;
        if !Self::valid(start, end) || backed_bytes > end - start {
            return Err(22);
        }
        let pages = backed_bytes.div_ceil(PAGE);
        let available = self.available();
        let needed_pages = pages + s.region_cost(start, end)?;
        if needed_pages > available {
            let replaced = if replace {
                #[cfg(keruba_runtime)]
                let count = self.reclaimable(s, start..end);
                #[cfg(not(keruba_runtime))]
                let count = (start..end)
                    .step_by(PAGE)
                    .filter(|va| self.lookup(s, *va).is_some())
                    .count();
                count
            } else {
                0
            };
            if needed_pages > available + replaced {
                return Err(NO_MEMORY);
            }
        }
        if !replace && (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }
        let mut batch = InstallBatch::new(self.reserve_ids(Self::mapping_ids(pages)?)?);
        if replace {
            self.unmap(s, start, end)
                .expect("preflighted private mapping");
        }
        let backed_end = start + pages * PAGE;
        for va in (start..backed_end).step_by(PAGE) {
            let offset = va - start;
            let bytes = page(offset);
            let bytes = bytes.as_ref();
            assert!(bytes.len() <= PAGE.min(backed_bytes - offset));
            self.install(s, va, perm, perm == Perm::Execute, bytes, &mut batch);
        }
        for va in (backed_end..end).step_by(PAGE) {
            self.reserve_unbacked(s, va, perm, perm == Perm::Execute);
        }
        batch.finish(&mut self.mmu);
        Ok(())
    }
    /// A new caller can no longer obtain the frame effect after cut.
    /// A fatal hardware or receipt error cannot expose a reusable frame.
    fn withdraw(&mut self, e: Effect, region: usize) -> Withdrawal {
        assert!(self.runs.may_access(e.space.slot), "remote withdrawal");
        assert!(
            self.ledger.advance(e.frame, e, Step::Cut),
            "current frame authority"
        );
        let receipt = self.mmu.withdraw(e, region);
        assert!(
            self.ledger
                .advance(e.frame, receipt.effect(), Step::Acknowledge),
            "wrong withdrawal"
        );
        receipt
    }
    fn detach(&mut self, s: &mut Space, region: usize, e: Effect) -> Withdrawal {
        assert_eq!(s.key, e.space);
        let receipt = self.withdraw(e, region);
        s.resident -= 1;
        self.release_region_page(s, region);
        receipt
    }
    fn release_region_page(&mut self, s: &mut Space, region: usize) {
        let r = &mut s.regions[region];
        r.count -= 1;
        if r.count == 0 {
            assert!(self.reservations[s.key.slot].files[region].empty());
            self.mmu.detach(s.key.slot, region, r.base);
            #[cfg(keruba_runtime)]
            {
                self.shared.release_region(s.key.slot, region);
                self.reservations[s.key.slot].files.release(region);
            }
            #[cfg(feature = "bootstrap")]
            {
                s.directory[r.base / REGION] = 0;
            }
            *r = UNUSED;
        }
    }
    fn recycle(&mut self, receipt: Withdrawal) {
        let e = receipt.effect();
        assert!(self.runs.may_access(e.space.slot), "remote frame reuse");
        // The backend takes the linear acknowledgement. Publication of
        // FreeClean comes after exclusive scrub and scratch invalidation.
        self.mmu.scrub(receipt);
        assert!(self.ledger.retire_frame(e), "scrubbed effect");
        self.retired = self.retired.checked_add(1).expect("retirement count");
        self.last = Some(e);
    }
    pub fn unmap(&mut self, s: &mut Space, start: usize, end: usize) -> Result<()> {
        self.authorize(s);
        if !Self::valid(start, end) {
            return Err(22);
        }
        for va in (start..end).step_by(PAGE) {
            self.unmap_page(s, va);
        }
        Ok(())
    }
    fn unmap_page(&mut self, s: &mut Space, va: usize) {
        if self.remove_sparse(s, va) {
            return;
        }
        if let Some(r) = s.region(va) {
            if let Some(entry) = self.alias(s, va) {
                self.remove_alias(s, r, va, entry);
                return;
            }
            if self.reservations[s.key.slot].files[r].clear(va) {
                s.file_tails -= 1;
                self.release_region_page(s, r);
            } else if let Some(e) = self.effect(s, va) {
                let receipt = self.detach(s, r, e);
                self.recycle(receipt);
            }
        }
    }
    pub fn protect(&mut self, s: &mut Space, start: usize, end: usize, perm: Perm) -> Result<()> {
        self.authorize(s);
        if !Self::valid(start, end) {
            return Err(22);
        }
        let mut revisions = 0u64;
        let mut materialize = 0;
        for va in (start..end).step_by(PAGE) {
            if self.sparse(s, va) {
                if !retirement::permitted(false, perm) {
                    return Err(13);
                }
                materialize += usize::from(perm != Perm::None);
                continue;
            }
            if let Some(entry) = self.alias(s, va) {
                if !entry.allows(perm) {
                    return Err(13);
                }
                continue;
            }
            let effect = self.lookup(s, va);
            let (old, text) = match effect {
                Some(e) => (e.perm, e.text),
                None => {
                    let r = s.region(va).ok_or(NO_MEMORY)?;
                    let reserved = &self.reservations[s.key.slot].files[r];
                    (reserved.get(va).ok_or(NO_MEMORY)?, reserved.text(va))
                }
            };
            if !retirement::permitted(text, perm) {
                return Err(13);
            }
            revisions += u64::from(effect.is_some() && old != perm);
        }
        // Preflight the whole range before changing a resident permission
        // or committing a fresh zero page to an anonymous reservation.
        if materialize > self.available() {
            return Err(NO_MEMORY);
        }
        // Every address in the range is known to be mapped. A missing
        // region therefore contains only deferred pages in this span.
        if materialize != 0 && materialize + s.region_cost(start, end)? > self.available() {
            return Err(NO_MEMORY);
        }
        let needed = revisions
            .checked_add(Self::mapping_ids(materialize)?)
            .ok_or(NO_MEMORY)?;
        let mut batch = InstallBatch::new(self.reserve_ids(needed)?);
        for va in (start..end).step_by(PAGE) {
            if self.sparse(s, va) {
                if perm != Perm::None {
                    assert!(self.remove_sparse(s, va));
                    self.install(s, va, perm, false, &[], &mut batch);
                }
                continue;
            }
            let r = s.region(va).unwrap();
            if let Some(entry) = self.alias(s, va) {
                self.protect_alias(s, r, va, entry, perm);
                continue;
            }
            let reserved = &mut self.reservations[s.key.slot].files[r];
            if reserved.get(va).is_some() {
                reserved.set(va, perm);
                continue;
            }
            let old = self.lookup(s, va).unwrap();
            if old.perm == perm {
                continue;
            }
            let e = Effect {
                revision: batch.ids.take(),
                perm,
                ..old
            };
            let receipt = self.withdraw(old, r);
            assert_eq!(receipt.effect(), old);
            assert!(
                self.ledger.advance(e.frame, e, Step::Reprotect),
                "permission change"
            );
            self.mmu.install(e, r);
            assert!(
                self.ledger.advance(e.frame, e, Step::Publish),
                "republication"
            );
        }
        batch.finish(&mut self.mmu);
        Ok(())
    }
    pub fn duplicate(&mut self, s: &Space) -> Result<Space> {
        self.authorize(s);
        // This can allocate heap pages. Charge those before preflighting
        // the child's resident frames and issuing its address space.
        #[cfg(keruba_runtime)]
        let guards = self.guards[s.key.slot].try_duplicate()?;
        #[cfg(keruba_runtime)]
        let tables = s
            .regions
            .iter()
            .filter(|region| region.base != EMPTY)
            .count()
            * REGION_PAGES;
        #[cfg(not(keruba_runtime))]
        let tables = 0;
        if s.resident + tables > self.available() {
            return Err(NO_MEMORY);
        }
        let slot = self.vacant_slot()?;
        let needed = Self::mapping_ids(s.resident)?
            .checked_add(SPACE_IDS)
            .ok_or(NO_MEMORY)?;
        let mut batch = InstallBatch::new(self.reserve_ids(needed)?);
        let mut child = self.open_space(slot, &mut batch.ids);
        if s.sparse != 0 {
            #[cfg(keruba_runtime)]
            {
                self.guards[slot] = guards;
            }
            #[cfg(not(keruba_runtime))]
            {
                let [source, dest] = self
                    .reservations
                    .get_disjoint_mut([s.key.slot, slot])
                    .unwrap();
                dest.inherit(source);
            }
            child.sparse = s.sparse;
        }
        self.activate(s);
        let mut page = [0u8; PAGE];
        for (i, r) in s.regions.iter().enumerate() {
            if r.base == EMPTY {
                continue;
            }
            for va in (r.base..r.base + REGION).step_by(PAGE) {
                if let Some(entry) = self.alias(s, va) {
                    self.attach_alias(&mut child, va, entry);
                    continue;
                }
                if let Some(perm) = self.reservations[s.key.slot].files[i].get(va) {
                    let text = self.reservations[s.key.slot].files[i].text(va);
                    self.reserve_unbacked(&mut child, va, perm, text);
                    continue;
                }
                let Some(e) = self.lookup(s, va) else {
                    continue;
                };
                if e.perm == Perm::None {
                    self.mmu.read_hidden(e, &mut page);
                } else {
                    self.mmu.read(va, &mut page);
                }
                self.install(&mut child, va, e.perm, e.text, &page, &mut batch);
            }
        }
        assert_eq!(s.pages(), child.pages());
        batch.finish(&mut self.mmu);
        Ok(child)
    }
    fn revoke_space(&mut self, s: &Space) {
        self.authorize(s);
        let slot = &mut self.live[s.key.slot];
        *slot = authority::cut_space(*slot, s.key).expect("stale address space");
        if self.mmu.active(s.key.slot) {
            self.mmu.switch(None)
        }
    }
    pub fn destroy(&mut self, s: Space) {
        self.revoke_space(&s);
        self.drain(s)
    }
    fn drain(&mut self, mut s: Space) {
        let key = s.key;
        assert!(authority::draining(self.live[key.slot], key));
        assert!(!self.mmu.active(key.slot));
        for i in 0..REGIONS {
            let base = s.regions[i].base;
            if base == EMPTY {
                continue;
            }
            for va in (base..base + REGION).step_by(PAGE) {
                self.unmap_page(&mut s, va);
                if s.regions[i].base == EMPTY {
                    break;
                }
            }
            assert_eq!(s.regions[i].base, EMPTY);
        }
        assert_eq!(s.resident(), 0);
        assert_eq!(s.file_tails, 0);
        if s.sparse != 0 {
            #[cfg(not(keruba_runtime))]
            self.reservations[key.slot].clear_anonymous();
            #[cfg(keruba_runtime)]
            self.guards[key.slot].clear();
        }
        assert!(self.reservations[key.slot].empty());
        #[cfg(keruba_runtime)]
        assert!(self.guards[key.slot].empty());
        #[cfg(keruba_runtime)]
        assert!(self.spare[key.slot].replace(s.regions).is_none());
        let slot = &mut self.live[key.slot];
        *slot = authority::finish(*slot, key).expect("draining space authority");
    }

    #[cfg(any(not(keruba_x86), all(test, feature = "server-root")))]
    pub fn executable(&self, s: &Space, addr: usize) -> bool {
        if !cfg!(keruba_x86) && !addr.is_multiple_of(4) {
            return false;
        }
        #[cfg(feature = "server-root")]
        if s.snapshots != 0 {
            self.authorize(s);
            if let Some(entry) = self.alias(s, addr) {
                return entry.perm() == Perm::Execute;
            }
        }
        self.lookup(s, addr)
            .is_some_and(|e| e.perm == Perm::Execute)
    }
}
impl Memory {
    pub fn assert_drained(&self) {
        self.no_flights();
        self.shared.assert_drained();
        assert!(self.live.iter().copied().all(authority::vacant));
        assert!(self.reservations.iter().all(Reservations::empty));
        assert!(self.ledger.records().iter().copied().all(retirement::free));
        #[cfg(not(keruba_runtime))]
        assert_eq!(self.available(), FRAMES);
        // The root filesystem is still live after the last task exits.
        #[cfg(keruba_runtime)]
        {
            assert_eq!(self.ledger.leased(), 0);
            assert!(self.spare.iter().all(Option::is_some));
            assert!(self.guards.iter().all(RuntimeReservations::empty));
        }
    }
}

impl Memory {
    /// Optional boot audit using this image's actual user VA, allocator and
    /// page-table backend. Hold A withdrawn while installing a distinct B.
    pub fn exercise(&mut self) -> (usize, usize, usize) {
        const V: usize = 0x1000_0000;
        self.assert_drained();
        let mut s = self.space().unwrap();
        self.activate(&s);
        self.map(&mut s, V, V + PAGE, Perm::Write, &[0x41; PAGE])
            .unwrap();
        let old = self.lookup(&s, V).unwrap();
        let mut buf = [0; PAGE];
        self.read(&s, V, &mut buf).unwrap();
        assert!(buf.iter().all(|b| *b == 0x41));
        assert!(self.allowed(s.key, old, true));
        let region = s.region(V).unwrap();
        let w = self.detach(&mut s, region, old);
        assert!(!self.allowed(s.key, old, false));
        assert_eq!(self.read(&s, V, &mut buf), Err(BAD_ADDRESS));
        self.map(&mut s, V, V + PAGE, Perm::Read, &[0x42; PAGE])
            .unwrap();
        let b = self.lookup(&s, V).unwrap();
        assert_ne!(old.frame, b.frame);
        self.read(&s, V, &mut buf).unwrap();
        assert!(buf.iter().all(|b| *b == 0x42));
        assert_eq!(self.write(&s, V, b"x"), Err(BAD_ADDRESS));
        self.recycle(w);
        self.map(&mut s, V + PAGE, V + 2 * PAGE, Perm::Read, &[])
            .unwrap();
        let next = self.lookup(&s, V + PAGE).unwrap();
        assert_eq!(old.frame, next.frame);
        assert!(next.lease > old.lease && next.revision > old.revision);
        assert!(!self.allowed(s.key, old, false));
        self.read(&s, V + PAGE, &mut buf).unwrap();
        assert!(buf.iter().all(|b| *b == 0));
        self.revoke_space(&s);
        assert!(!self.allowed(s.key, next, false));
        assert!(!self.allowed(s.key, b, false));
        self.drain(s);
        self.assert_drained();
        self.retired = 0;
        self.last = None;
        (old.frame, b.frame, next.frame)
    }
    /// Reuse after actual task teardown. Do not initialize a previously
    /// scrubbed frame again, so an omitted scrub is observable in this read.
    pub fn check_reuse(&mut self) -> (u64, usize, u64, u64) {
        const V: usize = 0x1000_0000;
        self.assert_drained();
        let old = self.last.unwrap();
        let count = self.retired;
        let mut s = self.space().unwrap();
        self.map(&mut s, V, V + PAGE, Perm::Read, &[]).unwrap();
        self.activate(&s);
        let next = self.lookup(&s, V).unwrap();
        assert_eq!(old.frame, next.frame);
        assert!(old.space != next.space && old.lease < next.lease);
        assert!(!self.allowed(old.space, old, false));
        assert!(!self.allowed(next.space, old, false));
        let mut page = [0xaa; PAGE];
        self.read(&s, V, &mut page).unwrap();
        assert!(page.iter().all(|b| *b == 0));
        self.destroy(s);
        self.assert_drained();
        (count, old.frame, old.lease, next.lease)
    }
}

#[cfg(test)]
pub(crate) fn test_bank() -> Memory {
    let reservations = vec![Reservations::EMPTY; SPACES].into_boxed_slice();
    Memory::new(
        Mmu::default(),
        Box::leak(Box::new(Ledger::EMPTY)),
        Box::leak(reservations.try_into().ok().unwrap()),
        Box::leak(Box::new(shared::Tables::EMPTY)),
    )
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
