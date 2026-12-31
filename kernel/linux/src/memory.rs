//! Single-owner, non-reentrant frame and translation service. No Linux objects
//! or raw pointers here. A Space is a linear edit entitlement issued only by
//! this boot's bank. Its private dependencies are checked on every translation.
//! Only the paired Context may start a user continuation. Retirement runs with
//! the affected space stopped and interrupts masked. Hardware failures are
//! terminal. An assigned space returns only through a matched completion.

#[path = "access.rs"]
mod access;
#[path = "authority.rs"]
mod authority;
#[path = "frame_ids.rs"]
mod frame_ids;
#[path = "handoff.rs"]
mod handoff;
#[cfg(all(not(test), not(keruba_x86)))]
#[path = "platform.rs"]
mod platform;
#[cfg(all(not(test), keruba_x86))]
#[path = "x86/platform.rs"]
mod platform;
#[cfg(test)]
#[path = "test_platform.rs"]
mod platform;
#[path = "range.rs"]
mod range;
#[path = "registers.rs"]
mod registers;
#[path = "retirement.rs"]
mod retirement;
#[cfg_attr(keruba_x86, path = "x86/user_leaf.rs")]
#[cfg_attr(not(keruba_x86), path = "user_leaf.rs")]
mod user_leaf;

use authority::Authority;
use frame_ids::{FrameIds, Step};
use handoff::{Outstanding, Ticket};
use keruba_linux::layout::PAGE;
#[cfg(not(test))]
pub use platform::{Boot, realtime_seconds};
use platform::{FRAMES, Mmu, REGIONS, SPACES, Withdrawal};
#[cfg(any(test, keruba_x86))]
pub use platform::{Tick, Uart};
pub use platform::{counter_hz, nanos, poweroff};
use range::LIMIT;
#[cfg(keruba_x86)]
pub(crate) const USER_LIMIT: usize = LIMIT;
pub use registers::Registers;
pub(crate) use retirement::Perm;
use retirement::{Effect, SpaceKey};

const REGION: usize = 2 << 20;
pub(crate) const MAX_CPUS: usize = handoff::CPUS;
const _: () = assert!(PAGE == range::PAGE_SIZE);
const _: () = assert!(FRAMES <= u16::MAX as usize + 1);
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

#[derive(Clone, Copy)]
struct Region {
    base: usize,
    count: usize,
}
const UNUSED: Region = Region {
    base: EMPTY,
    count: 0,
};

pub struct Space {
    key: SpaceKey,
    reserved_principal: u64,
    regions: [Region; REGIONS],
    resident: usize,
}
impl Space {
    fn region(&self, addr: usize) -> Option<usize> {
        let base = addr & !(REGION - 1);
        self.regions.iter().position(|r| r.base == base)
    }
    pub fn resident(&self) -> usize {
        self.resident
    }
}

/// Each fresh context gets a separate principal. An exec changes its memory
/// binding, with no conversion from user-chosen PID values to authority.
pub struct Context {
    principal: u64,
    binding: SpaceKey,
    pub space: Space,
    pub regs: Registers,
}

impl Context {
    fn request(&self, cpu: usize, task: usize) -> Ticket {
        assert_ne!(self.principal, 0);
        assert_eq!(self.binding, self.space.key);
        Ticket {
            cpu,
            task,
            principal: self.principal,
            slot: self.binding.slot,
            generation: self.binding.generation,
            epoch: 0,
        }
    }
}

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
    serial: u64,
    live: [Authority; SPACES],
    retired: u64,
    last: Option<Effect>,
    cpus: usize,
    runs: Outstanding<Context>,
}

struct CopyPages<'a> {
    memory: &'a Memory,
    space: &'a Space,
}

impl access::PageSource for CopyPages<'_> {
    fn active(&self, slot: usize) -> bool {
        slot == self.space.key.slot && self.memory.mmu.active(slot)
    }

    fn lookup(&self, page: usize) -> Option<Effect> {
        self.memory.lookup(self.space, page)
    }
}

type Ledger = FrameIds<FRAMES>;

