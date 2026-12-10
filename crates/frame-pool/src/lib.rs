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
//! "leaf" is an `Option` and the "invalidate" is an assignment. The QEMU probe
//! in `kernel/m2b-frame-probe` performs the real stores under the same
//! decisions, and `docs/m2b-frame-pool.md` is the normative text. A `Grant`,
//! `Mapping`, `Receipt`, `ScrubPass` or `Scrub` value is plain data and confers
//! no authority: whoever holds the `Pool` decides. The crate proves nothing and
//! claims no hardware behaviour; `check.sh` is the whole evidence.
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

/// One of the two pool frames. `A` is the lower physical page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Frame {
    A,
    B,
}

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

/// One allocation lifetime of a frame. The allocation after a scrub is a new
/// incarnation; every old handle names the previous one and is refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Incarnation(pub u64);

/// One mapped revision of the scratch window. Every install is a new revision.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Revision(pub u64);

/// One lease on a frame. The grant built from it is the caller's scoped witness.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Lease(pub u64);

/// One reserved effect. The receipt binds it; nothing else may claim it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Effect(pub u64);

/// Address-space instance the window belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Space(pub u64);

/// The sole processing element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Pe(pub u8);

/// Scratch permissions. The provider never installs execute permission here and
/// never anything wider than read-write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Perms {
    ReadOnly,
    ReadWrite,
}

/// The caller's live frame-access grant, narrowed to one frame incarnation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Grant {
    pub frame: Frame,
    pub incarnation: Incarnation,
    pub lease: Lease,
}

/// One live mapping of the window. `effect` is the reservation it was published
/// under, and `revision` identifies this install among all installs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mapping {
    pub grant: Grant,
    pub effect: Effect,
    pub revision: Revision,
    pub va: u64,
    pub perms: Perms,
}

/// A reserved effect, before its single 64-bit leaf store is issued.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Request {
    pub effect: Effect,
    pub grant: Grant,
    pub revision: Revision,
    pub va: u64,
    pub perms: Perms,
}

/// How the leaf became invalid again. `Clear` withdraws a known-published
/// mapping; `ClearAfterUnknown` follows an install whose completion is unknown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Clear,
    ClearAfterUnknown,
}

/// Sealed withdrawal evidence returned by the provider. Plain data: constructing
/// one by hand is exactly the forged-receipt case the ledger must refuse.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Receipt {
    pub effect: Effect,
    pub grant: Grant,
    pub revision: Revision,
    pub va: u64,
    pub perms: Perms,
    pub space: Space,
    pub pe: Pe,
    pub op: Op,
}

/// Ledger acknowledgement of exactly one receipt.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Ack {
    pub receipt: Receipt,
}

/// The provider's reservation of the window for its own scrub mapping. It is
/// not a grant and it authorizes no caller access; it only records that the one
/// window and this frame are held by a scrub until `scrub_close`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ScrubPass {
    pub frame: Frame,
    pub incarnation: Incarnation,
    pub effect: Effect,
    pub initial: bool,
}

/// Single-use scrub completion, bound to one frame incarnation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Scrub {
    pub frame: Frame,
    pub incarnation: Incarnation,
    pub effect: Effect,
}

