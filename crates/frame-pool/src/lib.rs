//! Host-checked frame lifecycle core for the M2b scratch provider.
//!
//! This crate models the part of `docs/m2b-platform.md` sections 3 and 4 that
//! lives above the architecture: the initial scrub that publishes a clean
//! frame, reserve, publish, report, withdraw, receipt acknowledgement, scrub
//! and the single finalization that hands a frame out again, for two pool
//! frames behind one scratch window. Every decision is a plain-value
//! transition, so the sequences the provider must refuse -- a duplicate
//! receipt, a receipt for another frame or mapping revision, a scrub before the
//! matching withdrawal, an allocation before the scrub, a use through a revoked
//! grant, a lease that outlives its cut -- are executable and testable on the
//! host.
//!
//! Nothing here touches hardware: the "page" contents are modelled bytes, the
//! leaf and pending effects share a single window state. The QEMU probe
//! in `kernel/m2b-frame-probe` performs the real stores under the same
//! decisions, and `docs/m2b-frame-pool.md` is the normative text. A `Grant`,
//! `Mapping`, `Receipt`, `ScrubPass` or `Scrub` value is plain data and confers
//! no authority: whoever holds the `Pool` decides. The window transition proof
//! is scoped in `verification/frame-window/README.md`. The hardware evidence
//! comes from the separate probe run by `check.sh`.
//!
//! # Where the hardware steps sit
//!
//! For a publish the caller reserves (this crate), issues the one aligned
//! 64-bit leaf store and its `DSB ISHST; ISB` (the architecture crate), and
//! reports (`publish`). For a withdrawal the caller issues the invalid store
//! and the `DSB ISHST; TLBI VMALLE1; DSB ISH; ISB` sequence, then `withdraw`, so
//! the receipt is never produced before the hardware effect. A scrub is
//! `initialize_open`/`scrub_open` (reserve the window for the provider's own
//! exclusive mapping), the caller's map/zero-every-byte/verify/retire, and
//! `scrub_close` (the single-use completion).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

/// One pool page in bytes. The provider scrubs all of it, never fewer.
pub const PAGE_BYTES: usize = 4096;

/// The one managed scratch virtual address (`docs/m2b-platform.md` section 3).
pub const WINDOW_VA: u64 = 0x5000_0000;
/// The two pinned pool pages, in the admitted bank.
pub const POOL_LO: u64 = 0x4400_0000;
/// First byte after the pool.
pub const POOL_HI: u64 = 0x4400_2000;
/// The pool holds exactly two frames.
pub const POOL_FRAMES: usize = 2;

// The proof crate attaches contracts to these same executable bodies.
// Production erases the contracts and needs no verifier dependency.
macro_rules! frame_data {
    ($($item:tt)*) => { $($item)* };
}

