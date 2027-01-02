//! Host-only backend. Model table contents and physical bytes independently
//! of the ledger. Never infer CPU, DMA or TLB guarantees from this model.
use super::{
    Effect, Perm, Registers, Slice,
    handoff::{CPUS, Ticket},
};
use keruba_linux::layout::PAGE;
use std::cell::Cell;
use std::collections::BTreeMap;

// Exercise the same packet transport on host threads as well as in QEMU.
#[path = "worker_cycle_tests.rs"]
mod cycle_tests;
#[allow(unsafe_code)]
#[path = "exchange.rs"]
mod exchange;

pub const SPACES: usize = super::ARM_TABLE_SLOTS;
pub const REGIONS: usize = 32;
pub const FRAMES: usize = 512;
pub(super) struct Withdrawal(Effect);
impl Withdrawal {
    pub(super) fn effect(&self) -> Effect {
        self.0
    }
}
type RootReadback = (Option<usize>, u64);
#[derive(Default)]
pub(super) struct Mmu {
    pub(super) pair_reads: std::cell::RefCell<std::collections::VecDeque<RootReadback>>,
    active: Option<usize>,
    pages: BTreeMap<usize, Box<[u8; PAGE]>>,
    roots: BTreeMap<(usize, usize), usize>,
    leaves: BTreeMap<(usize, usize), Effect>,
    aliases: BTreeMap<(usize, usize), super::shared::Entry>,
    pub(super) forged: Option<Effect>,
    pub(super) dirty: Option<usize>,
    pub(super) code_syncs: usize,
}
impl Mmu {
    #[cfg(feature = "server-root")]
    pub(super) fn same_text(&self, i: usize, bytes: &[u8]) -> bool {
        let page = &self.pages[&(FRAMES + super::shared::SLOTS + i)];
        page.starts_with(bytes) && page[bytes.len()..].iter().all(|&b| b == 0)
    }
    #[cfg(feature = "server-root")]
    pub(super) fn fill_text(&mut self, i: usize, bytes: &[u8]) {
        let index = super::shared::SLOTS + i;
        assert!(!self.aliases.values().any(|e| e.index() == index));
        let mut page = Box::new([0; PAGE]);
        page[..bytes.len()].copy_from_slice(bytes);
        assert!(self.pages.insert(FRAMES + index, page).is_none());
    }
    #[cfg(feature = "server-root")]
    pub(super) fn clear_text(&mut self, i: usize) {
        let index = super::shared::SLOTS + i;
        assert!(!self.aliases.values().any(|e| e.index() == index));
        self.pages.remove(&(FRAMES + index)).unwrap().fill(0);
    }