impl Memory {
    fn new(mmu: Mmu, ledger: &'static mut Ledger) -> Self {
        Self {
            mmu,
            ledger,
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
        self.live[slot] = authority::issue(self.live[slot], key).expect("fresh space authority");
        Space {
            key,
            reserved_principal,
            regions: [UNUSED; REGIONS],
            resident: 0,
        }
    }
    fn authorize(&self, space: &Space) {
        assert!(self.runs.idle(space.key.slot), "space executing remotely");
        assert!(
            authority::live(self.live[space.key.slot], space.key),
            "stale address space"
        );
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
    pub fn replace(&mut self, ctx: &mut Context, new: Space, regs: Registers) {
        self.authorize(&new);
        assert_eq!(ctx.binding, ctx.space.key);
        let old = core::mem::replace(&mut ctx.space, new);
        ctx.binding = ctx.space.key;
        ctx.regs = regs;
        self.destroy(old);
    }
    pub fn enter(&mut self, task: usize, ctx: &mut Context) -> bool {
        // No other dispatch is possible until CPU 0 returns from EL0.
        // Compare against all reservations already held by the workers.
        assert!(self.runs.available(ctx.request(0, task)));
        self.activate(&ctx.space);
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
    pub fn assign(&mut self, cpu: usize, task: usize, context: Context) -> u64 {
        self.authorize(&context.space);
        let request = context.request(cpu, task);
        let slot = request.slot;
        // CPU 0 must give up its own translations before another CPU can
        // acquire the context. No user mapping is shared across roots.
        if self.mmu.active(slot) {
            self.mmu.switch(None);
        }
        let table = self.mmu.user_table(slot);
        let regs = context.regs;
        let sent = nanos();
        let Ok(ticket) = self.runs.issue(request, self.cpus, sent, context) else {
            panic!("exclusive execution reservation");
        };
        platform::post(ticket, table, regs);
        sent
    }
    pub fn collect(&mut self, cpu: usize) -> Option<(usize, Context, Slice)> {
        platform::healthy();
        let sent = self.runs.sent(cpu)?;
        let Some((ticket, regs, slice)) = platform::complete(cpu) else {
            assert!(
                nanos().saturating_sub(sent) < 10_000_000_000,
                "EL0 quantum failed to return"
            );
            return None;
        };
        let mut ctx = self
            .runs
            .accept(cpu, ticket)
            .expect("unmatched execution receipt");
        assert_eq!(ticket.principal, ctx.principal);
        assert_eq!(ticket.slot, ctx.binding.slot);
        assert_eq!(ticket.generation, ctx.binding.generation);
        self.authorize(&ctx.space);
        ctx.regs = regs;
        Some((ticket.task, ctx, slice))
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

    fn lookup(&self, s: &Space, addr: usize) -> Option<Effect> {
        self.authorize(s);
        self.effect(s, addr)
    }
    fn effect(&self, s: &Space, addr: usize) -> Option<Effect> {
        assert!(authority::owns_effects(self.live[s.key.slot], s.key));
        let va = addr & !(PAGE - 1);
        let region = s.region(va)?;
        let frame = self.mmu.frame(s.key.slot, region, va)?;
        let e = retirement::current(self.ledger.records()[frame]).expect("leaf without live lease");
        assert!(e.space == s.key && e.va == va && e.frame == frame);
        self.mmu.verify(e, region);
        Some(e)
    }
    fn allowed(&self, space: SpaceKey, e: Effect, write: bool) -> bool {
        access::selected(&self.live, self.ledger.records(), space, e, write)
    }
    pub fn mapped(&self, s: &Space, addr: usize) -> bool {
        self.lookup(s, addr).is_some()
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
            && end <= LIMIT
            && start.is_multiple_of(PAGE)
            && end.is_multiple_of(PAGE)
            && (end <= 0x08000000 || start >= 0x10000000)
    }
    /// Prepare a private page at a time. The temporary writable mapping is
    /// retired before publishing even a read-only user leaf. No RX/RW aliases.
    fn install(&mut self, s: &mut Space, va: usize, perm: Perm, bytes: &[u8], ids: &mut IdBatch) {
        let r = match s.region(va) {
            Some(i) => i,
            None => {
                let i = s.regions.iter().position(|r| r.base == EMPTY).unwrap();
                s.regions[i].base = va & !(REGION - 1);
                self.mmu.attach(s.key.slot, i, va);
                i
            }
        };
        // Reserve both identities and cleanup capacity before initializing
        // the page or publishing its user leaf.
        let (e, clean) = self
            .ledger
            .reserve_frame(s.key, va, ids.take(), ids.take(), perm)
            .expect("fresh frame lease");
        s.regions[r].count += 1;
        s.resident += 1;
        self.mmu.initialize(e, bytes, clean);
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
        self.authorize(s);
        if !Self::valid(start, end) || bytes.len() > end - start {
            return Err(22);
        }
        let pages = (end - start) / PAGE;
        if pages > self.available() {
            return Err(NO_MEMORY);
        }
        let regions = (start & !(REGION - 1)..end)
            .step_by(REGION)
            .filter(|va| s.region(*va).is_none())
            .count();
        if regions > s.regions.iter().filter(|r| r.base == EMPTY).count() {
            return Err(NO_MEMORY);
        }
        if (start..end).step_by(PAGE).any(|va| self.mapped(s, va)) {
            return Err(17);
        }
        let mut ids = self.reserve_ids(Self::mapping_ids(pages)?)?;
        for va in (start..end).step_by(PAGE) {
            let off = (va - start).min(bytes.len());
            self.install(
                s,
                va,
                perm,
                &bytes[off..bytes.len().min(off + PAGE)],
                &mut ids,
            );
        }
        debug_assert_eq!(ids.last, ids.end);
        Ok(())
    }
    /// A new caller can no longer obtain the frame effect after cut.
    /// A fatal hardware or receipt error cannot expose a reusable frame.
    fn withdraw(&mut self, e: Effect, region: usize) -> Withdrawal {
        assert!(self.runs.idle(e.space.slot), "remote withdrawal");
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
        let r = &mut s.regions[region];
        r.count -= 1;
        if r.count == 0 {
            self.mmu.detach(s.key.slot, region, r.base);
            *r = UNUSED;
        }
        receipt
    }
    fn recycle(&mut self, receipt: Withdrawal) {
        let e = receipt.effect();
        assert!(self.runs.idle(e.space.slot), "remote frame reuse");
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
            if let Some(e) = self.lookup(s, va) {
                let receipt = self.detach(s, s.region(va).unwrap(), e);
                self.recycle(receipt);
            }
        }
        Ok(())
    }
    pub fn protect(&mut self, s: &mut Space, start: usize, end: usize, perm: Perm) -> Result<()> {
        if !Self::valid(start, end) {
            return Err(22);
        }
        let mut revisions = 0;
        for va in (start..end).step_by(PAGE) {
            let old = self.lookup(s, va).ok_or(NO_MEMORY)?;
            // Only the loader can mint execute authority. A sealed text
            // mapping cannot be remade writable.
            if (perm == Perm::Execute || old.perm == Perm::Execute) && perm != old.perm {
                return Err(13);
            }
            revisions += u64::from(old.perm != perm);
        }
        let mut ids = self.reserve_ids(revisions)?;
        for va in (start..end).step_by(PAGE) {
            let old = self.lookup(s, va).unwrap();
            let r = s.region(va).unwrap();
            if old.perm == perm {
                continue;
            }
            let e = Effect {
                revision: ids.take(),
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
        debug_assert_eq!(ids.last, ids.end);
        Ok(())
    }
    pub fn duplicate(&mut self, s: &Space) -> Result<Space> {
        self.authorize(s);
        if s.resident > self.available() {
            return Err(NO_MEMORY);
        }
        let slot = self.vacant_slot()?;
        let needed = Self::mapping_ids(s.resident)?
            .checked_add(SPACE_IDS)
            .ok_or(NO_MEMORY)?;
        let mut ids = self.reserve_ids(needed)?;
        let mut child = self.open_space(slot, &mut ids);
        self.activate(s);
        let mut page = [0u8; PAGE];
        for r in &s.regions {
            if r.base == EMPTY {
                continue;
            }
            for va in (r.base..r.base + REGION).step_by(PAGE) {
                let Some(e) = self.lookup(s, va) else {
                    continue;
                };
                if e.perm == Perm::None {
                    self.mmu.read_hidden(e, &mut page);
                } else {
                    self.mmu.read(va, &mut page);
                }
                self.install(&mut child, va, e.perm, &page, &mut ids);
            }
        }
        assert_eq!(s.resident, child.resident);
        debug_assert_eq!(ids.last, ids.end);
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
                if let Some(e) = self.effect(&s, va) {
                    let receipt = self.detach(&mut s, i, e);
                    self.recycle(receipt);
                }
                if s.regions[i].base == EMPTY {
                    break;
                }
            }
            assert_eq!(s.regions[i].base, EMPTY);
        }
        assert_eq!(s.resident, 0);
        let slot = &mut self.live[key.slot];
        *slot = authority::finish(*slot, key).expect("draining space authority");
    }

    #[cfg(not(keruba_x86))]
    pub fn executable(&self, s: &Space, addr: usize) -> bool {
        addr.is_multiple_of(4)
            && self
                .lookup(s, addr)
                .is_some_and(|e| e.perm == Perm::Execute)
    }
}
impl Memory {
    pub fn assert_drained(&self) {
        self.no_flights();
        assert!(self.live.iter().copied().all(authority::vacant));
        assert!(self.ledger.records().iter().copied().all(retirement::free));
        assert_eq!(self.available(), FRAMES);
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
    Memory::new(Mmu::default(), Box::leak(Box::new(Ledger::EMPTY)))
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
