// These plain-data types are shared with the executable window proof.
frame_data! {
/// One of the two pool frames. `A` is the lower physical page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Frame {
    A,
    B,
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
    /// The window is held by a reservation, uncertain install or scrub pass.
    Busy,
    /// An identity counter reached its limit. No new identity was issued.
    IdExhausted,
}
}