    pub(super) fn start_workers(&self, _: usize) {}
    pub(super) fn idle_table(&self) -> u64 {
        IDLE_ROOT
    }
    pub(super) fn observed_root(&self) -> RootReadback {
        self.pair_reads.borrow_mut().pop_front().unwrap_or_else(|| {
            (
                self.active,
                self.active.map_or(IDLE_ROOT, |slot| slot as u64),
            )
        })
    }
    pub(super) fn user_table(&self, slot: usize) -> u64 {
        assert!(!self.active(slot));
        slot as u64
    }
    pub(super) fn switch(&mut self, slot: Option<usize>) {
        self.active = slot
    }
    pub(super) fn active(&self, slot: usize) -> bool {
        self.active == Some(slot)
    }
    pub(super) fn attach(&mut self, slot: usize, r: usize, va: usize) {
        assert!(self.roots.insert((slot, r), va / super::REGION).is_none())
    }
    pub(super) fn detach(&mut self, slot: usize, r: usize, va: usize) {
        assert_eq!(self.roots.remove(&(slot, r)), Some(va / super::REGION));
        assert!(
            !self
                .leaves
                .keys()
                .any(|&(s, v)| s == slot && v / super::REGION == va / super::REGION)
        )
    }
    pub(super) fn verify_alias(&self, slot: usize, r: usize, va: usize, e: super::shared::Entry) {
        assert_eq!(self.roots.get(&(slot, r)), Some(&(va / super::REGION)));
        assert_eq!(self.aliases.get(&(slot, va)), Some(&e));
        assert!(!self.leaves.contains_key(&(slot, va)));
    }
    pub(super) fn add_alias(&mut self, slot: usize, r: usize, va: usize, e: super::shared::Entry) {
        assert!(self.aliases.insert((slot, va), e).is_none());
        self.verify_alias(slot, r, va, e)
    }
    pub(super) fn remove_alias(
        &mut self,
        slot: usize,
        r: usize,
        va: usize,
        e: super::shared::Entry,
    ) {
        self.verify_alias(slot, r, va, e);
        self.aliases.remove(&(slot, va)).unwrap();
    }
    pub(super) fn load_cache(&self, i: usize, out: &mut [u8; PAGE]) {
        out.copy_from_slice(self.pages[&(FRAMES + i)].as_ref())
    }
    pub(super) fn store_cache(&mut self, i: usize, offset: usize, bytes: &[u8]) {
        self.pages
            .entry(FRAMES + i)
            .or_insert_with(|| Box::new([0xba; PAGE]))[offset..offset + bytes.len()]
            .copy_from_slice(bytes)
    }
    pub(super) fn scrub_cache(&mut self, i: usize) {
        assert!(!self.aliases.values().any(|e| e.index() == i));
        self.pages.get_mut(&(FRAMES + i)).unwrap().fill(0)
    }
    pub(super) fn frame(&self, slot: usize, r: usize, va: usize) -> Option<usize> {
        assert_eq!(self.roots.get(&(slot, r)), Some(&(va / super::REGION)));
        self.leaves.get(&(slot, va)).map(|e| e.frame)
    }
    pub(super) fn verify(&self, e: Effect, r: usize) {
        assert_eq!(self.frame(e.space.slot, r, e.va), Some(e.frame));
        assert_eq!(self.leaves[&(e.space.slot, e.va)], e)
    }
    pub(super) fn initialize(&mut self, e: Effect, bytes: &[u8], clean: bool) {
        assert!(!self.leaves.values().any(|v| v.frame == e.frame));
        let page = self
            .pages
            .entry(e.frame)
            .or_insert_with(|| Box::new([0xba; PAGE]));
        if clean {
            assert_eq!(page.as_ref(), &[0; PAGE])
        } else {
            page.fill(0)
        }
        page[..bytes.len()].copy_from_slice(bytes)
    }
    pub(super) fn sync_code(&mut self) {
        self.code_syncs += 1;
    }
    pub(super) fn install(&mut self, e: Effect, r: usize) {
        assert!(self.leaves.insert((e.space.slot, e.va), e).is_none());
        self.verify(e, r)
    }
    pub(super) fn withdraw(&mut self, e: Effect, r: usize) -> Withdrawal {
        self.verify(e, r);
        self.leaves.remove(&(e.space.slot, e.va)).unwrap();
        Withdrawal(self.forged.take().unwrap_or(e))
    }
    pub(super) fn scrub(&mut self, w: Withdrawal) {
        assert!(!self.leaves.values().any(|e| e.frame == w.0.frame));
        let page = self.pages.get_mut(&w.0.frame).unwrap();
        if self.dirty != Some(w.0.frame) {
            page.fill(0)
        }
        assert!(page.iter().all(|b| *b == 0), "scrub readback");
    }
    pub(super) fn read_hidden(&mut self, e: Effect, out: &mut [u8; PAGE]) {
        assert_eq!(e.perm, Perm::None);
        out.copy_from_slice(self.pages[&e.frame].as_ref())
    }
    fn translate(&self, addr: usize) -> (usize, Perm, usize) {
        if let Some(entry) = self
            .aliases
            .get(&(self.active.unwrap(), addr & !(PAGE - 1)))
        {
            assert_ne!(entry.perm(), Perm::None);
            return (FRAMES + entry.index(), entry.perm(), addr % PAGE);
        }
        let e = self.leaves[&(self.active.unwrap(), addr & !(PAGE - 1))];
        assert_ne!(e.perm, Perm::None);
        (e.frame, e.perm, addr % PAGE)
    }
    pub(super) fn read(&self, mut addr: usize, mut out: &mut [u8]) {
        while !out.is_empty() {
            let (frame, perm, off) = self.translate(addr);
            let n = out.len().min(PAGE - off);
            assert_ne!(perm, Perm::None);
            out[..n].copy_from_slice(&self.pages[&frame][off..off + n]);
            out = &mut out[n..];
            addr += n;
        }
    }
    pub(super) fn write(&mut self, mut addr: usize, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let (frame, perm, off) = self.translate(addr);
            assert_eq!(perm, Perm::Write);
            let n = bytes.len().min(PAGE - off);
            self.pages.get_mut(&frame).unwrap()[off..off + n].copy_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            addr += n;
        }
    }
    pub(super) fn enter(&mut self, _: &mut Registers) -> bool {
        // The paired tests return a preloaded synchronous trap. The
        // worker can already be idle, but its reply must still be held.
        assert!(self.active.is_some());
        paired_reply();
        false
    }
}

const BASE_TIME: u64 = 1_000_000_000;
thread_local! {
    static CLOCK: Cell<Option<u64>> = const { Cell::new(None) };
}

// The ordinary host backend returns a fixed timestamp. These tests
// advance time only on the current test thread, including syscall time.
pub(crate) fn with_timed_pair(run: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CLOCK.set(None);
        }
    }
    assert!(CLOCK.get().is_none());
    let _reset = Reset;
    CLOCK.set(Some(BASE_TIME));
    run();
}

