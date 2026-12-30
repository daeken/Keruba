//! Host-only backend. Model table contents and physical bytes independently
//! of the ledger. Never infer CPU, DMA or TLB guarantees from this model.
use super::{
    Effect, Perm, Registers, Slice,
    handoff::{CPUS, Ticket},
};
use keruba_linux::layout::PAGE;
use std::collections::BTreeMap;

pub const SPACES: usize = 24;
pub const REGIONS: usize = 32;
pub const FRAMES: usize = 512;
pub(super) struct Withdrawal(Effect);
impl Withdrawal {
    pub(super) fn effect(&self) -> Effect {
        self.0
    }
}
#[derive(Default)]
pub(super) struct Mmu {
    active: Option<usize>,
    pages: BTreeMap<usize, Box<[u8; PAGE]>>,
    roots: BTreeMap<(usize, usize), usize>,
    leaves: BTreeMap<(usize, usize), Effect>,
    pub(super) forged: Option<Effect>,
    pub(super) dirty: Option<usize>,
}
impl Mmu {
    pub(super) fn start_workers(&self, _: usize) {}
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
    fn translate(&self, addr: usize) -> (Effect, usize) {
        let e = self.leaves[&(self.active.unwrap(), addr & !(PAGE - 1))];
        assert_ne!(e.perm, Perm::None);
        (e, addr % PAGE)
    }
    pub(super) fn read(&self, mut addr: usize, mut out: &mut [u8]) {
        while !out.is_empty() {
            let (e, off) = self.translate(addr);
            let n = out.len().min(PAGE - off);
            out[..n].copy_from_slice(&self.pages[&e.frame][off..off + n]);
            out = &mut out[n..];
            addr += n;
        }
    }
    pub(super) fn write(&mut self, mut addr: usize, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let (e, off) = self.translate(addr);
            assert_eq!(e.perm, Perm::Write);
            let n = bytes.len().min(PAGE - off);
            self.pages.get_mut(&e.frame).unwrap()[off..off + n].copy_from_slice(&bytes[..n]);
            bytes = &bytes[n..];
            addr += n;
        }
    }
    pub(super) fn enter(&mut self, _: &mut Registers) -> bool {
        panic!("no EL0 on host")
    }
}

pub fn nanos() -> u64 {
    1_000_000_000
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
pub struct Tick;
impl Tick {
    pub fn arm_quantum(&mut self) {
        panic!("no timer on host")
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

// One synchronous stand-in per test thread. Registers and source CPU round
// trip, but all completion and ownership decisions remain in the real code.
type Slot = Option<(Ticket, Registers)>;
thread_local! {
    static MAIL: std::cell::RefCell<[Slot; CPUS]> = const {
        std::cell::RefCell::new([None; CPUS])
    };
}
pub(super) fn healthy() {}
pub(super) fn await_trap(cpu: usize) {
    MAIL.with_borrow(|m| assert!(m[cpu].is_some()));
}
pub(super) fn post(ticket: Ticket, table: u64, regs: Registers) {
    assert_eq!(table, ticket.slot as u64);
    MAIL.with_borrow_mut(|m| assert!(m[ticket.cpu].replace((ticket, regs)).is_none()));
}
pub(super) fn complete(cpu: usize) -> Option<(Ticket, Registers, Slice)> {
    let (ticket, regs) = MAIL.with_borrow_mut(|m| m[cpu].take())?;
    Some((ticket, regs, Slice::default()))
}
pub(super) fn park(_: usize) {
    MAIL.with_borrow(|m| assert!(m.iter().all(Option::is_none)));
}