macro_rules! window_exec {
    ($(#[$attr:meta])* $vis:vis fn $name:ident ($($args:tt)*) -> ($result:ident : $ret:ty)
        [$($contracts:tt)*] $body:block) => {
        $(#[$attr])* $vis fn $name($($args)*) -> $ret $body
    };
}

mod identity;
mod window;
pub use identity::*;
pub(crate) use window::{Start, Window, WindowState};

impl Frame {
    /// Both frames, in physical order.
    pub fn all() -> [Frame; POOL_FRAMES] {
        [Frame::A, Frame::B]
    }

    /// Physical address of this frame. Distinct, page aligned, inside the bank.
    pub fn pa(self) -> u64 {
        match self {
            Frame::A => POOL_LO,
            Frame::B => POOL_LO + PAGE_BYTES as u64,
        }
    }

    fn index(self) -> usize {
        match self {
            Frame::A => 0,
            Frame::B => 1,
        }
    }
}

/// The frame lifecycle states. `FreeClean` is reachable only from a scrub
/// completion and `Scrubbed` only from a completed scrub, so a caller cannot
/// step around either.
enum Phase {
    /// Extent reserved at boot, never scrubbed. No grant exists.
    Fresh,
    /// Initialized, unleased and clean: the only state an allocation may enter.
    FreeClean,
    /// An effect is reserved for this frame and its leaf store is not issued.
    Reserved(Request),
    /// The window translates to this frame under `Mapping`.
    Mapped(Mapping),
    /// The leaf store was issued and its completion is unknown.
    Uncertain,
    /// The mapping is gone and its receipt has been produced. The receipt, not
    /// this state, carries the mapping identity.
    Withdrawn,
    /// The full-page scrub completed.
    Scrubbed(Scrub),
    /// Permanent, no exit.
    Quarantined,
}

struct FrameState {
    incarnation: Incarnation,
    phase: Phase,
    grant: Option<Grant>,
    withdrawal: Option<Receipt>,
    acknowledged: bool,
}

/// The provider-side core: two frames, one window, one space, one PE.
pub struct Pool {
    space: Space,
    pe: Pe,
    next_lease: u64,
    next_effect: u64,
    next_revision: u64,
    frames: [FrameState; POOL_FRAMES],
    window: Window,
    pages: [[u8; PAGE_BYTES]; POOL_FRAMES],
}

impl Pool {
    /// A fresh pool: both extents reserved at boot, never scrubbed, no grant, no
    /// window use and no receipts. This is exactly what activation leaves; a
    /// frame becomes available only through `initialize_open`/`scrub_close`/
    /// `allocate`.
    pub fn new(space: Space, pe: Pe) -> Pool {
        let frames = [Frame::A, Frame::B].map(|_frame| FrameState {
            incarnation: Incarnation(1),
            phase: Phase::Fresh,
            grant: None,
            withdrawal: None,
            acknowledged: false,
        });
        Pool {
            space,
            pe,
            next_lease: 1,
            next_effect: 1,
            next_revision: 1,
            frames,
            window: window::empty(),
            pages: [[0; PAGE_BYTES]; POOL_FRAMES],
        }
    }

    pub fn space(&self) -> Space {
        self.space
    }

    pub fn pe(&self) -> Pe {
        self.pe
    }

    /// The live grant for a frame, if the caller still holds one.
    pub fn grant(&self, frame: Frame) -> Option<Grant> {
        self.frames[frame.index()].grant
    }

    /// The mapping the window currently translates through, if any. This is the
    /// ledger's view; a real provider checks the published leaf's output PA
    /// against it on every install.
    pub fn window_translates(&self) -> Option<Mapping> {
        match window::state(self.window) {
            WindowState::Published(mapping) => Some(mapping),
            _ => None,
        }
    }

    /// Revoke a grant: the caller's C4 cut. It alone never frees storage, and a
    /// revoked grant is refused by every later use and by every evidence check.
    pub fn revoke(&mut self, grant: Grant) -> Result<(), Refusal> {
        let state = &mut self.frames[grant.frame.index()];
        if state.grant != Some(grant) {
            return Err(Refusal::StaleGrant);
        }
        state.grant = None;
        Ok(())
    }

    /// Reserve one effect for the frame named by a live grant. This must happen
    /// before the first potentially visible leaf store.
    ///
    /// The shared window must be free of unresolved effects. An uncertain
    /// install or an unacknowledged withdrawal keeps both the window and its
    /// frame unavailable.
    pub fn reserve(&mut self, grant: Grant, perms: Perms) -> Result<Request, Refusal> {
        // The grant is checked before the window: a stale grant is refused as
        // such whatever the window is doing, so the refusal names the real
        // problem.
        let state = &mut self.frames[grant.frame.index()];
        if state.grant != Some(grant) {
            return Err(Refusal::StaleGrant);
        }
        match window::state(self.window) {
            WindowState::Published(_) => return Err(Refusal::LeafValid),
            WindowState::Reserved(_) | WindowState::Scrubbing(_) => return Err(Refusal::Busy),
            _ => {}
        }
        match state.phase {
            // Unreachable through the public API: a `Fresh` frame never holds
            // a grant, so the `StaleGrant` check above refuses first. Kept as
            // the precise refusal should that invariant ever change.
            Phase::Fresh => return Err(Refusal::Uninitialized),
            Phase::FreeClean | Phase::Withdrawn => {
                if state.withdrawal.is_some() && !state.acknowledged {
                    return Err(Refusal::NotAcknowledged);
                }
            }
            Phase::Reserved(_) => return Err(Refusal::Busy),
            Phase::Mapped(_) => return Err(Refusal::LeafValid),
            Phase::Uncertain => return Err(Refusal::FrameBusy),
            Phase::Scrubbed(_) => return Err(Refusal::FrameBusy),
            Phase::Quarantined => return Err(Refusal::Quarantined),
        }
        let request = Request {
            effect: Effect(self.next_effect),
            grant,
            revision: Revision(self.next_revision),
            va: WINDOW_VA,
            perms,
        };
        let next_window = window::enter(self.window, Start::Reserve(request))?;
        let next_effect = window::advance_identity(self.next_effect)?;
        let next_revision = window::advance_identity(self.next_revision)?;
        state.phase = Phase::Reserved(request);
        self.next_effect = next_effect;
        self.next_revision = next_revision;
        self.window = next_window;
        Ok(request)
    }

    /// Report that the reserved effect's single aligned 64-bit leaf store and
    /// its `DSB ISHST; ISB` completed. `request` is the reservation value; a
    /// forged one is refused.
    pub fn publish(&mut self, request: Request) -> Result<Mapping, Refusal> {
        let (next_window, mapping) = window::publish(self.window, request, true)?;
        let state = &mut self.frames[request.grant.frame.index()];
        match state.phase {
            Phase::Reserved(reserved) if reserved == request => {}
            _ => return Err(Refusal::WrongReservation),
        }
        state.phase = Phase::Mapped(mapping);
        self.window = next_window;
        Ok(mapping)
    }

    /// The install store was issued but its completion is unknown. The effect,
    /// frame and window stay reserved until a matching `withdraw` (reported
    /// as `ClearAfterUnknown`) is acknowledged. Quarantine leaves the
    /// unresolved window occupied.
    pub fn publish_uncertain(&mut self, request: Request) -> Result<(), Refusal> {
        let (next_window, _) = window::publish(self.window, request, false)?;
        let state = &mut self.frames[request.grant.frame.index()];
        match state.phase {
            Phase::Reserved(reserved) if reserved == request => {}
            _ => return Err(Refusal::WrongReservation),
        }
        state.phase = Phase::Uncertain;
        self.window = next_window;
        Ok(())
    }

    /// Withdraw the current mapping (or resolve an uncertain install) with the
    /// provider's broad local invalidation, which the caller performs before
    /// this call. The frame and window stay retained.
    pub fn withdraw(&mut self) -> Result<Receipt, Refusal> {
        let (next_window, receipt) = window::withdraw(self.window, self.space, self.pe)?;
        let state = &mut self.frames[receipt.grant.frame.index()];
        match (window::state(self.window), &state.phase) {
            (WindowState::Published(mapping), Phase::Mapped(current)) if mapping == *current => {}
            (WindowState::Published(_), Phase::Mapped(_)) => return Err(Refusal::WrongMapping),
            (WindowState::Uncertain(_), Phase::Uncertain) => {}
            _ => return Err(Refusal::NotMapped),
        }
        state.phase = Phase::Withdrawn;
        state.withdrawal = Some(receipt);
        state.acknowledged = false;
        self.window = next_window;
        Ok(receipt)
    }

    /// Ledger side: validate the receipt against the fenced effect and record it
    /// exactly once. Anything that is not the exact receipt -- another frame,
    /// incarnation, lease, revision, address, permission, space, PE, operation
    /// or effect -- is refused. A quarantined frame refuses every receipt as
    /// `Quarantined`: its retained withdrawal is evidence of an abandoned
    /// frame, not something the ledger may still complete.
    pub fn acknowledge(&mut self, receipt: Receipt) -> Result<Ack, Refusal> {
        let frame = receipt.grant.frame;
        let state = &mut self.frames[frame.index()];
        // The terminal phase outranks the retained receipt. Without this guard
        // `quarantine` would leave an unacknowledged withdrawal that this
        // method still accepted, so evidence would leave `Quarantined`.
        if matches!(state.phase, Phase::Quarantined) {
            return Err(Refusal::Quarantined);
        }
        let expected = match state.withdrawal {
            Some(expected) => expected,
            None => return Err(Refusal::UnknownReceipt),
        };
        if receipt.effect != expected.effect {
            return Err(Refusal::WrongEffect);
        }
        if receipt.grant.incarnation != expected.grant.incarnation {
            return Err(Refusal::WrongIncarnation);
        }
        if receipt.grant.lease != expected.grant.lease {
            return Err(Refusal::StaleGrant);
        }
        if receipt.revision != expected.revision {
            return Err(Refusal::WrongRevision);
        }
        if receipt.va != expected.va {
            return Err(Refusal::WrongVa);
        }
        if receipt.perms != expected.perms {
            return Err(Refusal::WrongPerms);
        }
        if receipt.space != expected.space {
            return Err(Refusal::WrongSpace);
        }
        if receipt.pe != expected.pe {
            return Err(Refusal::WrongPe);
        }
        if receipt.op != expected.op {
            return Err(Refusal::WrongMapping);
        }
        if state.acknowledged {
            return Err(Refusal::DuplicateReceipt);
        }
        let next_window = window::acknowledge(self.window, receipt)?;
        state.acknowledged = true;
        self.window = next_window;
        Ok(Ack { receipt: expected })
    }

    /// C6 side: open the provider's exclusive scrub of a never-initialized pool
    /// frame (`docs/m2b-platform.md` section 3: this applies to initial pool
    /// pages too). There is no prior mapping or receipt; the frame must still be
    /// reserved and unscrubbed, and the window free.
    pub fn initialize_open(&mut self, frame: Frame) -> Result<ScrubPass, Refusal> {
        // The frame's own state is checked before the window: initializing a
        // frame that is already past initialization is refused as such even
        // while the window translates.
        let state = &mut self.frames[frame.index()];
        match state.phase {
            Phase::Fresh => {}
            Phase::Quarantined => return Err(Refusal::Quarantined),
            Phase::Scrubbed(_) => return Err(Refusal::Busy),
            _ => return Err(Refusal::AlreadyInitialized),
        }
        let pass = ScrubPass {
            frame,
            incarnation: state.incarnation,
            effect: Effect(self.next_effect),
            initial: true,
        };
        let next_window = window::enter(self.window, Start::Scrub(pass))?;
        self.next_effect = window::advance_identity(self.next_effect)?;
        self.window = next_window;
        Ok(pass)
    }

    /// C6 side: open the provider's exclusive scrub of a retired frame. Requires
    /// every mapping withdrawn, the exact receipt acknowledged, the caller's cut
    /// (`revoke`) already made, and no reuse.
    pub fn scrub_open(&mut self, ack: Ack, frame: Frame) -> Result<ScrubPass, Refusal> {
        match window::state(self.window) {
            WindowState::Published(_) => return Err(Refusal::NotWithdrawn),
            WindowState::Reserved(_) | WindowState::Scrubbing(_) => return Err(Refusal::Busy),
            _ => {}
        }
        let state = &mut self.frames[frame.index()];
        let receipt = match state.withdrawal {
            Some(receipt) => receipt,
            None => return Err(Refusal::NotWithdrawn),
        };
        if ack.receipt != receipt {
            if ack.receipt.effect != receipt.effect {
                return Err(Refusal::WrongEffect);
            }
            return Err(Refusal::NotAcknowledged);
        }
        if !state.acknowledged {
            return Err(Refusal::NotAcknowledged);
        }
        match state.phase {
            Phase::Withdrawn => {}
            Phase::Quarantined => return Err(Refusal::Quarantined),
            _ => return Err(Refusal::NotWithdrawn),
        }
        if state.grant.is_some() {
            return Err(Refusal::StillLeased);
        }
        let pass = ScrubPass {
            frame,
            incarnation: state.incarnation,
            effect: receipt.effect,
            initial: false,
        };
        self.window = window::enter(self.window, Start::Scrub(pass))?;
        Ok(pass)
    }

    /// Close the scrub pass after the caller has mapped the frame at the window,
    /// zeroed **all** `PAGE_BYTES` bytes, verified them, and retired that mapping
    /// with the same local invalidation sequence. Zeroes the modelled page to
    /// record the scrub in the model and returns the single-use completion
    /// bound to this frame incarnation. The real page's zero-and-verify is the
    /// caller's step; the model cannot observe it and does not pretend to.
    pub fn scrub_close(&mut self, pass: ScrubPass) -> Result<Scrub, Refusal> {
        let next_window = window::scrub_close(self.window, pass)?;
        let state = &mut self.frames[pass.frame.index()];
        // No allocation can run while a pass holds the window, so this guard
        // only defends the invariant that a completion binds the incarnation the
        // pass was opened on.
        if state.incarnation != pass.incarnation {
            return Err(Refusal::WrongIncarnation);
        }
        match state.phase {
            Phase::Fresh if pass.initial => {}
            Phase::Withdrawn if !pass.initial => {}
            Phase::Quarantined => return Err(Refusal::Quarantined),
            _ => return Err(Refusal::NotWithdrawn),
        }
        scrub_page(&mut self.pages[pass.frame.index()]);
        let completion = Scrub {
            frame: pass.frame,
            incarnation: state.incarnation,
            effect: pass.effect,
        };
        state.phase = Phase::Scrubbed(completion);
        state.withdrawal = None;
        state.acknowledged = false;
        self.window = next_window;
        Ok(completion)
    }

    /// Private finalization and allocation: publish the clean frame with a fresh
    /// incarnation and lease. Refuses a completion that is not the frame's
    /// latest scrub and refuses when another frame is also clean and unleased, so
    /// the caller's "only eligible page" claim is checked here, not asserted.
    pub fn allocate(&mut self, completion: Scrub) -> Result<Grant, Refusal> {
        let state = &mut self.frames[completion.frame.index()];
        match state.phase {
            Phase::Scrubbed(current) if current == completion => {}
            Phase::Scrubbed(_) => return Err(Refusal::WrongEffect),
            Phase::FreeClean => return Err(Refusal::AlreadyLeased),
            Phase::Quarantined => return Err(Refusal::Quarantined),
            _ => return Err(Refusal::NotScrubbed),
        }
        if state.grant.is_some() {
            return Err(Refusal::AlreadyLeased);
        }
        for other in Frame::all() {
            if other == completion.frame {
                continue;
            }
            let other_state = &self.frames[other.index()];
            if matches!(other_state.phase, Phase::FreeClean) && other_state.grant.is_none() {
                return Err(Refusal::NotOnlyEligible);
            }
        }
        let state = &mut self.frames[completion.frame.index()];
        let incarnation = Incarnation(window::advance_identity(state.incarnation.0)?);
        let next_lease = window::advance_identity(self.next_lease)?;
        let grant = Grant {
            frame: completion.frame,
            incarnation,
            lease: Lease(self.next_lease),
        };
        self.next_lease = next_lease;
        state.incarnation = incarnation;
        state.grant = Some(grant);
        state.phase = Phase::FreeClean;
        Ok(grant)
    }

    /// Quarantine a frame whose obligations cannot be retained. Permanent; the
    /// frame never becomes clean, allocatable or scrubbable again.
    pub fn quarantine(&mut self, frame: Frame) -> Result<(), Refusal> {
        let state = &mut self.frames[frame.index()];
        if matches!(state.phase, Phase::Quarantined) {
            return Err(Refusal::Quarantined);
        }
        state.phase = Phase::Quarantined;
        state.grant = None;
        Ok(())
    }

    /// Read one naturally aligned 64-bit word through a live mapping.
    pub fn read_word(&self, mapping: Mapping, offset: usize) -> Result<u64, Refusal> {
        if offset & 7 != 0 {
            return Err(Refusal::WrongOffset);
        }
        self.check_access(mapping, offset, 8, false)?;
        let page = &self.pages[mapping.grant.frame.index()];
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&page[offset..offset + 8]);
        Ok(u64::from_le_bytes(bytes))
    }

    /// Fill the whole mapped page with one byte through a live read-write
    /// mapping. A read-only mapping refuses.
    pub fn fill_page(&mut self, mapping: Mapping, byte: u8) -> Result<(), Refusal> {
        self.check_access(mapping, 0, PAGE_BYTES, true)?;
        self.pages[mapping.grant.frame.index()].fill(byte);
        Ok(())
    }

    /// Write one aligned word through a live read-write mapping.
    pub fn write_word(
        &mut self,
        mapping: Mapping,
        offset: usize,
        value: u64,
    ) -> Result<(), Refusal> {
        if offset & 7 != 0 {
            return Err(Refusal::WrongOffset);
        }
        self.check_access(mapping, offset, 8, true)?;
        self.pages[mapping.grant.frame.index()][offset..offset + 8]
            .copy_from_slice(&value.to_le_bytes());
        Ok(())
    }

    /// The modelled bytes, for the host tests' value oracle.
    pub fn page(&self, frame: Frame) -> &[u8; PAGE_BYTES] {
        &self.pages[frame.index()]
    }

    fn check_access(
        &self,
        mapping: Mapping,
        offset: usize,
        len: usize,
        write: bool,
    ) -> Result<(), Refusal> {
        if offset.checked_add(len).is_none_or(|end| end > PAGE_BYTES) {
            return Err(Refusal::WrongOffset);
        }
        if self.window_translates() != Some(mapping) {
            return Err(Refusal::NotMapped);
        }
        let state = &self.frames[mapping.grant.frame.index()];
        if state.grant != Some(mapping.grant) {
            return Err(Refusal::StaleGrant);
        }
        match state.phase {
            Phase::Mapped(current) if current == mapping => {}
            Phase::Mapped(_) => return Err(Refusal::WrongMapping),
            _ => return Err(Refusal::NotMapped),
        }
        if write && mapping.perms != Perms::ReadWrite {
            return Err(Refusal::WrongPerms);
        }
        Ok(())
    }
}

fn scrub_page(page: &mut [u8; PAGE_BYTES]) {
    let mut index = 0;
    while index < PAGE_BYTES {
        page[index] = 0;
        index += 1;
    }
}

#[cfg(test)]
mod identity_tests;

#[cfg(test)]
mod tests;