pub fn nanos() -> u64 {
    let Some(now) = CLOCK.get() else {
        return BASE_TIME;
    };
    CLOCK.set(Some(now + 100));
    now + 100
}
pub fn counter_hz() -> u64 {
    62_500_000
}
pub fn poweroff() -> ! {
    panic!("no poweroff on host")
}
pub struct Uart;
impl Uart {
    pub fn receive(&self) -> Option<u8> {
        None
    }
    pub fn transmit(&self, _: u8) {}
    pub fn sync(&self) {}
    pub fn write_args(&self, _: std::fmt::Arguments<'_>) {}
    pub fn write_line(&self, _: &str) {}
}
pub struct Tick {
    pub stops: usize,
}
impl Tick {
    pub fn stop(&mut self) {
        self.stops += 1;
    }
    pub fn arm_quantum(&mut self) {
        paired_reply();
    }
    pub fn idle(&mut self) {
        panic!("no timer on host")
    }
    pub fn wait_for_worker(&mut self) {
        panic!("no workers on host")
    }
    pub fn acknowledge(&mut self) {
        panic!("no GIC on host")
    }
}

// Exercise the real worker step and the mailbox on the host. Only
// transitions through page tables, timers and user mode are simulated.
use exchange::Work;
worker_cycle_source!(worker_data, worker_step);
const IDLE_ROOT: u64 = u64::MAX;
type Slot = exchange::Exchange<Packet>;

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Switch(u64),
    Arm,
    Enter,
    Ack,
    Stop,
    Publish,
}

struct Simulated {
    active: u64,
    block_switch_to: Option<u64>,
    stamps: [u64; 3],
    reads: usize,
    irq: bool,
    result: Option<Registers>,
    events: Vec<Event>,
}

impl Simulated {
    fn new() -> Self {
        // In timed tests CPU 0 samples at +100 and +200. The worker
        // runs for 150 ns with a 70 ns intersection.
        let stamps = match CLOCK.get() {
            Some(now) => [now + 20, now + 170, now + 180],
            None => [0; 3],
        };
        Self {
            active: IDLE_ROOT,
            block_switch_to: None,
            stamps,
            reads: 0,
            irq: false,
            result: None,
            events: Vec::new(),
        }
    }
}

struct Engine<'a>(&'a mut Simulated);

impl Engine<'_> {
    fn current(&self) -> u64 {
        self.0.active
    }
    fn switch(&mut self, table: u64) {
        self.0.events.push(Event::Switch(table));
        if self.0.block_switch_to != Some(table) {
            self.0.active = table;
        }
    }
    fn arm(&mut self) {
        self.0.events.push(Event::Arm);
    }
    fn now(&mut self) -> u64 {
        let i = self.0.reads;
        self.0.reads += 1;
        self.0.stamps[i]
    }
    fn enter(&mut self, regs: &mut Registers) -> bool {
        self.0.events.push(Event::Enter);
        if let Some(result) = self.0.result.take() {
            *regs = result;
        }
        self.0.irq
    }
    fn acknowledge(&mut self) {
        self.0.events.push(Event::Ack);
    }
    fn stop(&mut self) {
        self.0.events.push(Event::Stop);
    }
    fn reply(&mut self, work: Work<'_, Packet>) {
        self.0.events.push(Event::Publish);
        work.finish();
    }
}

thread_local! {
    static MAIL: [Slot; CPUS] = const { [const { Slot::new() }; CPUS] };
}
fn paired_reply() {
    MAIL.with(|m| assert_eq!(m.iter().filter(|slot| slot.returned()).count(), 1));
}
pub(super) fn healthy() {}
pub(super) fn await_trap(cpu: usize) {
    MAIL.with(|m| assert!(m[cpu].returned()));
}
pub(super) fn post(ticket: Ticket, table: u64, regs: Registers) {
    assert_eq!(table, ticket.slot as u64);
    MAIL.with(|m| {
        let slot = &m[ticket.cpu];
        assert!(slot.post(Packet {
            ticket,
            table,
            regs,
            slice: Slice::default()
        }));
        let mut simulated = Simulated::new();
        let work = slot.begin().unwrap();
        assert!(serve_packet(
            ticket.cpu,
            IDLE_ROOT,
            &mut Engine(&mut simulated),
            work
        ));
    });
}
pub(super) fn complete(cpu: usize) -> Option<(Ticket, Registers, Slice)> {
    let packet = MAIL.with(|m| m[cpu].collect())?;
    Some((packet.ticket, packet.regs, packet.slice))
}
pub(super) fn park(_: usize) {
    MAIL.with(|m| assert!(m.iter().all(Slot::empty)));
}