/// Why the pool refused a request. Closed on purpose: new behaviour needs a new
/// variant and a new test, and no caller may branch on a subset and treat the
/// rest as impossible. No priority is promised for multiply-wrong requests.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// The grant is not the frame's current live grant (revoked, replaced by a
    /// later allocation, or never issued).
    StaleGrant,
    /// The frame still holds a live lease, so its C4 cut has not happened.
    StillLeased,
    /// The frame already holds a live lease, so it cannot be handed out again.
    AlreadyLeased,
    /// The frame is held by an unknown or in-progress install.
    FrameBusy,
    /// The window already translates.
    LeafValid,
    /// Nothing was reserved for this publish, or nothing published (or
    /// uncertain) backs this withdraw.
    NoReservation,
    /// A different effect is reserved for this publish.
    WrongReservation,
    /// The window does not translate, so there is no mapping to use or withdraw.
    NotMapped,
    /// The window translates under a different mapping than the one supplied.
    WrongMapping,
    /// A write was requested through a read-only mapping.
    WrongPerms,
    /// The access is not an aligned word inside the page.
    WrongOffset,
    /// The mapping was not withdrawn, so the frame cannot be scrubbed.
    NotWithdrawn,
    /// The receipt was not acknowledged, so the frame is not reusable.
    NotAcknowledged,
    /// The receipt was already acknowledged once.
    DuplicateReceipt,
    /// No withdrawal is pending for this frame.
    UnknownReceipt,
    /// The evidence names another frame incarnation.
    WrongIncarnation,
    /// The evidence names another virtual address.
    WrongVa,
    /// The evidence names another address space.
    WrongSpace,
    /// The evidence names another processing element.
    WrongPe,
    /// The evidence names another mapping revision.
    WrongRevision,
    /// The evidence names another effect.
    WrongEffect,
    /// No scrub pass is open, or the supplied pass is not the open one.
    StalePass,
    /// The frame was never initialized through the scrub path. Defensive: a
    /// `Fresh` frame never holds a grant, so `reserve` is expected to refuse
    /// such a request as `StaleGrant` before this is reached.
    Uninitialized,
    /// The frame was already initialized (or is past initialization).
    AlreadyInitialized,
    /// The scrub completion does not match the frame's latest scrub.
    NotScrubbed,
    /// More than one frame could be handed out: the request is ambiguous.
    NotOnlyEligible,
    /// The frame's obligations were not met and it is permanently withdrawn;
    /// every entry point refuses it from then on.
    Quarantined,
    /// One action at a time: a reservation or pass already occupies the pool.
    Busy,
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
    Uncertain(Request),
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

struct Window {
    reservation: Option<Request>,
    leaf: Option<Mapping>,
    pass: Option<ScrubPass>,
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
            window: Window {
                reservation: None,
                leaf: None,
                pass: None,
            },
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
        self.window.leaf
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
    /// A frame whose withdrawal has not been acknowledged is not available for
    /// a replacement mapping (`docs/m2b-platform.md` section 3: a missing or
    /// ambiguous acknowledgement keeps both the window and the frame
    /// unavailable).
    pub fn reserve(&mut self, grant: Grant, perms: Perms) -> Result<Request, Refusal> {
        // The grant is checked before the window: a stale grant is refused as
        // such whatever the window is doing, so the refusal names the real
        // problem.
        let state = &mut self.frames[grant.frame.index()];
        if state.grant != Some(grant) {
            return Err(Refusal::StaleGrant);
        }
        if self.window.leaf.is_some() {
            return Err(Refusal::LeafValid);
        }
        if self.window.pass.is_some() || self.window.reservation.is_some() {
            return Err(Refusal::Busy);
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
            Phase::Uncertain(_) => return Err(Refusal::FrameBusy),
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
        self.next_effect += 1;
        self.next_revision += 1;
        state.phase = Phase::Reserved(request);
        self.window.reservation = Some(request);
        Ok(request)
    }

    /// Report that the reserved effect's single aligned 64-bit leaf store and
    /// its `DSB ISHST; ISB` completed. `request` is the reservation value; a
    /// forged one is refused.
    pub fn publish(&mut self, request: Request) -> Result<Mapping, Refusal> {
        match self.window.reservation {
            Some(reserved) if reserved == request => {}
            Some(_) => return Err(Refusal::WrongReservation),
            None => return Err(Refusal::NoReservation),
        }
        if self.window.leaf.is_some() {
            return Err(Refusal::LeafValid);
        }
        let state = &mut self.frames[request.grant.frame.index()];
        match state.phase {
            Phase::Reserved(reserved) if reserved == request => {}
            _ => return Err(Refusal::WrongReservation),
        }
        let mapping = Mapping {
            grant: request.grant,
            effect: request.effect,
            revision: request.revision,
            va: request.va,
            perms: request.perms,
        };
        state.phase = Phase::Mapped(mapping);
        self.window.reservation = None;
        self.window.leaf = Some(mapping);
        Ok(mapping)
    }

    /// The install store was issued but its completion is unknown. The effect,
    /// frame and window stay reserved: the only ways out are a matching
    /// `withdraw` (reported as `ClearAfterUnknown`) and then the normal scrub
    /// path, or `quarantine`.
    pub fn publish_uncertain(&mut self, request: Request) -> Result<(), Refusal> {
        match self.window.reservation {
            Some(reserved) if reserved == request => {}
            Some(_) => return Err(Refusal::WrongReservation),
            None => return Err(Refusal::NoReservation),
        }
        let state = &mut self.frames[request.grant.frame.index()];
        match state.phase {
            Phase::Reserved(reserved) if reserved == request => {}
            _ => return Err(Refusal::WrongReservation),
        }
        state.phase = Phase::Uncertain(request);
        self.window.reservation = None;
        Ok(())
    }

    /// Withdraw the current mapping (or resolve an uncertain install) with the
    /// provider's broad local invalidation, which the caller performs before
    /// this call. The frame and window stay retained.
    pub fn withdraw(&mut self) -> Result<Receipt, Refusal> {
        if self.window.pass.is_some() {
            return Err(Refusal::Busy);
        }
        let (mapping, op) = match self.window.leaf {
            Some(mapping) => {
                let state = &self.frames[mapping.grant.frame.index()];
                match state.phase {
                    Phase::Mapped(current) if current == mapping => (mapping, Op::Clear),
                    Phase::Mapped(_) => return Err(Refusal::WrongMapping),
                    _ => return Err(Refusal::NotMapped),
                }
            }
            None => match self.window.reservation {
                Some(_) => return Err(Refusal::NoReservation),
                None => match self.uncertain() {
                    Some(request) => (mapping_of(request), Op::ClearAfterUnknown),
                    None => return Err(Refusal::NotMapped),
                },
            },
        };
        let receipt = Receipt {
            effect: mapping.effect,
            grant: mapping.grant,
            revision: mapping.revision,
            va: mapping.va,
            perms: mapping.perms,
            space: self.space,
            pe: self.pe,
            op,
        };
        let state = &mut self.frames[mapping.grant.frame.index()];
        state.phase = Phase::Withdrawn;
        state.withdrawal = Some(receipt);
        state.acknowledged = false;
        self.window.leaf = None;
        self.window.reservation = None;
        Ok(receipt)
    }

    fn uncertain(&self) -> Option<Request> {
        for state in &self.frames {
            if let Phase::Uncertain(request) = state.phase {
                return Some(request);
            }
        }
        None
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
        state.acknowledged = true;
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
        if self.window.leaf.is_some() {
            return Err(Refusal::LeafValid);
        }
        if self.window.pass.is_some() || self.window.reservation.is_some() {
            return Err(Refusal::Busy);
        }
        let pass = ScrubPass {
            frame,
            incarnation: state.incarnation,
            effect: Effect(self.next_effect),
            initial: true,
        };
        self.next_effect += 1;
        self.window.pass = Some(pass);
        Ok(pass)
    }

    /// C6 side: open the provider's exclusive scrub of a retired frame. Requires
    /// every mapping withdrawn, the exact receipt acknowledged, the caller's cut
    /// (`revoke`) already made, and no reuse.
    pub fn scrub_open(&mut self, ack: Ack, frame: Frame) -> Result<ScrubPass, Refusal> {
        if self.window.leaf.is_some() {
            return Err(Refusal::NotWithdrawn);
        }
        if self.window.pass.is_some() || self.window.reservation.is_some() {
            return Err(Refusal::Busy);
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
        self.window.pass = Some(pass);
        Ok(pass)
    }

    /// Close the scrub pass after the caller has mapped the frame at the window,
    /// zeroed **all** `PAGE_BYTES` bytes, verified them, and retired that mapping
    /// with the same local invalidation sequence. Zeroes the modelled page to
    /// record the scrub in the model and returns the single-use completion
    /// bound to this frame incarnation. The real page's zero-and-verify is the
    /// caller's step; the model cannot observe it and does not pretend to.
    pub fn scrub_close(&mut self, pass: ScrubPass) -> Result<Scrub, Refusal> {
        match self.window.pass {
            Some(open) if open == pass => {}
            _ => return Err(Refusal::StalePass),
        }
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
        self.window.pass = None;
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
        let incarnation = Incarnation(state.incarnation.0 + 1);
        let grant = Grant {
            frame: completion.frame,
            incarnation,
            lease: Lease(self.next_lease),
        };
        self.next_lease += 1;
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
        if self.window.leaf != Some(mapping) {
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

fn mapping_of(request: Request) -> Mapping {
    Mapping {
        grant: request.grant,
        effect: request.effect,
        revision: request.revision,
        va: request.va,
        perms: request.perms,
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
mod tests;
