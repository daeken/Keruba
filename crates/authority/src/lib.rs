#![no_std]
//! Keruba M2a authority model: C1 bootstrap, C2 authenticated entry, C3 grants.
//!
//! This module is the executable Verus model for the first host-testable M2a
//! authority slice. It is deliberately a single implementation: the functions
//! verified by Verus are the functions the host tests run. It is `no_std` and
//! uses fixed arrays rather than allocation so the same source can be compiled
//! for the kernel once C1 wires the entry path.
//!
//! Scope of this slice:
//!
//! * one fixed synthetic manifest, consumed by a private one-time
//!   `BootstrapToken`;
//! * two fixed fixture domains (`Root`, `Service`) and one synthetic object;
//! * one bounded grant lineage: a root grant, same-domain attenuation, and one
//!   bootstrap-preauthorized cross-domain delegation;
//! * typed opaque handles with an opaque instance id, explicit rights and a
//!   closed effect set;
//! * denial of cross-domain replay, foreign-instance selectors, stale
//!   selectors, rights/scope amplification and missing capacity;
//! * a bounded serialized revoke: one admission cut that fences the target's
//!   exact lineage, one retained synthetic effect, and exact retirement of the
//!   fenced storage (see `docs/authority-revoke.md`).
//!
//! Not in this slice: address spaces, frames, translations, device effects, a
//! scheduler, slot reuse beyond the fixed tables, or any hardware claim. See
//! `docs/authority-slice.md` for the evidence and trust inventory.

use vstd::prelude::*;

// ---------------------------------------------------------------------------
// Host-only instance-id seam (outside the verified scope)
// ---------------------------------------------------------------------------

/// The one unverified seam in this fixture: allocation of dispatcher instance
/// ids. It is plain host Rust, outside the `verus!` block, so Verus never looks
/// at it and nothing it returns can discharge a proof obligation. The verified
/// entry that consumes an id is `boot_with_instance`, which takes the id as a
/// parameter and proves only that the booted core records exactly that id; no
/// verified claim depends on allocated ids being unique.
///
/// The counter is private to this module, process-wide and monotonic: a value
/// is handed out once and never reused. At `u64::MAX` it stops and reports
/// exhaustion rather than wrapping, so the host bootstrap fails closed with
/// `BootError::Exhausted`. Uniqueness within one process is a runtime property
/// of this atomic, demonstrated by the host tests; it is not a proved property
/// and it is not a kernel primitive. An image boots once, and the C1 entry will
/// supply the boot-unique id at integration.
mod host_issuer {
    use core::sync::atomic::{AtomicU64, Ordering};

    /// The process-wide id source. Private: nothing outside this crate -- and
    /// nothing outside this module's two functions -- can read or choose an id,
    /// so the public surface offers no caller-supplied value.
    static NEXT: AtomicU64 = AtomicU64::new(super::FIRST_INSTANCE_ID);

    /// Take the next id from the shared process counter.
    pub fn allocate() -> Option<u64> {
        allocate_from(&NEXT)
    }

    /// The allocation rule, factored out so a host test can point it at a local
    /// counter near `u64::MAX`. The only mutation is a checked atomic update:
    /// the value advances if and only if it is below the ceiling, so it never
    /// wraps.
    pub fn allocate_from(next: &AtomicU64) -> Option<u64> {
        loop {
            match next.try_update(Ordering::Relaxed, Ordering::Relaxed, |seen| {
                if seen == u64::MAX { None } else { Some(seen + 1) }
            }) {
                Ok(previous) => return Some(previous),
                // The update was refused. At the ceiling that is exhaustion;
                // otherwise another allocator advanced the counter first, so
                // re-read and decide again.
                Err(current) => {
                    if current == u64::MAX {
                        return None;
                    }
                }
            }
        }
    }
}

verus! {

// ---------------------------------------------------------------------------
// Finite capacity
// ---------------------------------------------------------------------------

/// Grant slots per fixture domain. The table is one five-entry array: `Root`
/// owns locals `0..3` (global indices `0..3`) and `Service` owns locals `0..2`
/// (global indices `3..5`). Both ranges are half-open: a local is addressable
/// only below its own domain's capacity.
pub const ROOT_CAPACITY: usize = 3;
pub const SERVICE_CAPACITY: usize = 2;
pub const TOTAL_SLOTS: usize = ROOT_CAPACITY + SERVICE_CAPACITY;

/// Global index of a domain's local slot `0`. `Root` owns `0..3` and `Service`
/// owns `3..5`, so a local index is always interpreted in its holder's
/// namespace rather than as a raw table index.
pub open spec fn base(d: DomainId) -> int {
    if d.bits == DomainId::ROOT.bits { 0 } else { ROOT_CAPACITY as int }
}

fn base_exec(d: DomainId) -> (r: usize)
    ensures r as int == base(d)
{
    if d.bits == DomainId::ROOT.bits { 0 } else { ROOT_CAPACITY }
}

/// Usable local slots in one domain incarnation's namespace.
pub open spec fn domain_capacity(d: DomainId) -> int {
    if d.bits == DomainId::ROOT.bits { ROOT_CAPACITY as int } else { SERVICE_CAPACITY as int }
}

fn domain_capacity_exec(d: DomainId) -> (r: usize)
    ensures r as int == domain_capacity(d)
{
    if d.bits == DomainId::ROOT.bits { ROOT_CAPACITY } else { SERVICE_CAPACITY }
}

/// The one slot reserved for an accepted delegation into `Service`. The other
/// `Service` slot is a bootstrap reservation, so a second delegation cannot
/// commit even if the permit were reusable.
pub const DELEGATION_DESTINATION: usize = 0;
pub const SERVICE_RESERVED_LOCAL: usize = 1;

/// A fresh grant serial is allocated from this monotonic counter. Serial `1` is
/// the bootstrap root; `0` is never a live grant.
const FIRST_ROOT_SERIAL: u64 = 1;
const FIRST_FREE_SERIAL: u64 = FIRST_ROOT_SERIAL + 1;

const BOOT_ID: u64 = 1;
const CORE_CLASS: u8 = 0;
/// The first id the host issuer hands out; also the fixed id the non-vacuity
/// witness boots with, so the witness stays deterministic.
const FIRST_INSTANCE_ID: u64 = 1;

// ---------------------------------------------------------------------------
// Identities and rights
// ---------------------------------------------------------------------------

/// A fixture principal id. The value is an untrusted selector until the
/// dispatcher resolves it against the fixed domain table. It is deliberately a
/// plain value type, not an authority token.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DomainId {
    pub bits: u8,
}

impl DomainId {
    pub const ROOT: DomainId = DomainId { bits: 0 };
    pub const SERVICE: DomainId = DomainId { bits: 1 };
}

/// The concrete dispatcher instance that issued a handle, context or grant key.
/// The fixed manifest gives every incarnation the same domains, object and
/// serial numbering, so without this a selector from one incarnation would
/// resolve in another. The value is an identity, not authority: it has no
/// public constructor and is never a credential on its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InstanceId {
    bits: u64,
}

/// Instance equality, compared field by field. Like `same_domain`, this keeps
/// the specification predicate and the executable check provably linked.
spec fn same_instance(a: InstanceId, b: InstanceId) -> bool {
    a.bits == b.bits
}

fn is_same_instance(a: InstanceId, b: InstanceId) -> (r: bool)
    ensures r == same_instance(a, b)
{
    a.bits == b.bits
}

/// A domain incarnation. Handles and grants name the incarnation, not only the
/// id, so a future re-created principal does not inherit old selectors.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DomainKey {
    pub id: DomainId,
    pub inc: u64,
}

/// A synthetic object incarnation. The slice has no frames; this is the
/// authority target.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ObjectKey {
    pub id: u8,
    pub inc: u64,
}

/// Explicit use/derive/revoke rights. `Revoke` authorizes no data access: it is
/// checked only by `BeginRevoke`, so a revoker needs `Revoke` and the ordinary
/// derivation rules still need `Use` and `Derive`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rights {
    pub may_use: bool,
    pub may_derive: bool,
    pub may_revoke: bool,
}

impl Rights {
    pub const USE_ONLY: Rights = Rights { may_use: true, may_derive: false, may_revoke: false };
    pub const USE_AND_DERIVE: Rights = Rights { may_use: true, may_derive: true, may_revoke: false };
    /// The bootstrap root's rights. Only the fixed manifest installs `Revoke`;
    /// an attenuation can keep it only if its live parent already had it.
    pub const USE_DERIVE_AND_REVOKE: Rights =
        Rights { may_use: true, may_derive: true, may_revoke: true };

    pub open spec fn subset_of(self, other: Rights) -> bool {
        &&& (!self.may_use || other.may_use)
        &&& (!self.may_derive || other.may_derive)
        &&& (!self.may_revoke || other.may_revoke)
    }

    pub open spec fn same(self, other: Rights) -> bool {
        &&& self.may_use == other.may_use
        &&& self.may_derive == other.may_derive
        &&& self.may_revoke == other.may_revoke
    }

    fn is_subset_of(self, other: Rights) -> (r: bool)
        ensures r == self.subset_of(other)
    {
        (!self.may_use || other.may_use)
            && (!self.may_derive || other.may_derive)
            && (!self.may_revoke || other.may_revoke)
    }
}

/// Explicit effect scope. Attenuation and delegation may narrow this set but
/// never widen it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub read: bool,
    pub write: bool,
}

impl Scope {
    pub const READ_ONLY: Scope = Scope { read: true, write: false };
    pub const READ_WRITE: Scope = Scope { read: true, write: true };

    pub open spec fn subset_of(self, other: Scope) -> bool {
        (!self.read || other.read) && (!self.write || other.write)
    }

    pub open spec fn same(self, other: Scope) -> bool {
        self.read == other.read && self.write == other.write
    }

    /// Only the two admitted effects exist, so there is no default arm: an
    /// effect the scope does not name cannot be admitted.
    pub open spec fn allows(self, effect: Effect) -> bool {
        match effect {
            Effect::Read => self.read,
            Effect::Write => self.write,
        }
    }

    fn is_subset_of(self, other: Scope) -> (r: bool)
        ensures r == self.subset_of(other)
    {
        (!self.read || other.read) && (!self.write || other.write)
    }

    fn allows_effect(self, effect: Effect) -> (r: bool)
        ensures r == self.allows(effect)
    {
        match effect {
            Effect::Read => self.read,
            Effect::Write => self.write,
        }
    }
}

/// A synthetic admitted effect. The set is closed: `Read` and `Write` are the
/// only effects the synthetic object recognizes, and an effect cannot be given
/// an out-of-range bit pattern that some check might map to the wrong scope.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    Read,
    Write,
}

// ---------------------------------------------------------------------------
// Defined outcomes
// ---------------------------------------------------------------------------

/// C1-C3 outcomes used by this slice. `Busy` is a cut against an occupied
/// retirement record; `Cancelled` is a request-local cancellation before a
/// cut commits. `Unsupported` is defined for the contract but unreachable
/// here: the only entry class is `Core`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Denied,
    Stale,
    Invalid,
    NoSpace,
    Busy,
    Cancelled,
    Unsupported,
}

/// The request-local cancellation input on `BeginRevoke`. It is sampled after
/// every other preflight check and before the cut, so an otherwise admissible
/// cancelled request returns `Cancelled` and changes nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Disposition {
    Proceed,
    CancelBeforeCommit,
}

impl Disposition {
    /// Whether the request asks to cancel before commit. Request-local input,
    /// sampled after every other `BeginRevoke` check.
    fn cancel_requested(self) -> (r: bool)
        ensures r == (self == Disposition::CancelBeforeCommit)
    {
        match self {
            Disposition::Proceed => false,
            Disposition::CancelBeforeCommit => true,
        }
    }
}

/// A `Poll` observation on the one recorded obligation: `Pending` while the
/// snapshotted effect is still outstanding, `Ready` once nothing it snapshotted
/// is still outstanding. Neither variant frees anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Progress {
    Pending,
    Ready,
}

/// A `Finalize` observation. `Pending` means the record still holds an
/// `Awaiting` obligation; `Completed` means its exact affected set was removed
/// and the record consumed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Completion {
    Pending,
    Completed,
}

/// Bootstrap validation failure. The fixed manifest is checked before any
/// authority is installed. `Exhausted` means the instance issuer reached
/// `u64::MAX`; it never wraps or reissues an id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BootError {
    InvalidManifest,
    Exhausted,
}

// ---------------------------------------------------------------------------
// Grant records
// ---------------------------------------------------------------------------

/// The identity of one grant node, stored as the immutable parent link. It is
/// not a handle and cannot authorize an operation.
#[derive(Clone, Copy, PartialEq, Eq)]
struct GrantKey {
    instance: InstanceId,
    domain: DomainKey,
    local: usize,
    serial: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Grant {
    holder: DomainKey,
    /// This grant's local slot in `holder`'s namespace. Stored so a grant's
    /// exact key is well defined without index arithmetic.
    local: usize,
    object: ObjectKey,
    parent: Option<GrantKey>,
    rights: Rights,
    scope: Scope,
    serial: u64,
    /// `false` is `Live`, `true` is `Fenced`. An occupied fenced slot keeps its
    /// identity but has no live authority; it stays occupied until the exact
    /// retirement record is finalized.
    fenced: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotEntry {
    Empty,
    Reserved,
    Grant(Grant),
}

/// An opaque, typed grant selector. The fields are private to this module and
/// the only public sources are `Dispatcher::root_handle`, attenuation and
/// delegation. Holding or copying a `Handle` does not create authority; every
/// use resolves it in the authenticated domain's namespace and rechecks the
/// full slot/serial/object identity.
#[derive(Clone, Copy)]
pub struct Handle {
    instance: InstanceId,
    domain: DomainKey,
    local: usize,
    serial: u64,
    object: ObjectKey,
}

/// Evidence that one bounded effect was admitted. This is an observation, not
/// a credential: it is not accepted by any operation and cannot be used to
/// retry or derive authority.
pub struct UseReceipt {
    grant: GrantKey,
    effect: Effect,
}

impl UseReceipt {
    pub fn effect(&self) -> (e: Effect) {
        self.effect
    }
}

/// The full key of one retained effect: the exact grant incarnation, object
/// incarnation, kind and the admission number that ordered it. The private
/// provider captures this at retention; nothing public accepts one as a
/// credential.
#[derive(Clone, Copy, PartialEq, Eq)]
struct EffectKey {
    instance: InstanceId,
    object: ObjectKey,
    grant: GrantKey,
    kind: Effect,
    number: u64,
}

/// The retirement record's dependency on the one retained effect. `satisfied`
/// false is `Awaiting`; true is `Satisfied`, which keeps the original key but
/// requires the activity itself to be absent.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Dependency {
    key: EffectKey,
    satisfied: bool,
}

/// The sole retirement record. It stores the exact target, revision, observer
/// and affected grant keys, plus either no dependency or the exact retained
/// effect key with its state. Capacity is the fixed table size, so installing a
/// record never needs a later allocation.
#[derive(Clone, Copy, PartialEq, Eq)]
struct RetirementRecord {
    instance: InstanceId,
    target: GrantKey,
    object: ObjectKey,
    revision: u64,
    observer: DomainKey,
    affected: [Option<GrantKey>; TOTAL_SLOTS],
    dependency: Option<Dependency>,
}

/// The opaque, copyable retirement ticket. It selects the exact target, the
/// cut revision and the original authenticated observer; it is not a credential
/// for any other operation and matching it is never enough to authorize a cut.
#[derive(Clone, Copy)]
pub struct Ticket {
    instance: InstanceId,
    target: GrantKey,
    object: ObjectKey,
    revision: u64,
    observer: DomainKey,
}
/// Sealed evidence that the one fixture provider's modeled synthetic activity
/// has ended. The field is private and the type is deliberately not `Copy`, so
/// only the provider mints one -- from the key it captured at retention, at most
/// once per activity. Nothing public accepts one as a credential.
struct SyntheticDone {
    key: EffectKey,
}

/// The one fixed synthetic provider. It is the sole target of `Retain`; at a
/// committed retention it captures the exact effect key the core recorded, in
/// the same serialized step, so it never has to stamp a key from the slot when
/// the activity ends. In a real composition the end-of-activity notification is
/// external; the core proves exact matching and accounting against the captured
/// key, not independent knowledge that the work happened.
struct Provider {
    captured: Option<EffectKey>,
}

impl Provider {
    /// Capture the key of the retention this step just committed. Reading the
    /// record is exactly the capture: the record is the core's own testimony of
    /// what the provider's activity is.
    fn capture_from(&mut self, core: &Core) -> (r: ())
        ensures same_effect_key_option(final(self).captured, core.retained)
    {
        self.captured = core.retained;
    }

    /// Mint the completion evidence for the captured activity, exactly once. A
    /// second call has nothing to end.
    fn end(&mut self) -> (r: Option<SyntheticDone>)
        ensures
            final(self).captured == None,
            match r {
                Some(d) => same_effect_key_option(old(self).captured, Some(d.key)),
                // Nothing captured is exactly the case with nothing to end.
                None => effect_key_is_none(old(self).captured),
            },
    {
        match self.captured {
            Some(k) => {
                self.captured = None;
                Some(SyntheticDone { key: k })
            }
            None => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Fixed synthetic manifest and one-time bootstrap
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct DelegatePermit {
    pub source: DomainKey,
    pub target: DomainKey,
    pub destination: usize,
    pub rights: Rights,
    pub scope: Scope,
}

#[derive(Clone, Copy)]
pub struct Manifest {
    pub root: DomainKey,
    pub service: DomainKey,
    pub object: ObjectKey,
    pub root_rights: Rights,
    pub root_scope: Scope,
    pub permit: DelegatePermit,
}

pub open spec fn same_domain(a: DomainKey, b: DomainKey) -> bool {
    a.id.bits == b.id.bits && a.inc == b.inc
}

pub open spec fn same_object(a: ObjectKey, b: ObjectKey) -> bool {
    a.id == b.id && a.inc == b.inc
}

/// The checked inventory predicate. `validate_manifest` returns `Ok` exactly
/// when this holds, and the fixed manifest is proved to satisfy it.
pub open spec fn manifest_valid(m: &Manifest) -> bool {
    &&& m.root.id.bits == DomainId::ROOT.bits
    &&& m.service.id.bits == DomainId::SERVICE.bits
    &&& m.root.inc != 0
    &&& m.service.inc != 0
    &&& m.object.id != 0
    &&& m.object.inc != 0
    &&& same_domain(m.permit.source, m.root)
    &&& same_domain(m.permit.target, m.service)
    &&& m.permit.destination == DELEGATION_DESTINATION
    &&& m.permit.destination < domain_capacity(m.permit.target.id)
    &&& m.permit.rights.subset_of(m.root_rights)
    &&& m.permit.scope.subset_of(m.root_scope)
}

fn validate_manifest(m: &Manifest) -> (r: Result<(), BootError>)
    ensures r.is_ok() == manifest_valid(m)
{
    if m.root.id.bits != DomainId::ROOT.bits || m.service.id.bits != DomainId::SERVICE.bits {
        return Err(BootError::InvalidManifest);
    }
    if m.root.inc == 0 || m.service.inc == 0 || m.object.id == 0 || m.object.inc == 0 {
        return Err(BootError::InvalidManifest);
    }
    if !same_domain_exec(m.permit.source, m.root) || !same_domain_exec(m.permit.target, m.service) {
        return Err(BootError::InvalidManifest);
    }
    if m.permit.destination != DELEGATION_DESTINATION
        || m.permit.destination >= domain_capacity_exec(m.permit.target.id)
    {
        return Err(BootError::InvalidManifest);
    }
    if !m.permit.rights.is_subset_of(m.root_rights) || !m.permit.scope.is_subset_of(m.root_scope) {
        return Err(BootError::InvalidManifest);
    }
    Ok(())
}

fn same_domain_exec(a: DomainKey, b: DomainKey) -> (r: bool)
    ensures r == same_domain(a, b)
{
    a.id.bits == b.id.bits && a.inc == b.inc
}

pub open spec fn fixture_manifest_spec() -> Manifest {
    Manifest {
        root: DomainKey { id: DomainId::ROOT, inc: 1 },
        service: DomainKey { id: DomainId::SERVICE, inc: 1 },
        object: ObjectKey { id: 1, inc: 1 },
        root_rights: Rights::USE_DERIVE_AND_REVOKE,
        root_scope: Scope::READ_WRITE,
        permit: DelegatePermit {
            source: DomainKey { id: DomainId::ROOT, inc: 1 },
            target: DomainKey { id: DomainId::SERVICE, inc: 1 },
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        },
    }
}

fn fixture_manifest() -> (m: Manifest)
    ensures m == fixture_manifest_spec()
{
    Manifest {
        root: DomainKey { id: DomainId::ROOT, inc: 1 },
        service: DomainKey { id: DomainId::SERVICE, inc: 1 },
        object: ObjectKey { id: 1, inc: 1 },
        root_rights: Rights::USE_DERIVE_AND_REVOKE,
        root_scope: Scope::READ_WRITE,
        permit: DelegatePermit {
            source: DomainKey { id: DomainId::ROOT, inc: 1 },
            target: DomainKey { id: DomainId::SERVICE, inc: 1 },
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        },
    }
}

proof fn fixture_manifest_is_valid()
    ensures manifest_valid(&fixture_manifest_spec())
{
}

/// A private, linear bootstrap token. It has no public constructor and
/// `consume` takes it by value, so the trusted entry can use it at most once
/// per core instance. The token itself is not an authority object; it is the
/// proof that the fixed manifest is installed exactly once.
struct BootstrapToken {
    sealed: (),
}

impl BootstrapToken {
    fn consume(self, m: &Manifest, instance: InstanceId) -> (r: Result<Core, BootError>)
        ensures
            r.is_ok() == manifest_valid(m),
            match r {
                Ok(c) => is_booted(&c, m, instance),
                Err(_) => true,
            },
    {
        match validate_manifest(m) {
            Ok(()) => {}
            Err(e) => return Err(e),
        }
        assert(manifest_valid(m));
        assert(m.root.id.bits == DomainId::ROOT.bits);
        assert(m.service.id.bits == DomainId::SERVICE.bits);

        let root_base = base_exec(m.root.id);
        let service_base = base_exec(m.service.id);
        assert(root_base == 0);
        assert(service_base == ROOT_CAPACITY);
        assert(root_base < TOTAL_SLOTS);
        assert(service_base + SERVICE_RESERVED_LOCAL < TOTAL_SLOTS);

        let mut slots: [SlotEntry; TOTAL_SLOTS] = [
            SlotEntry::Empty,
            SlotEntry::Empty,
            SlotEntry::Empty,
            SlotEntry::Empty,
            SlotEntry::Empty,
        ];
        slots[root_base] = SlotEntry::Grant(Grant {
            holder: m.root,
            local: 0,
            object: m.object,
            parent: None,
            rights: m.root_rights,
            scope: m.root_scope,
            serial: FIRST_ROOT_SERIAL,
            fenced: false,
        });
        slots[service_base + SERVICE_RESERVED_LOCAL] = SlotEntry::Reserved;

        let core = Core {
            instance,
            manifest: *m,
            boot_id: BOOT_ID,
            slots,
            next_serial: FIRST_FREE_SERIAL,
            admissions: 0,
            delegation_used: false,
            cut_revision: 0,
            record: None,
            retained: None,
        };
        assert(is_booted(&core, m, instance));
        Ok(core)
    }
}

fn boot_core(instance: InstanceId) -> (r: Result<Core, BootError>)
    ensures
        r.is_ok(),
        manifest_valid(&fixture_manifest_spec()),
        match r {
            Ok(c) => is_booted(&c, &fixture_manifest_spec(), instance),
            Err(_) => true,
        },
{
    let token = BootstrapToken { sealed: () };
    let m = fixture_manifest();
    assert(m == fixture_manifest_spec());
    assert(manifest_valid(&m));
    let r = token.consume(&m, instance);
    assert(r.is_ok());
    r
}

// ---------------------------------------------------------------------------
// Core state and transitions
// ---------------------------------------------------------------------------

struct AuthCtx {
    instance: InstanceId,
    boot_id: u64,
    domain: DomainKey,
    class: ExecClass,
}

#[derive(Clone, Copy)]
struct ExecClass {
    bits: u8,
}

impl ExecClass {
    const CORE: ExecClass = ExecClass { bits: CORE_CLASS };
}

#[derive(Clone, Copy)]
struct Core {
    instance: InstanceId,
    manifest: Manifest,
    boot_id: u64,
    slots: [SlotEntry; TOTAL_SLOTS],
    next_serial: u64,
    admissions: u64,
    delegation_used: bool,
    /// Last issued cut revision. `0` means no cut has been issued; the first
    /// accepted cut issues `1`.
    cut_revision: u64,
    /// The sole retirement record, empty at boot.
    record: Option<RetirementRecord>,
    /// The sole retained-effect slot: the exact key of the one synthetic
    /// activity the provider may still settle, empty at boot.
    retained: Option<EffectKey>,
}

spec fn grant_at(c: &Core, d: DomainId, local: usize) -> Option<Grant> {
    if local < domain_capacity(d) {
        match c.slots[base(d) + local] {
            SlotEntry::Grant(g) => Some(g),
            _ => None,
        }
    } else {
        None
    }
}

spec fn parent_is(g: Grant, p: GrantKey) -> bool {
    match g.parent {
        Some(q) => {
            same_instance(q.instance, p.instance)
                && q.domain.id.bits == p.domain.id.bits
                && q.domain.inc == p.domain.inc
                && q.local == p.local
                && q.serial == p.serial
        },
        None => false,
    }
}

/// Exact grant-key equality, field by field.
spec fn same_key(a: GrantKey, b: GrantKey) -> bool {
    &&& same_instance(a.instance, b.instance)
    &&& same_domain(a.domain, b.domain)
    &&& a.local == b.local
    &&& a.serial == b.serial
}

/// The success witness for attenuation/delegation: the returned handle resolves
/// to exactly one new grant whose holder, object, parent link, rights and scope
/// are the checked values, and whose rights/scope are bounded by the parent.
spec fn child_installed(
    c: &Core,
    h: Handle,
    parent: Handle,
    holder: DomainKey,
    rights: Rights,
    scope: Scope,
) -> bool {
    match grant_at(c, h.domain.id, h.local) {
        Some(g) => match grant_at(c, parent.domain.id, parent.local) {
            Some(pg) => {
                &&& same_instance(h.instance, c.instance)
                &&& same_domain(h.domain, holder)
                &&& same_domain(g.holder, holder)
                &&& same_object(h.object, g.object)
                &&& !g.fenced
                &&& !pg.fenced
                &&& g.rights.same(rights)
                &&& g.scope.same(scope)
                &&& g.rights.subset_of(pg.rights)
                &&& g.scope.subset_of(pg.scope)
                &&& same_object(g.object, pg.object)
                &&& same_domain(pg.holder, parent.domain)
                &&& parent_is(g, GrantKey {
                    instance: parent.instance,
                    domain: parent.domain,
                    local: parent.local,
                    serial: parent.serial,
                })
                &&& g.serial == h.serial
                &&& g.local == h.local
            },
            None => false,
        },
        None => false,
    }
}

/// The parent check a commit performed against its own pre-state: the parent
/// grant was live, carried the parent handle's serial, and bounded the requested
/// rights and scope. Stated over `old(self)` so the install bridge can consume
/// it without re-deriving the transition's pre-state reads.
spec fn old_parent_ok(old: &Core, parent: Handle, rights: Rights, scope: Scope) -> bool {
    match grant_at(old, parent.domain.id, parent.local) {
        Some(pg) => {
            &&& !pg.fenced
            &&& pg.serial == parent.serial
            &&& rights.subset_of(pg.rights)
            &&& scope.subset_of(pg.scope)
        },
        None => false,
    }
}

/// Structural equality of two optional retirement records. Written as a spec
/// helper because the record holds a fixed array, which has no spec equality.
spec fn same_record_option(a: Option<RetirementRecord>, b: Option<RetirementRecord>) -> bool {
    match a {
        None => match b {
            None => true,
            Some(_) => false,
        },
        Some(x) => match b {
            None => false,
            Some(y) => {
                &&& same_instance(x.instance, y.instance)
                &&& same_key(x.target, y.target)
                &&& same_object(x.object, y.object)
                &&& x.revision == y.revision
                &&& same_domain(x.observer, y.observer)
                &&& x.affected@ == y.affected@
                &&& same_dependency_option(x.dependency, y.dependency)
            },
        },
    }
}

spec fn same_dependency_option(a: Option<Dependency>, b: Option<Dependency>) -> bool {
    match a {
        None => match b {
            None => true,
            Some(_) => false,
        },
        Some(x) => match b {
            None => false,
            Some(y) => same_effect_key(x.key, y.key) && x.satisfied == y.satisfied,
        },
    }
}

spec fn same_effect_key(a: EffectKey, b: EffectKey) -> bool {
    &&& same_instance(a.instance, b.instance)
    &&& same_object(a.object, b.object)
    &&& same_key(a.grant, b.grant)
    &&& a.kind == b.kind
    &&& a.number == b.number
}

spec fn same_effect_key_option(a: Option<EffectKey>, b: Option<EffectKey>) -> bool {
    match a {
        None => match b {
            None => true,
            Some(_) => false,
        },
        Some(x) => match b {
            None => false,
            Some(y) => same_effect_key(x, y),
        },
    }
}

/// `same_effect_key_option` is symmetric and transitive: it is option-equality
/// under `same_effect_key`. Both directions are stated because the dispatcher's
/// provider/retained correspondence is carried across a step from the step's own
/// frame facts, which are only given in one orientation each.
proof fn same_effect_key_option_symmetric(a: Option<EffectKey>, b: Option<EffectKey>)
    requires
        same_effect_key_option(a, b),
    ensures
        same_effect_key_option(b, a)
{
    match a {
        None => match b {
            None => {},
            Some(_) => {},
        },
        Some(x) => match b {
            None => {},
            Some(y) => {
                assert(same_instance(y.instance, x.instance));
                assert(same_object(y.object, x.object));
                assert(same_key(y.grant, x.grant)) by {
                    assert(same_instance(y.grant.instance, x.grant.instance));
                    assert(same_domain(y.grant.domain, x.grant.domain));
                }
                assert(y.kind == x.kind);
                assert(y.number == x.number);
            },
        },
    }
}

proof fn same_effect_key_option_transitive(
    a: Option<EffectKey>,
    b: Option<EffectKey>,
    c: Option<EffectKey>,
)
    requires
        same_effect_key_option(a, b),
        same_effect_key_option(b, c),
    ensures
        same_effect_key_option(a, c)
{
    match a {
        None => match b {
            None => {},
            Some(_) => {},
        },
        Some(x) => match b {
            None => {},
            Some(y) => match c {
                None => {},
                Some(z) => {
                    assert(same_instance(x.instance, z.instance));
                    assert(same_object(x.object, z.object));
                    assert(same_key(x.grant, z.grant)) by {
                        assert(same_instance(x.grant.instance, z.grant.instance));
                        assert(same_domain(x.grant.domain, z.grant.domain));
                    }
                    assert(x.kind == z.kind);
                    assert(x.number == z.number);
                },
            },
        },
    }
}

/// Carry the dispatcher's provider/retained correspondence across a step that
/// leaves the provider's capture alone: the core's own frame pins `retained` and
/// the old correspondence chains through. Declared `broadcast` because the
/// conditional wrapper postconditions cannot assume their own antecedent inside
/// the body; the frame terms that appear in the context are the triggers.
broadcast proof fn capture_unchanged_carries_relation(
    old_captured: Option<EffectKey>,
    old_retained: Option<EffectKey>,
    new_captured: Option<EffectKey>,
    new_retained: Option<EffectKey>,
)
    requires
        #[trigger] same_effect_key_option(new_captured, old_captured),
        #[trigger] same_effect_key_option(new_retained, old_retained),
        same_effect_key_option(old_captured, old_retained),
    ensures
        same_effect_key_option(new_captured, new_retained)
{
    same_effect_key_option_transitive(new_captured, old_captured, old_retained);
    same_effect_key_option_symmetric(new_retained, old_retained);
    same_effect_key_option_transitive(new_captured, old_retained, new_retained);
}

/// The whole mutable state is unchanged. Used for every pre-commit failure.
spec fn unchanged(new: &Core, old: &Core) -> bool {
    &&& same_instance(new.instance, old.instance)
    &&& new.manifest == old.manifest
    &&& new.boot_id == old.boot_id
    &&& new.slots@ == old.slots@
    &&& new.next_serial == old.next_serial
    &&& new.admissions == old.admissions
    &&& new.delegation_used == old.delegation_used
    &&& new.cut_revision == old.cut_revision
    &&& same_record_option(new.record, old.record)
    &&& same_effect_key_option(new.retained, old.retained)
}

/// Only the named slot changed, and it changed in place. This is the bounded
/// write frame for a successful install.
spec fn only_slot_changed(old: Seq<SlotEntry>, new: Seq<SlotEntry>, idx: int) -> bool {
    &&& old.len() == new.len()
    &&& 0 <= idx < old.len()
    &&& (forall|j: int| 0 <= j < old.len() && j != idx ==> new[j] == old[j])
}
spec fn slot_empty(c: &Core, idx: int) -> bool {
    if idx < TOTAL_SLOTS {
        match c.slots[idx] {
            SlotEntry::Empty => true,
            _ => false,
        }
    } else {
        false
    }
}

/// Some local slot of `d` is empty.
spec fn has_free_local(c: &Core, d: DomainId) -> bool {
    match first_free(c, d) {
        Some(_) => true,
        None => false,
    }
}

/// The lowest empty local of `d`, the baseline's first-free selection order.
spec fn first_free(c: &Core, d: DomainId) -> Option<usize> {
    if slot_empty(c, base(d)) {
        Some(0)
    } else if domain_capacity(d) > 1 && slot_empty(c, base(d) + 1) {
        Some(1)
    } else if domain_capacity(d) > 2 && slot_empty(c, base(d) + 2) {
        Some(2)
    } else {
        None
    }
}

spec fn root_grant(m: &Manifest) -> Grant {
    Grant {
        holder: m.root,
        local: 0,
        object: m.object,
        parent: None,
        rights: m.root_rights,
        scope: m.root_scope,
        serial: FIRST_ROOT_SERIAL,
        fenced: false,
    }
}

/// The exact checked initial state. The non-vacuity witness uses this to show
/// the fixed manifest's first use, attenuation and delegation are admissible.
spec fn is_booted(c: &Core, m: &Manifest, instance: InstanceId) -> bool {
    &&& same_instance(c.instance, instance)
    &&& c.manifest == *m
    &&& c.boot_id == BOOT_ID
    &&& base(m.root.id) == 0
    &&& base(m.service.id) == ROOT_CAPACITY as int
    &&& grant_at(c, m.root.id, 0) == Some(root_grant(m))
    &&& c.slots[1] == SlotEntry::Empty
    &&& c.slots[2] == SlotEntry::Empty
    &&& c.slots[ROOT_CAPACITY as int] == SlotEntry::Empty
    &&& c.slots[(ROOT_CAPACITY + SERVICE_RESERVED_LOCAL) as int] == SlotEntry::Reserved
    &&& c.next_serial == FIRST_FREE_SERIAL
    &&& c.admissions == 0
    &&& !c.delegation_used
    &&& c.cut_revision == 0
    &&& record_is_none(c.record)
    &&& effect_key_is_none(c.retained)
}

spec fn record_is_none(a: Option<RetirementRecord>) -> bool {
    match a {
        None => true,
        Some(_) => false,
    }
}

spec fn record_is_some(a: Option<RetirementRecord>) -> bool {
    match a {
        None => false,
        Some(_) => true,
    }
}

spec fn effect_key_is_none(a: Option<EffectKey>) -> bool {
    match a {
        None => true,
        Some(_) => false,
    }
}
/// The one retained-effect slot is occupied.
spec fn effect_key_is_some(a: Option<EffectKey>) -> bool {
    match a {
        None => false,
        Some(_) => true,
    }
}

// ---------------------------------------------------------------------------
// Inductive invariant: table geometry, live forest and the retirement ledger
// ---------------------------------------------------------------------------

/// The grant placed at a table index, without any resolution.
spec fn slot_grant(c: &Core, i: int) -> Option<Grant> {
    if 0 <= i < TOTAL_SLOTS {
        match c.slots[i] {
            SlotEntry::Grant(g) => Some(g),
            _ => None,
        }
    } else {
        None
    }
}

spec fn slot_is_reserved(c: &Core, i: int) -> bool {
    if 0 <= i < TOTAL_SLOTS {
        match c.slots[i] {
            SlotEntry::Reserved => true,
            _ => false,
        }
    } else {
        false
    }
}

/// The exact key of a placed grant in this core.
spec fn grant_key(c: &Core, g: Grant) -> GrantKey {
    GrantKey { instance: c.instance, domain: g.holder, local: g.local, serial: g.serial }
}

/// Resolution: the grant named by a key, if the key is exact.
spec fn key_resolve(c: &Core, k: GrantKey) -> Option<Grant> {
    if same_instance(k.instance, c.instance) {
        match grant_at(c, k.domain.id, k.local) {
            Some(g) => if g.serial == k.serial && same_domain(k.domain, g.holder) {
                Some(g)
            } else {
                None
            },
            None => None,
        }
    } else {
        None
    }
}

/// A placed grant sits in its holder's namespace, at its own local index, with
/// a serial below the allocator frontier.
spec fn placed_wf(c: &Core, i: int) -> bool {
    match slot_grant(c, i) {
        None => true,
        Some(g) => {
            &&& (same_domain(g.holder, c.manifest.root)
                || same_domain(g.holder, c.manifest.service))
            &&& base(g.holder.id) + (g.local as int) == i
            &&& (g.local as int) < domain_capacity(g.holder.id)
            &&& same_object(g.object, c.manifest.object)
            &&& g.serial != 0
            &&& g.serial < c.next_serial
        },
    }
}

/// The one bootstrap reservation keeps its exact place, and no other entry is
/// ever reserved: the reservation is permanent and unique, not merely allowed at
/// one index.
spec fn reserved_wf(c: &Core, i: int) -> bool {
    slot_is_reserved(c, i) <==> i == base(c.manifest.service.id) + SERVICE_RESERVED_LOCAL
}

/// A placed grant sits in a slot. Unlike `slot_grant`, this is the negative
/// form needed to state an empty table.
spec fn slot_is_grant(c: &Core, i: int) -> bool {
    match slot_grant(c, i) {
        Some(_) => true,
        None => false,
    }
}

/// The only parentless grant is the bootstrap root, and every parent link names
/// an older same-object grant with no narrower rights or scope.
spec fn link_at(c: &Core, i: int) -> bool {
    match slot_grant(c, i) {
        None => true,
        Some(g) => match g.parent {
            None => {
                &&& i == base(c.manifest.root.id)
                &&& same_domain(g.holder, c.manifest.root)
                &&& g.serial == FIRST_ROOT_SERIAL
                &&& g.rights.same(c.manifest.root_rights)
                &&& g.scope.same(c.manifest.root_scope)
            },
            Some(p) => {
                &&& p.serial < g.serial
                &&& match key_resolve(c, p) {
                    Some(pg) => {
                        &&& same_object(pg.object, g.object)
                        &&& g.rights.subset_of(pg.rights)
                        &&& g.scope.subset_of(pg.scope)
                    },
                    None => false,
                }
            },
        },
    }
}

spec fn link_wf(c: &Core) -> bool {
    forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] link_at(c, i)
}

/// No live grant hangs below a fenced one. Together with `link_wf` this is the
/// whole live-ancestor rule: a grant is usable only if every ancestor is live.
spec fn live_at(c: &Core, i: int) -> bool {
    match slot_grant(c, i) {
        None => true,
        Some(g) => !g.fenced ==> match g.parent {
            None => true,
            Some(p) => match key_resolve(c, p) {
                Some(pg) => !pg.fenced,
                None => false,
            },
        },
    }
}

spec fn live_wf(c: &Core) -> bool {
    forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] live_at(c, i)
}

spec fn serials_distinct_at(c: &Core, i: int, j: int) -> bool {
    match slot_grant(c, i) {
        None => true,
        Some(a) => match slot_grant(c, j) {
            None => true,
            Some(b) => a.serial != b.serial,
        },
    }
}

spec fn serials_distinct(c: &Core) -> bool {
    forall|i: int, j: int|
        0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j ==>
            #[trigger] serials_distinct_at(c, i, j)
}

/// Whatever sits at the bootstrap root's fixed slot is the exact root
/// incarnation, with no parent and the manifest's root rights; its `fenced` bit
/// is the only part a cut may change. A completed whole-root cut retires the
/// root along with the rest of its lineage -- the contract admits exactly that
/// cut -- and then the table is exactly empty: no grant anywhere, nothing
/// retained and no record. That is the whole post-retirement state, not a
/// licence for a table with live grants and no root, and no transition can mint
/// a fresh root in place of the retired one (`installs_child` requires a live
/// parent, and `absent_root_blocks_installs` shows nothing resolves).
spec fn root_placed(c: &Core) -> bool {
    match grant_at(c, c.manifest.root.id, 0) {
        Some(g) => match g.parent {
            None => {
                &&& same_domain(g.holder, c.manifest.root)
                &&& g.local == 0
                &&& g.serial == FIRST_ROOT_SERIAL
                &&& g.rights.same(c.manifest.root_rights)
                &&& g.scope.same(c.manifest.root_scope)
            },
            Some(_) => false,
        },
        None => {
            &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> !slot_is_grant(c, i))
            &&& effect_key_is_none(c.retained)
            &&& record_is_none(c.record)
        },
    }
}

/// Any grant placed in the service domain is exactly the manifest's one
/// preauthorized delegation: at the permit's destination, with no wider rights
/// or scope than the permit, hanging from a key in the permit's source domain.
/// The parent-domain clause is the structural half of "held by the permit's
/// source": `link_at` already makes that key resolve to the live parent, and no
/// transition rewrites a parent's domain. A cut may remove the grant -- the
/// contract retires a whole subtree -- and then the slot is simply empty;
/// nothing else may ever take its place.
spec fn service_bounded(c: &Core, i: int) -> bool {
    match slot_grant(c, i) {
        None => true,
        Some(g) => {
            ||| !same_domain(g.holder, c.manifest.service)
            ||| {
                &&& same_domain(c.manifest.permit.target, c.manifest.service)
                &&& g.local == c.manifest.permit.destination
                &&& g.rights.subset_of(c.manifest.permit.rights)
                &&& g.scope.subset_of(c.manifest.permit.scope)
                &&& match g.parent {
                    Some(p) => same_domain(p.domain, c.manifest.permit.source),
                    None => false,
                }
            }
        },
    }
}

/// Bounded traversal of the exact parent chain. The bound is the serial: every
/// link names an older grant, so a walk that starts at `k` takes at most
/// `k.serial` steps and no chain can outrun the table. The guard makes a link
/// that does not name an older grant a definite "no" rather than a walk, so the
/// recursion always terminates on `fuel`. Nothing here truncates a real chain,
/// so the relation is the exact transitive lineage, not a bounded prefix.
spec fn reach_serial(c: &Core, anc: GrantKey, k: GrantKey, fuel: nat) -> bool
    decreases fuel
{
    if same_key(k, anc) {
        true
    } else if fuel == 0 {
        false
    } else {
        match key_resolve(c, k) {
            Some(g) => match g.parent {
                Some(p) => {
                    if (p.serial as nat) < fuel {
                        reach_serial(c, anc, p, p.serial as nat)
                    } else {
                        false
                    }
                },
                None => false,
            },
            None => false,
        }
    }
}

/// `k` is the anchor itself or one of its exact descendants: the walk starts
/// with exactly the fuel its own serial allows.
spec fn descendant_or_self(c: &Core, anc: GrantKey, k: GrantKey) -> bool {
    reach_serial(c, anc, k, k.serial as nat)
}

spec fn affected_has(r: RetirementRecord, i: int, k: GrantKey) -> bool {
    match r.affected[i] {
        Some(x) => same_key(x, k),
        None => false,
    }
}

spec fn in_affected(r: RetirementRecord, k: GrantKey) -> bool {
    exists|i: int| 0 <= i < TOTAL_SLOTS && #[trigger] affected_has(r, i, k)
}

spec fn unfenced_at(c: &Core, i: int) -> bool {
    match slot_grant(c, i) {
        None => true,
        Some(g) => !g.fenced,
    }
}

/// The fenced set is exactly the record's affected set.
spec fn fenced_matches(c: &Core, r: RetirementRecord, i: int) -> bool {
    match slot_grant(c, i) {
        None => true,
        Some(g) => g.fenced == in_affected(r, grant_key(c, g)),
    }
}

/// Every affected key is the exact key of the grant physically at its own
/// index, resolves to that fenced grant and lies in the target's lineage; no
/// sibling is absorbed and no element is stored at the wrong index. With the
/// record's affected set equal to the target's lineage snapshot this is the
/// complete correspondence: every placed grant in the lineage is listed at its
/// index and nothing else is.
spec fn affected_wf(c: &Core, r: RetirementRecord, i: int) -> bool {
    match r.affected[i] {
        None => true,
        Some(k) => {
            &&& match slot_grant(c, i) {
                Some(g) => same_key(k, grant_key(c, g)),
                None => false,
            }
            &&& match key_resolve(c, k) {
                Some(g) => g.fenced,
                None => false,
            }
            &&& descendant_or_self(c, r.target, k)
        },
    }
}

/// An effect key names an exact live grant that is actually usable: the grant
/// still resolves, holds the same object, still carries `may_use`, and its scope
/// admits the effect. A malformed or synthetic dependency cannot satisfy this.
spec fn effect_key_wf(c: &Core, k: EffectKey) -> bool {
    &&& same_instance(k.instance, c.instance)
    &&& same_object(k.object, c.manifest.object)
    &&& k.number != 0
    &&& k.number <= c.admissions
    &&& match key_resolve(c, k.grant) {
        Some(g) => {
            &&& same_object(g.object, k.object)
            &&& g.rights.may_use
            &&& g.scope.allows(k.kind)
        },
        None => false,
    }
}

/// The retained slot, when occupied, holds a usable effect key.
spec fn retained_key_wf(c: &Core, k: EffectKey) -> bool {
    effect_key_wf(c, k)
}

/// The record and the retained slot agree about the one retired activity.
spec fn dependency_wf(c: &Core, r: RetirementRecord) -> bool {
    match r.dependency {
        None => match c.retained {
            None => true,
            Some(k) => retained_key_wf(c, k) && !in_affected(r, k.grant),
        },
        Some(d) => {
            &&& effect_key_wf(c, d.key)
            &&& if !d.satisfied {
                match c.retained {
                    Some(k) => same_effect_key(k, d.key),
                    None => false,
                }
            } else {
                match c.retained {
                    Some(k) => !same_effect_key(k, d.key),
                    None => true,
                }
            }
            &&& in_affected(r, d.key.grant)
            &&& match c.retained {
                Some(k) => !in_affected(r, k.grant) || same_effect_key(k, d.key),
                None => true,
            }
        },
    }
}

/// Ledger well-formedness: with no record nothing is fenced; with a record the
/// fenced set is exactly its affected set and the record's dependency is the
/// one retained activity that holds it open.
spec fn ledger_wf(c: &Core) -> bool {
    match c.record {
        None => {
            &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] unfenced_at(c, i))
            &&& match c.retained {
                None => true,
                Some(k) => retained_key_wf(c, k),
            }
        },
        Some(r) => {
            &&& same_instance(r.instance, c.instance)
            &&& same_object(r.object, c.manifest.object)
            &&& r.revision != 0
            &&& r.revision <= c.cut_revision
            &&& (same_domain(r.observer, c.manifest.root)
                || same_domain(r.observer, c.manifest.service))
            &&& in_affected(r, r.target)
            &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] fenced_matches(c, r, i))
            &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] affected_wf(c, r, i))
            &&& match c.retained {
                Some(k) => retained_key_wf(c, k),
                None => true,
            }
            &&& dependency_wf(c, r)
        },
    }
}

/// A child install: exactly one empty slot becomes this grant, the serial is
/// the old frontier, and every other piece of state is untouched.
spec fn installs_child(old: &Core, new: &Core, idx: int, g: Grant) -> bool {
    &&& same_instance(new.instance, old.instance)
    &&& new.manifest == old.manifest
    &&& new.boot_id == old.boot_id
    &&& old.slots@.len() == new.slots@.len()
    &&& old.slots[idx] == SlotEntry::Empty
    &&& new.slots[idx] == SlotEntry::Grant(g)
    &&& only_slot_changed(old.slots@, new.slots@, idx)
    &&& new.next_serial == old.next_serial + 1
    &&& old.next_serial < u64::MAX
    &&& g.serial == old.next_serial
    &&& new.admissions == old.admissions
    &&& new.cut_revision == old.cut_revision
    &&& same_record_option(new.record, old.record)
    &&& same_effect_key_option(new.retained, old.retained)
}

/// The parent link an installed child must have: an older, live, same-object
/// grant with no narrower rights or scope.
spec fn child_link_ok(c: &Core, g: Grant) -> bool {
    match g.parent {
        Some(p) => {
            &&& p.serial < g.serial
            &&& match key_resolve(c, p) {
                Some(pg) => {
                    &&& !pg.fenced
                    &&& same_object(pg.object, g.object)
                    &&& g.rights.subset_of(pg.rights)
                    &&& g.scope.subset_of(pg.scope)
                },
                None => false,
            }
        },
        None => false,
    }
}

// ---------------------------------------------------------------------------
// The admission cut: exact lineage snapshot and the fenced table
// ---------------------------------------------------------------------------

/// The same grant, marked fenced. Fencing keeps every other field, so the
/// incarnation (holder, local, serial, object, rights, scope, parent link) is
/// unchanged and an old selector stays `Stale` rather than resolving elsewhere.
spec fn fence(g: Grant) -> Grant {
    Grant {
        holder: g.holder,
        local: g.local,
        object: g.object,
        parent: g.parent,
        rights: g.rights,
        scope: g.scope,
        serial: g.serial,
        fenced: true,
    }
}

fn fence_exec(g: Grant) -> (r: Grant)
    ensures r == fence(g)
{
    Grant {
        holder: g.holder,
        local: g.local,
        object: g.object,
        parent: g.parent,
        rights: g.rights,
        scope: g.scope,
        serial: g.serial,
        fenced: true,
    }
}

fn same_key_exec(a: GrantKey, b: GrantKey) -> (r: bool)
    ensures r == same_key(a, b)
{
    is_same_instance(a.instance, b.instance)
        && same_domain_exec(a.domain, b.domain)
        && a.local == b.local
        && a.serial == b.serial
}
fn same_object_exec(a: ObjectKey, b: ObjectKey) -> (r: bool)
    ensures r == same_object(a, b)
{
    a.id == b.id && a.inc == b.inc
}

fn same_effect_kind_exec(a: Effect, b: Effect) -> (r: bool)
    ensures r == (a == b)
{
    match a {
        Effect::Read => match b {
            Effect::Read => true,
            Effect::Write => false,
        },
        Effect::Write => match b {
            Effect::Read => false,
            Effect::Write => true,
        },
    }
}

fn same_effect_key_exec(a: EffectKey, b: EffectKey) -> (r: bool)
    ensures r == same_effect_key(a, b)
{
    is_same_instance(a.instance, b.instance)
        && same_object_exec(a.object, b.object)
        && same_key_exec(a.grant, b.grant)
        && same_effect_kind_exec(a.kind, b.kind)
        && a.number == b.number
}

fn same_effect_key_option_exec(a: Option<EffectKey>, b: Option<EffectKey>) -> (r: bool)
    ensures r == same_effect_key_option(a, b)
{
    match a {
        None => match b {
            None => true,
            Some(_) => false,
        },
        Some(x) => match b {
            None => false,
            Some(y) => same_effect_key_exec(x, y),
        },
    }
}

fn grant_key_exec(c: &Core, g: Grant) -> (r: GrantKey)
    ensures r == grant_key(c, g)
{
    GrantKey { instance: c.instance, domain: g.holder, local: g.local, serial: g.serial }
}

/// The key of the grant placed at one table index, if that index holds a grant.
spec fn placed_key(c: &Core, i: int) -> Option<GrantKey> {
    match slot_grant(c, i) {
        Some(g) => Some(grant_key(c, g)),
        None => None,
    }
}

/// One entry of the cut's exact lineage snapshot: the key of the grant placed
/// there when it is the anchor or a descendant of it, and empty otherwise.
spec fn lineage_key(c: &Core, anchor: GrantKey, i: int) -> Option<GrantKey> {
    match slot_grant(c, i) {
        Some(g) => {
            if descendant_or_self(c, anchor, grant_key(c, g)) {
                Some(grant_key(c, g))
            } else {
                None
            }
        }
        None => None,
    }
}

/// The whole snapshot: every placed grant in the anchor's inclusive lineage and
/// nothing else. There is no scan beyond the fixed table, and a sibling is not
/// absorbed because a sibling does not reach the anchor.
spec fn lineage_snapshot(c: &Core, anchor: GrantKey) -> Seq<Option<GrantKey>> {
    Seq::new(TOTAL_SLOTS as nat, |i: int| lineage_key(c, anchor, i))
}

/// The snapshot entry at one index names exactly this key.
spec fn snapshot_at(a: Seq<Option<GrantKey>>, i: int, k: GrantKey) -> bool {
    match a[i] {
        Some(x) => same_key(x, k),
        None => false,
    }
}

spec fn snapshot_has(a: Seq<Option<GrantKey>>, k: GrantKey) -> bool {
    exists|i: int| 0 <= i < TOTAL_SLOTS && #[trigger] snapshot_at(a, i, k)
}

/// The slot after the cut: a grant the snapshot owns is fenced, a grant it does
/// not own and every non-grant entry keep their exact contents.
spec fn fenced_entry(c: &Core, i: int, affected: Seq<Option<GrantKey>>) -> SlotEntry {
    if 0 <= i < TOTAL_SLOTS {
        match c.slots[i] {
            SlotEntry::Grant(g) => match affected[i] {
                Some(k) => {
                    if same_key(k, grant_key(c, g)) {
                        SlotEntry::Grant(fence(g))
                    } else {
                        SlotEntry::Grant(g)
                    }
                }
                None => SlotEntry::Grant(g),
            },
            other => other,
        }
    } else {
        SlotEntry::Empty
    }
}

spec fn cut_table(c: &Core, affected: Seq<Option<GrantKey>>) -> Seq<SlotEntry> {
    Seq::new(TOTAL_SLOTS as nat, |i: int| fenced_entry(c, i, affected))
}
/// Executable mirror of `snapshot_at`: does the entry at one index name this key.
fn snapshot_named(a: &[Option<GrantKey>; TOTAL_SLOTS], i: usize, k: GrantKey) -> (r: bool)
    requires i < TOTAL_SLOTS
    ensures r == snapshot_at(a@, i as int, k)
{
    match a[i] {
        Some(x) => same_key_exec(x, k),
        None => false,
    }
}

/// Executable mirror of `snapshot_has`: the fixed table's five entries, no scan.
fn snapshot_has_exec(a: &[Option<GrantKey>; TOTAL_SLOTS], k: GrantKey) -> (r: bool)
    ensures r == snapshot_has(a@, k)
{
    if snapshot_named(a, 0, k) {
        assert(snapshot_at(a@, 0, k));
        return true;
    }
    if snapshot_named(a, 1, k) {
        assert(snapshot_at(a@, 1, k));
        return true;
    }
    if snapshot_named(a, 2, k) {
        assert(snapshot_at(a@, 2, k));
        return true;
    }
    if snapshot_named(a, 3, k) {
        assert(snapshot_at(a@, 3, k));
        return true;
    }
    if snapshot_named(a, 4, k) {
        assert(snapshot_at(a@, 4, k));
        return true;
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies !#[trigger] snapshot_at(a@, i, k) by {
        if i == 0 {
        } else if i == 1 {
        } else if i == 2 {
        } else if i == 3 {
        } else if i == 4 {
        }
    };
    false
}

/// Executable mirror of `record_is_some`.
fn record_is_some_exec(a: Option<RetirementRecord>) -> (r: bool)
    ensures r == record_is_some(a)
{
    match a {
        None => false,
        Some(_) => true,
    }
}

/// `BeginRevoke`'s ordered checks. The revoker is resolved as a live selector
/// with `Revoke`; the target is resolved with the same ordered selector checks,
/// then required to lie in the revoker's inclusive subtree; then the one record,
/// the cut revision and finally the request-local cancellation.
spec fn begin_revoke_error(
    c: &Core,
    ctx: &AuthCtx,
    revoker: Handle,
    target: Handle,
    disposition: Disposition,
) -> Option<Error> {
    match ctx_error(c, ctx) {
        Some(e) => Some(e),
        None => match selector_error(c, ctx, revoker) {
            Some(e) => Some(e),
            None => match grant_at(c, revoker.domain.id, revoker.local) {
                None => Some(Error::Stale),
                Some(rg) => {
                    if !rg.rights.may_revoke {
                        Some(Error::Denied)
                    } else {
                        match selector_error(c, ctx, target) {
                            Some(e) => Some(e),
                            None => match grant_at(c, target.domain.id, target.local) {
                                None => Some(Error::Stale),
                                Some(tg) => {
                                    if !descendant_or_self(c, grant_key(c, rg), grant_key(c, tg)) {
                                        Some(Error::Denied)
                                    } else if record_is_some(c.record) {
                                        Some(Error::Busy)
                                    } else if c.cut_revision == u64::MAX {
                                        Some(Error::NoSpace)
                                    } else if disposition == Disposition::CancelBeforeCommit {
                                        Some(Error::Cancelled)
                                    } else {
                                        None
                                    }
                                },
                            },
                        }
                    }
                },
            },
        },
    }
}

/// `BeginRevoke` commits exactly when no ordered check failed.
spec fn begin_revoke_admissible(
    c: &Core,
    ctx: &AuthCtx,
    revoker: Handle,
    target: Handle,
    disposition: Disposition,
) -> bool {
    match begin_revoke_error(c, ctx, revoker, target, disposition) {
        None => true,
        Some(_) => false,
    }
}

/// The exact success frame of `BeginRevoke`: one record installed with the
/// exact ticket identity, the snapshot equal to the target's inclusive lineage,
/// exactly those slots fenced and nothing else changed. The cut commits only
/// from a state with no retirement record, so the one record it installs is the
/// only record either state holds.
spec fn revoke_started(
    new: &Core,
    old: &Core,
    ctx: &AuthCtx,
    target: Handle,
    ticket: Ticket,
) -> bool {
    &&& same_instance(new.instance, old.instance)
    &&& new.manifest == old.manifest
    &&& new.boot_id == old.boot_id
    &&& new.next_serial == old.next_serial
    &&& new.admissions == old.admissions
    &&& new.delegation_used == old.delegation_used
    // The checked capacity: a cut at the ceiling is refused, so the increment
    // below is exact and the new revision is never the reserved zero.
    &&& old.cut_revision != u64::MAX
    &&& new.cut_revision == old.cut_revision + 1
    &&& record_is_none(old.record)
    &&& same_effect_key_option(new.retained, old.retained)
    &&& match new.record {
        None => false,
        Some(r) => {
            &&& same_instance(r.instance, new.instance)
            &&& same_key(r.target, ticket.target)
            &&& same_object(r.object, ticket.object)
            &&& r.revision == ticket.revision
            &&& r.revision == new.cut_revision
            &&& same_domain(r.observer, ticket.observer)
            &&& same_domain(r.observer, ctx.domain)
            &&& same_instance(ticket.instance, new.instance)
            // The call was authenticated: the observer's domain is one of the two
            // fixture domains. `BeginRevoke` checks that before anything else.
            &&& (same_domain(ctx.domain, old.manifest.root)
                || same_domain(ctx.domain, old.manifest.service))
            // The checked target still occupies its own slot in the old state,
            // and the record's key is exactly the key of that placement: the
            // record's own target is therefore a placed grant key, and the
            // snapshot taken from it owns that key. The selector checks also
            // fixed the record's object to that placement's object.
            &&& match grant_at(old, target.domain.id, target.local) {
                Some(tg) => {
                    &&& same_domain(tg.holder, target.domain)
                    &&& same_key(r.target, grant_key(old, tg))
                    &&& same_object(ticket.object, tg.object)
                },
                None => false,
            }
            &&& r.affected@ == lineage_snapshot(old, r.target)
            &&& new.slots@ == cut_table(old, r.affected@)
            // The one dependency is exactly the outstanding activity when the
            // cut owns its grant, and absent otherwise.
            &&& match old.retained {
                Some(k) => {
                    if snapshot_has(r.affected@, k.grant) {
                        match r.dependency {
                            Some(d) => same_effect_key(d.key, k) && !d.satisfied,
                            None => false,
                        }
                    } else {
                        r.dependency == None
                    }
                }
                None => r.dependency == None,
            }
        },
    }
}

/// `Poll` matched the record and reported exactly whether its one obligation is
/// still awaiting. Read-only: the whole state is unchanged.
spec fn poll_observed(new: &Core, old: &Core, progress: Progress) -> bool {
    &&& unchanged(new, old)
    &&& match old.record {
        None => false,
        Some(r) => match r.dependency {
            Some(d) => {
                &&& if d.satisfied {
                    progress == Progress::Ready
                } else {
                    progress == Progress::Pending
                }
            }
            None => progress == Progress::Ready,
        },
    }
}

/// `Poll`'s ordered checks: context, then the ticket's instance, observer and
/// the entire current record.
spec fn poll_error(c: &Core, ctx: &AuthCtx, ticket: Ticket) -> Option<Error> {
    match ctx_error(c, ctx) {
        Some(e) => Some(e),
        None => {
            if !same_instance(ticket.instance, c.instance) {
                Some(Error::Stale)
            } else if !same_domain(ticket.observer, ctx.domain) {
                Some(Error::Denied)
            } else {
                match c.record {
                    None => Some(Error::Stale),
                    Some(r) => {
                        if same_key(r.target, ticket.target)
                            && same_object(r.object, ticket.object)
                            && r.revision == ticket.revision
                            && same_instance(r.instance, ticket.instance)
                            && same_domain(r.observer, ticket.observer)
                        {
                            None
                        } else {
                            Some(Error::Stale)
                        }
                    },
                }
            }
        },
    }
}

/// `Poll` commits exactly when no ordered check failed.
spec fn poll_admissible(c: &Core, ctx: &AuthCtx, ticket: Ticket) -> bool {
    match poll_error(c, ctx, ticket) {
        None => true,
        Some(_) => false,
    }
}
/// `DeliverDone` accepts exactly the current retained effect key. The core proves
/// the exact match and accounting; whether the named fixture provider's activity
/// really ended is that provider's contract, not this one.
spec fn done_matches(c: &Core, key: EffectKey) -> bool {
    same_effect_key_option(c.retained, Some(key))
}

/// The exact `DeliverDone` frame: exactly the activity the key names ends. The
/// retained slot clears; the record keeps its identity and affected set, and its
/// one obligation becomes `Satisfied` -- keeping the original key -- only when it
/// was awaiting that same key. Otherwise the record is untouched.
spec fn activity_ended(new: &Core, old: &Core, key: EffectKey) -> bool {
    &&& same_instance(new.instance, old.instance)
    &&& new.manifest == old.manifest
    &&& new.boot_id == old.boot_id
    &&& new.slots@ == old.slots@
    &&& new.next_serial == old.next_serial
    &&& new.admissions == old.admissions
    &&& new.delegation_used == old.delegation_used
    &&& new.cut_revision == old.cut_revision
    &&& effect_key_is_none(new.retained)
    &&& match old.record {
        None => same_record_option(new.record, old.record),
        Some(r) => match r.dependency {
            None => same_record_option(new.record, old.record),
            Some(d) => if same_effect_key(d.key, key) && !d.satisfied {
                match new.record {
                    Some(n) => {
                        &&& same_instance(n.instance, r.instance)
                        &&& same_key(n.target, r.target)
                        &&& same_object(n.object, r.object)
                        &&& n.revision == r.revision
                        &&& same_domain(n.observer, r.observer)
                        &&& n.affected@ == r.affected@
                        &&& match n.dependency {
                            Some(nd) => same_effect_key(nd.key, d.key) && nd.satisfied,
                            None => false,
                        }
                    },
                    None => false,
                }
            } else {
                same_record_option(new.record, old.record)
            },
        },
    }
}

/// The record still holds an awaiting obligation.
spec fn record_awaits(r: RetirementRecord) -> bool {
    match r.dependency {
        Some(d) => !d.satisfied,
        None => false,
    }
}

/// `Finalize` matches the entire current ticket before it looks at readiness.
spec fn finalize_error(c: &Core, ticket: Ticket) -> Option<Error> {
    match c.record {
        None => Some(Error::Stale),
        Some(r) => {
            if same_instance(r.instance, ticket.instance)
                && same_key(r.target, ticket.target)
                && same_object(r.object, ticket.object)
                && r.revision == ticket.revision
                && same_domain(r.observer, ticket.observer)
            {
                None
            } else {
                Some(Error::Stale)
            }
        },
    }
}

/// `Finalize` accepts exactly the current record and ticket.
spec fn finalize_admissible(c: &Core, ticket: Ticket) -> bool {
    match finalize_error(c, ticket) {
        None => true,
        Some(_) => false,
    }
}

/// The slot after finalization: a grant the record's affected set owns is
/// removed, every other entry keeps its exact contents.
spec fn cleared_entry(c: &Core, i: int, affected: Seq<Option<GrantKey>>) -> SlotEntry {
    if 0 <= i < TOTAL_SLOTS {
        match c.slots[i] {
            SlotEntry::Grant(g) => match affected[i] {
                Some(k) => {
                    if same_key(k, grant_key(c, g)) {
                        SlotEntry::Empty
                    } else {
                        SlotEntry::Grant(g)
                    }
                }
                None => SlotEntry::Grant(g),
            },
            other => other,
        }
    } else {
        SlotEntry::Empty
    }
}

spec fn cleared_table(c: &Core, affected: Seq<Option<GrantKey>>) -> Seq<SlotEntry> {
    Seq::new(TOTAL_SLOTS as nat, |i: int| cleared_entry(c, i, affected))
}

/// `Finalize`'s exact outcomes: `Pending` while the one obligation is awaiting
/// (nothing changes), otherwise `Completed` with exactly the affected slots
/// removed and the record consumed. It mints nothing and resets no counter.
spec fn finalize_observed(new: &Core, old: &Core, ticket: Ticket, completion: Completion) -> bool {
    match old.record {
        None => false,
        Some(r) => {
            &&& same_instance(new.instance, old.instance)
            &&& new.manifest == old.manifest
            &&& new.boot_id == old.boot_id
            &&& new.next_serial == old.next_serial
            &&& new.admissions == old.admissions
            &&& new.delegation_used == old.delegation_used
            &&& new.cut_revision == old.cut_revision
            &&& same_effect_key_option(new.retained, old.retained)
            &&& if record_awaits(r) {
                &&& completion == Completion::Pending
                &&& same_record_option(new.record, old.record)
                &&& new.slots@ == old.slots@
            } else {
                &&& completion == Completion::Completed
                &&& record_is_none(new.record)
                &&& new.slots@ == cleared_table(old, r.affected@)
            }
        },
    }
}

/// The invariant's frame-preserved core: the boot identity, the checked
/// manifest, the fixed geometry, and the placement, reservation, link,
/// liveness, serial and ledger facts every transition keeps. These are the
/// facts the helper lemmas read, so they are named apart from the cut's own
/// exactness, which `inv` adds.
spec fn inv_core(c: &Core) -> bool {
    &&& c.boot_id == BOOT_ID
    &&& manifest_valid(&c.manifest)
    &&& base(c.manifest.root.id) == 0
    &&& base(c.manifest.service.id) == ROOT_CAPACITY as int
    &&& domain_capacity(c.manifest.root.id) == ROOT_CAPACITY as int
    &&& domain_capacity(c.manifest.service.id) == SERVICE_CAPACITY as int
    &&& c.next_serial != 0
    &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] service_bounded(c, i))
    &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] placed_wf(c, i))
    &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] reserved_wf(c, i))
    &&& link_wf(c)
    &&& live_wf(c)
    &&& serials_distinct(c)
    &&& root_placed(c)
    &&& ledger_wf(c)
}

/// The inductive invariant preserved by every enabled transition from the
/// checked initial state: the core facts, plus that an outstanding cut's
/// affected set is still exactly its target's current lineage snapshot.
spec fn inv(c: &Core) -> bool {
    &&& inv_core(c)
    &&& cut_ledger(c)
}

/// The published form of the reachable-state invariant: a caller never holds a
/// `Core`, only a `Dispatcher`, so the statement has to be made over the
/// dispatcher itself. It is the core invariant plus the one relation the routing
/// step owns -- the provider's capture names exactly the key the core retains,
/// so the evidence the provider will later hand back is the evidence the core
/// still owns. The predicate is closed, so a caller can carry the fact across the
/// published entries without unfolding the placement, ledger and cut structure
/// under it.
pub closed spec fn dispatcher_inv(d: &Dispatcher) -> bool {
    &&& inv(&d.core)
    &&& same_effect_key_option(d.provider.captured, d.core.retained)
}

spec fn ctx_ok(c: &Core, ctx: &AuthCtx) -> bool {
    &&& same_instance(ctx.instance, c.instance)
    &&& ctx.boot_id == c.boot_id
    &&& ctx.class.bits == CORE_CLASS
    &&& (same_domain(ctx.domain, c.manifest.root) || same_domain(ctx.domain, c.manifest.service))
}

spec fn use_admissible(c: &Core, ctx: &AuthCtx, h: Handle, effect: Effect) -> bool {
    &&& ctx_ok(c, ctx)
    &&& same_instance(h.instance, c.instance)
    &&& same_domain(h.domain, ctx.domain)
    &&& h.local < domain_capacity(h.domain.id)
    &&& match grant_at(c, h.domain.id, h.local) {
        Some(g) => {
            &&& h.serial == g.serial
            &&& same_object(h.object, g.object)
            &&& same_domain(g.holder, ctx.domain)
            &&& !g.fenced
            &&& g.rights.may_use
            &&& g.scope.allows(effect)
            &&& c.admissions != u64::MAX
        },
        None => false,
    }
}

spec fn attenuate_admissible(c: &Core, ctx: &AuthCtx, parent: Handle, rights: Rights, scope: Scope) -> bool {
    &&& ctx_ok(c, ctx)
    &&& same_instance(parent.instance, c.instance)
    &&& same_domain(parent.domain, ctx.domain)
    &&& parent.local < domain_capacity(parent.domain.id)
    &&& match grant_at(c, parent.domain.id, parent.local) {
        Some(pg) => {
            &&& parent.serial == pg.serial
            &&& same_object(parent.object, pg.object)
            &&& same_domain(pg.holder, ctx.domain)
            &&& !pg.fenced
            &&& pg.rights.may_use
            &&& pg.rights.may_derive
            &&& rights.subset_of(pg.rights)
            &&& scope.subset_of(pg.scope)
            &&& c.next_serial != u64::MAX
            &&& has_free_local(c, ctx.domain.id)
        },
        None => false,
    }
}

spec fn delegate_admissible(
    c: &Core,
    ctx: &AuthCtx,
    parent: Handle,
    target: DomainId,
    destination: usize,
    rights: Rights,
    scope: Scope,
) -> bool {
    &&& ctx_ok(c, ctx)
    &&& same_instance(parent.instance, c.instance)
    &&& same_domain(parent.domain, ctx.domain)
    &&& parent.local < domain_capacity(parent.domain.id)
    &&& match grant_at(c, parent.domain.id, parent.local) {
        Some(pg) => {
            &&& parent.serial == pg.serial
            &&& same_object(parent.object, pg.object)
            &&& same_domain(pg.holder, ctx.domain)
            &&& !pg.fenced
            &&& pg.rights.may_use
            &&& pg.rights.may_derive
            &&& rights.subset_of(pg.rights)
            &&& scope.subset_of(pg.scope)
            &&& same_domain(c.manifest.permit.source, ctx.domain)
            &&& target.bits == c.manifest.permit.target.id.bits
            &&& destination < domain_capacity(c.manifest.permit.target.id)
            &&& destination == c.manifest.permit.destination
            &&& rights.subset_of(c.manifest.permit.rights)
            &&& scope.subset_of(c.manifest.permit.scope)
            &&& !c.delegation_used
            &&& c.next_serial != u64::MAX
            &&& slot_empty(c, base(c.manifest.permit.target.id) + destination)
        },
        None => false,
    }
}

/// The ordered context checks every request entry performs, reported as the
/// exact first failure. `None` means the context is accepted.
spec fn ctx_error(c: &Core, ctx: &AuthCtx) -> Option<Error> {
    if !same_instance(ctx.instance, c.instance) {
        Some(Error::Stale)
    } else if ctx.boot_id != c.boot_id {
        Some(Error::Stale)
    } else if ctx.class.bits != CORE_CLASS {
        Some(Error::Unsupported)
    } else if !(same_domain(ctx.domain, c.manifest.root)
        || same_domain(ctx.domain, c.manifest.service))
    {
        Some(Error::Denied)
    } else {
        None
    }
}

/// The ordered live-selector resolution checks one named selector performs:
/// instance, authenticated caller's exact domain incarnation, local bound,
/// exact occupancy, exact holder, then liveness. A fenced incarnation is `Stale`
/// as a live selector, before or after physical removal. The invariant's
/// `live_wf` extends the last check to the whole ancestor chain, so the checks
/// themselves never walk it.
spec fn selector_error(c: &Core, ctx: &AuthCtx, h: Handle) -> Option<Error> {
    if !same_instance(h.instance, c.instance) {
        Some(Error::Stale)
    } else if !same_domain(h.domain, ctx.domain) {
        // Deliberately before the local bound, the slot lookup and the ancestry
        // check: a foreign target is rejected without reading its slot.
        Some(Error::Denied)
    } else if !(h.local < domain_capacity(h.domain.id)) {
        Some(Error::Invalid)
    } else {
        match grant_at(c, h.domain.id, h.local) {
            None => Some(Error::Stale),
            Some(g) => {
                if !(h.serial == g.serial && same_object(h.object, g.object)) {
                    Some(Error::Stale)
                } else if !same_domain(g.holder, ctx.domain) {
                    Some(Error::Denied)
                } else if g.fenced {
                    Some(Error::Stale)
                } else {
                    None
                }
            },
        }
    }
}

/// `Retain`'s ordered checks: the context, live selector and holder, `Use` and
/// effect scope, admission exhaustion, then the one retained slot.
spec fn retain_error(c: &Core, ctx: &AuthCtx, h: Handle, effect: Effect) -> Option<Error> {
    match ctx_error(c, ctx) {
        Some(e) => Some(e),
        None => match selector_error(c, ctx, h) {
            Some(e) => Some(e),
            None => match grant_at(c, h.domain.id, h.local) {
                None => Some(Error::Stale),
                Some(g) => {
                    if !g.rights.may_use {
                        Some(Error::Denied)
                    } else if !g.scope.allows(effect) {
                        Some(Error::Denied)
                    } else if c.admissions == u64::MAX {
                        Some(Error::NoSpace)
                    } else if effect_key_is_some(c.retained) {
                        Some(Error::NoSpace)
                    } else {
                        None
                    }
                },
            },
        },
    }
}

/// A `Retain` commits exactly when no ordered check failed.
spec fn retain_admissible(c: &Core, ctx: &AuthCtx, h: Handle, effect: Effect) -> bool {
    match retain_error(c, ctx, h, effect) {
        None => true,
        Some(_) => false,
    }
}

/// The authority, scope and counter checks one synthetic admission performed,
/// plus its exact write frame: the table, serials and the ledger untouched, the
/// admission counter advanced by exactly one, and a receipt naming exactly the
/// grant and effect. `Use` and `Retain` share this frame; `Retain` adds the one
/// recorded activity and `Use` the untouched retained slot.
spec fn admission_frame(
    new: &Core,
    old: &Core,
    ctx: DomainKey,
    h: Handle,
    effect: Effect,
    receipt: UseReceipt,
) -> bool {
    match grant_at(old, h.domain.id, h.local) {
        Some(g) => {
            &&& same_domain(h.domain, ctx)
            &&& h.serial == g.serial
            &&& same_object(h.object, g.object)
            &&& same_domain(g.holder, ctx)
            &&& !g.fenced
            &&& g.rights.may_use
            &&& g.scope.allows(effect)
            &&& same_instance(receipt.grant.instance, h.instance)
            &&& same_domain(receipt.grant.domain, h.domain)
            &&& receipt.grant.local == h.local
            &&& receipt.grant.serial == h.serial
            &&& receipt.effect == effect
            &&& same_instance(new.instance, old.instance)
            &&& new.manifest == old.manifest
            &&& new.boot_id == old.boot_id
            &&& new.slots@ == old.slots@
            &&& new.next_serial == old.next_serial
            &&& new.admissions == old.admissions + 1
            &&& new.delegation_used == old.delegation_used
            &&& new.cut_revision == old.cut_revision
            &&& same_record_option(new.record, old.record)
        },
        None => false,
    }
}

/// A `Use` commits only when it records no retained activity.
spec fn use_admitted(
    new: &Core,
    old: &Core,
    ctx: DomainKey,
    h: Handle,
    effect: Effect,
    receipt: UseReceipt,
) -> bool {
    &&& admission_frame(new, old, ctx, h, effect, receipt)
    &&& same_effect_key_option(new.retained, old.retained)
}

/// The exact success frame of `Retain`: the admission frame, plus the one
/// retained slot holding this effect's full key with its new admission number.
spec fn retention_recorded(
    new: &Core,
    old: &Core,
    ctx: &AuthCtx,
    h: Handle,
    effect: Effect,
    receipt: UseReceipt,
) -> bool {
    &&& admission_frame(new, old, ctx.domain, h, effect, receipt)
    &&& match new.retained {
        Some(k) => {
            &&& same_instance(k.instance, new.instance)
            &&& same_object(k.object, h.object)
            &&& same_key(k.grant, receipt.grant)
            &&& k.kind == effect
            &&& k.number == new.admissions
        },
        None => false,
    }
}

impl Core {
    /// The lowest empty local of `d`, in the baseline's first-free order. The
    /// three explicit steps are exactly `first_free`; the table capacities are
    /// fixed at three and two, so there is no unbounded scan.
    fn first_free_local(&self, d: DomainId) -> (r: Option<usize>)
        ensures r == first_free(self, d)
    {
        let b = base_exec(d);
        let cap = domain_capacity_exec(d);
        assert(b as int == base(d));
        assert(cap as int == domain_capacity(d));
        if b < TOTAL_SLOTS && self.slot_empty_at(b) {
            return Some(0);
        }
        if cap > 1 && b + 1 < TOTAL_SLOTS && self.slot_empty_at(b + 1) {
            return Some(1);
        }
        if cap > 2 && b + 2 < TOTAL_SLOTS && self.slot_empty_at(b + 2) {
            return Some(2);
        }
        None
    }

    /// Executable form of `slot_empty`. The index is a table index, not a local.
    fn slot_empty_at(&self, idx: usize) -> (r: bool)
        requires (idx as int) < TOTAL_SLOTS
        ensures r == slot_empty(self, idx as int)
    {
        match self.slots[idx] {
            SlotEntry::Empty => true,
            _ => false,
        }
    }

    /// Resolve a grant key to the exact grant it names, if the key is exact.
    fn resolve_key(&self, k: GrantKey) -> (r: Option<Grant>)
        ensures r == key_resolve(self, k)
    {
        if !is_same_instance(k.instance, self.instance) {
            return None;
        }
        if k.local >= domain_capacity_exec(k.domain.id) {
            return None;
        }
        let b = base_exec(k.domain.id);
        assert(b + k.local < TOTAL_SLOTS) by {
            if k.domain.id.bits == DomainId::ROOT.bits {
                assert(base(k.domain.id) == 0);
                assert(domain_capacity(k.domain.id) == ROOT_CAPACITY as int);
            } else {
                assert(base(k.domain.id) == ROOT_CAPACITY as int);
                assert(domain_capacity(k.domain.id) == SERVICE_CAPACITY as int);
                assert(ROOT_CAPACITY as int + SERVICE_CAPACITY as int == TOTAL_SLOTS);
            }
        }
        match self.slots[base_exec(k.domain.id) + k.local] {
            SlotEntry::Grant(g) => {
                if g.serial == k.serial && same_domain_exec(k.domain, g.holder) {
                    Some(g)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Whether the grant named by `k` is the anchor itself or one of its exact
    /// descendants. The walk follows stored parent links and is bounded by the
    /// strictly decreasing serial: every link names an older grant, so the walk
    /// from a key with serial `s` takes at most `s` steps. A link that does not
    /// name an older grant stops the walk with "no", exactly as the contract's
    /// guard does, so no honest chain is ever truncated and no broken one is
    /// followed.
    fn descends_from(&self, anchor: GrantKey, k: GrantKey) -> (r: bool)
        ensures r == descendant_or_self(self, anchor, k)
    {
        let mut cur = k;
        loop
            invariant
                reach_serial(self, anchor, k, k.serial as nat)
                    == reach_serial(self, anchor, cur, cur.serial as nat),
            decreases cur.serial as nat,
        {
            if same_key_exec(cur, anchor) {
                assert(reach_serial(self, anchor, cur, cur.serial as nat));
                return true;
            }
            assert(!same_key(cur, anchor));
            if cur.serial == 0 {
                assert(!reach_serial(self, anchor, cur, 0));
                return false;
            }
            match self.resolve_key(cur) {
                Some(g) => match g.parent {
                    Some(p) => {
                        if p.serial < cur.serial {
                            assert(reach_serial(self, anchor, cur, cur.serial as nat)
                                == reach_serial(self, anchor, p, p.serial as nat));
                            cur = p;
                        } else {
                            assert(!reach_serial(self, anchor, cur, cur.serial as nat));
                            return false;
                        }
                    },
                    None => {
                        assert(!reach_serial(self, anchor, cur, cur.serial as nat));
                        return false;
                    }
                },
                None => {
                    assert(!reach_serial(self, anchor, cur, cur.serial as nat));
                    return false;
                }
            }
        }
    }

    /// One snapshot entry, resolved from the table at this index: the key of a
    /// grant in the anchor's inclusive lineage, and empty for every other entry.
    fn lineage_at(&self, i: usize, anchor: GrantKey) -> (r: Option<GrantKey>)
        requires (i as int) < TOTAL_SLOTS
        ensures r == lineage_key(self, anchor, i as int)
    {
        match self.slots[i] {
            SlotEntry::Grant(g) => {
                assert(slot_grant(self, i as int) == Some(g));
                let k = grant_key_exec(self, g);
                if self.descends_from(anchor, k) {
                    Some(k)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// The exact lineage snapshot of `anchor`: every placed grant in its
    /// inclusive lineage, at its own table index, and nothing else.
    fn lineage_snapshot_of(&self, anchor: GrantKey) -> (r: [Option<GrantKey>; TOTAL_SLOTS])
        ensures r@ =~= lineage_snapshot(self, anchor)
    {
        let a: [Option<GrantKey>; TOTAL_SLOTS] = [
            self.lineage_at(0, anchor),
            self.lineage_at(1, anchor),
            self.lineage_at(2, anchor),
            self.lineage_at(3, anchor),
            self.lineage_at(4, anchor),
        ];
        assert(a@ =~= lineage_snapshot(self, anchor));
        a
    }

    /// One entry of the post-cut table: a grant the snapshot names is fenced,
    /// every other entry keeps its exact contents.
    fn fenced_entry_at(&self, i: usize, affected: &[Option<GrantKey>; TOTAL_SLOTS]) -> (r: SlotEntry)
        requires (i as int) < TOTAL_SLOTS
        ensures r == fenced_entry(self, i as int, affected@)
    {
        match self.slots[i] {
            SlotEntry::Grant(g) => match affected[i] {
                Some(k) => {
                    let gk = grant_key_exec(self, g);
                    if same_key_exec(k, gk) {
                        SlotEntry::Grant(fence_exec(g))
                    } else {
                        SlotEntry::Grant(g)
                    }
                }
                None => SlotEntry::Grant(g),
            },
            other => other,
        }
    }

    /// One entry of the post-finalization table: a grant the record's affected
    /// set owns is removed, every other entry keeps its exact contents.
    fn cleared_entry_at(&self, i: usize, affected: &[Option<GrantKey>; TOTAL_SLOTS]) -> (r: SlotEntry)
        requires (i as int) < TOTAL_SLOTS
        ensures r == cleared_entry(self, i as int, affected@)
    {
        match self.slots[i] {
            SlotEntry::Grant(g) => match affected[i] {
                Some(k) => {
                    let gk = grant_key_exec(self, g);
                    if same_key_exec(k, gk) {
                        SlotEntry::Empty
                    } else {
                        SlotEntry::Grant(g)
                    }
                }
                None => SlotEntry::Grant(g),
            },
            other => other,
        }
    }

    /// The one retained-effect slot is occupied.
    fn retained_occupied(&self) -> (r: bool)
        ensures r == effect_key_is_some(self.retained)
    {
        match self.retained {
            Some(_) => true,
            None => false,
        }
    }

    fn valid_domain(&self, d: DomainKey) -> (r: bool)
        ensures r == (same_domain(d, self.manifest.root) || same_domain(d, self.manifest.service))
    {
        same_domain_exec(d, self.manifest.root) || same_domain_exec(d, self.manifest.service)
    }

    /// Admit one synthetic effect through one grant.
    ///
    /// Success is non-vacuous: the executable witness in `successful_scenario`
    /// proves the fixed manifest admits `READ` through the root, the attenuated
    /// child and the delegated child. No successful use widens rights or scope.
    fn use_grant(&mut self, ctx: &AuthCtx, h: Handle, effect: Effect) -> (r: Result<UseReceipt, Error>)
        ensures
            r.is_ok() == use_admissible(old(self), ctx, h, effect),
            match r {
                Ok(receipt) => use_admitted(final(self), old(self), ctx.domain, h, effect, receipt),
                Err(_) => unchanged(final(self), old(self)),
            }
    {
        if !is_same_instance(ctx.instance, self.instance) {
            return Err(Error::Stale);
        }
        if ctx.boot_id != self.boot_id {
            return Err(Error::Stale);
        }
        if ctx.class.bits != CORE_CLASS {
            return Err(Error::Unsupported);
        }
        if !self.valid_domain(ctx.domain) {
            return Err(Error::Denied);
        }
        if !is_same_instance(h.instance, self.instance) {
            return Err(Error::Stale);
        }
        if h.domain.id.bits != ctx.domain.id.bits || h.domain.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if h.local >= domain_capacity_exec(h.domain.id) {
            return Err(Error::Invalid);
        }
        let g = match self.slots[base_exec(h.domain.id) + h.local] {
            SlotEntry::Grant(g) => g,
            _ => { return Err(Error::Stale); }
        };
        assert(grant_at(self, h.domain.id, h.local) == Some(g));
        if h.serial != g.serial || h.object.id != g.object.id || h.object.inc != g.object.inc {
            return Err(Error::Stale);
        }
        if g.holder.id.bits != ctx.domain.id.bits || g.holder.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        // Liveness: an exact but fenced incarnation is stale as a selector. The
        // inductive invariant bounds this to the node itself: no live grant can
        // hang below a fenced one.
        if g.fenced {
            return Err(Error::Stale);
        }
        if !g.rights.may_use {
            return Err(Error::Denied);
        }
        if !g.scope.allows_effect(effect) {
            return Err(Error::Denied);
        }
        if self.admissions == u64::MAX {
            return Err(Error::NoSpace);
        }
        assert(grant_at(self, h.domain.id, h.local) == Some(g));
        assert(h.domain.id.bits == ctx.domain.id.bits);
        assert(h.domain.inc == ctx.domain.inc);
        assert(h.serial == g.serial);
        assert(h.object.id == g.object.id);
        assert(h.object.inc == g.object.inc);
        assert(g.holder.id.bits == ctx.domain.id.bits);
        assert(g.holder.inc == ctx.domain.inc);
        assert(g.rights.may_use);
        assert(g.scope.allows(effect));
        let n = self.admissions + 1;
        self.admissions = n;
        let receipt = UseReceipt {
            grant: GrantKey {
                instance: ctx.instance,
                domain: ctx.domain,
                local: h.local,
                serial: h.serial,
            },
            effect,
        };
        assert(use_admitted(self, old(self), ctx.domain, h, effect, receipt));
        Ok(receipt)
    }

    /// Admit one synthetic effect and record it as the single outstanding
    /// activity the fixture provider may later settle. The context, live
    /// selector and holder, `Use` right, scope and admission counter checks are
    /// exactly `Use`'s; the one retained slot is the only difference. The call
    /// returns the same admission observation `Use` returns and nothing else.
    fn retain(&mut self, ctx: &AuthCtx, h: Handle, effect: Effect) -> (r: Result<UseReceipt, Error>)
        ensures
            r.is_ok() == retain_admissible(old(self), ctx, h, effect),
            match r {
                Ok(receipt) => retention_recorded(final(self), old(self), ctx, h, effect, receipt),
                Err(e) => unchanged(final(self), old(self))
                    && retain_error(old(self), ctx, h, effect) == Some(e),
            }
    {
        if !is_same_instance(ctx.instance, self.instance) {
            return Err(Error::Stale);
        }
        if ctx.boot_id != self.boot_id {
            return Err(Error::Stale);
        }
        if ctx.class.bits != CORE_CLASS {
            return Err(Error::Unsupported);
        }
        if !self.valid_domain(ctx.domain) {
            return Err(Error::Denied);
        }
        if !is_same_instance(h.instance, self.instance) {
            return Err(Error::Stale);
        }
        if h.domain.id.bits != ctx.domain.id.bits || h.domain.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if h.local >= domain_capacity_exec(h.domain.id) {
            return Err(Error::Invalid);
        }
        let g = match self.slots[base_exec(h.domain.id) + h.local] {
            SlotEntry::Grant(g) => g,
            _ => { return Err(Error::Stale); }
        };
        assert(grant_at(self, h.domain.id, h.local) == Some(g));
        if h.serial != g.serial || h.object.id != g.object.id || h.object.inc != g.object.inc {
            return Err(Error::Stale);
        }
        if g.holder.id.bits != ctx.domain.id.bits || g.holder.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        // An exact but fenced incarnation is stale as a live selector; the
        // invariant bounds this to the node itself, because no live grant can
        // hang below a fenced one.
        if g.fenced {
            return Err(Error::Stale);
        }
        if !g.rights.may_use {
            return Err(Error::Denied);
        }
        if !g.scope.allows_effect(effect) {
            return Err(Error::Denied);
        }
        if self.admissions == u64::MAX {
            return Err(Error::NoSpace);
        }
        // One retained effect per core, and an occupied slot is not freed by
        // fencing: a fenced outstanding activity still owns the slot.
        if self.retained_occupied() {
            return Err(Error::NoSpace);
        }
        assert(retain_error(old(self), ctx, h, effect) == None);
        assert(grant_at(self, h.domain.id, h.local) == Some(g));
        let n = self.admissions + 1;
        self.admissions = n;
        let key = EffectKey {
            instance: ctx.instance,
            object: g.object,
            grant: GrantKey {
                instance: ctx.instance,
                domain: ctx.domain,
                local: h.local,
                serial: h.serial,
            },
            kind: effect,
            number: n,
        };
        self.retained = Some(key);
        let receipt = UseReceipt { grant: key.grant, effect };
        assert(retention_recorded(self, old(self), ctx, h, effect, receipt));
        Ok(receipt)
    }

    /// Cut authority at an exact target. In one step the revoker and target are
    /// resolved, the target's inclusive lineage is snapshotted, exactly those
    /// grants are fenced, the one record is installed and a ticket is returned.
    /// No grant is removed and the outstanding effect is untouched.
    fn begin_revoke(
        &mut self,
        ctx: &AuthCtx,
        revoker: Handle,
        target: Handle,
        disposition: Disposition,
    ) -> (r: Result<Ticket, Error>)
        ensures
            r.is_ok() == begin_revoke_admissible(old(self), ctx, revoker, target, disposition),
            match r {
                Ok(ticket) => revoke_started(final(self), old(self), ctx, target, ticket),
                Err(e) => unchanged(final(self), old(self))
                    && begin_revoke_error(old(self), ctx, revoker, target, disposition) == Some(e),
            }
    {
        if !is_same_instance(ctx.instance, self.instance) {
            return Err(Error::Stale);
        }
        if ctx.boot_id != self.boot_id {
            return Err(Error::Stale);
        }
        if ctx.class.bits != CORE_CLASS {
            return Err(Error::Unsupported);
        }
        if !self.valid_domain(ctx.domain) {
            return Err(Error::Denied);
        }
        // The revoker: the same ordered live-selector resolution every grant
        // authority check performs.
        if !is_same_instance(revoker.instance, self.instance) {
            return Err(Error::Stale);
        }
        if revoker.domain.id.bits != ctx.domain.id.bits || revoker.domain.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if revoker.local >= domain_capacity_exec(revoker.domain.id) {
            return Err(Error::Invalid);
        }
        let rg = match self.slots[base_exec(revoker.domain.id) + revoker.local] {
            SlotEntry::Grant(g) => g,
            _ => { return Err(Error::Stale); }
        };
        assert(grant_at(self, revoker.domain.id, revoker.local) == Some(rg));
        if revoker.serial != rg.serial
            || revoker.object.id != rg.object.id
            || revoker.object.inc != rg.object.inc
        {
            return Err(Error::Stale);
        }
        if rg.holder.id.bits != ctx.domain.id.bits || rg.holder.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if rg.fenced {
            return Err(Error::Stale);
        }
        // Revoke is checked here and nowhere else: it authorizes no data access.
        if !rg.rights.may_revoke {
            return Err(Error::Denied);
        }
        // The target: the same ordered selector checks, so a same-instance
        // foreign target is denied before its slot is read at all.
        if !is_same_instance(target.instance, self.instance) {
            return Err(Error::Stale);
        }
        if target.domain.id.bits != ctx.domain.id.bits || target.domain.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if target.local >= domain_capacity_exec(target.domain.id) {
            return Err(Error::Invalid);
        }
        let tg = match self.slots[base_exec(target.domain.id) + target.local] {
            SlotEntry::Grant(g) => g,
            _ => { return Err(Error::Stale); }
        };
        assert(grant_at(self, target.domain.id, target.local) == Some(tg));
        if target.serial != tg.serial
            || target.object.id != tg.object.id
            || target.object.inc != tg.object.inc
        {
            return Err(Error::Stale);
        }
        if tg.holder.id.bits != ctx.domain.id.bits || tg.holder.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if tg.fenced {
            return Err(Error::Stale);
        }
        let rkey = grant_key_exec(self, rg);
        let tkey = grant_key_exec(self, tg);
        // The target must lie in the revoker's inclusive subtree. Traversal
        // follows exact parent links across holders, so this closure includes
        // grants held by the other domain.
        if !self.descends_from(rkey, tkey) {
            return Err(Error::Denied);
        }
        if record_is_some_exec(self.record) {
            return Err(Error::Busy);
        }
        if self.cut_revision == u64::MAX {
            return Err(Error::NoSpace);
        }
        // Request-local cancellation, sampled after every other check.
        if disposition.cancel_requested() {
            return Err(Error::Cancelled);
        }
        assert(begin_revoke_error(old(self), ctx, revoker, target, disposition) == None);

        // Commit. Every capacity was checked above, so taking the cut needs no
        // later allocation: the snapshot is the fixed table's own shape.
        let revision = self.cut_revision + 1;
        let affected = self.lineage_snapshot_of(tkey);
        let dependency = match self.retained {
            Some(k) => {
                if snapshot_has_exec(&affected, k.grant) {
                    Some(Dependency { key: k, satisfied: false })
                } else {
                    None
                }
            }
            None => None,
        };
        let cut: [SlotEntry; TOTAL_SLOTS] = [
            self.fenced_entry_at(0, &affected),
            self.fenced_entry_at(1, &affected),
            self.fenced_entry_at(2, &affected),
            self.fenced_entry_at(3, &affected),
            self.fenced_entry_at(4, &affected),
        ];
        let record = RetirementRecord {
            instance: ctx.instance,
            target: tkey,
            object: tg.object,
            revision,
            observer: ctx.domain,
            affected,
            dependency,
        };
        self.slots = cut;
        self.cut_revision = revision;
        self.record = Some(record);
        assert(self.slots@ =~= cut_table(old(self), record.affected@));
        let ticket = Ticket {
            instance: ctx.instance,
            target: tkey,
            object: tg.object,
            revision,
            observer: ctx.domain,
        };
        assert(revoke_started(self, old(self), ctx, target, ticket));
        Ok(ticket)
    }

    /// Observe the one recorded obligation. Read-only: `Pending` while the
    /// snapshotted effect is still outstanding, `Ready` once nothing it
    /// snapshotted is. `Ready` frees nothing.
    fn poll(&mut self, ctx: &AuthCtx, ticket: Ticket) -> (r: Result<Progress, Error>)
        ensures
            r.is_ok() == poll_admissible(old(self), ctx, ticket),
            match r {
                Ok(p) => poll_observed(final(self), old(self), p),
                Err(e) => unchanged(final(self), old(self))
                    && poll_error(old(self), ctx, ticket) == Some(e),
            }
    {
        if !is_same_instance(ctx.instance, self.instance) {
            return Err(Error::Stale);
        }
        if ctx.boot_id != self.boot_id {
            return Err(Error::Stale);
        }
        if ctx.class.bits != CORE_CLASS {
            return Err(Error::Unsupported);
        }
        if !self.valid_domain(ctx.domain) {
            return Err(Error::Denied);
        }
        if !is_same_instance(ticket.instance, self.instance) {
            return Err(Error::Stale);
        }
        // Only the original observer may poll, checked before the record is
        // looked at.
        if ticket.observer.id.bits != ctx.domain.id.bits || ticket.observer.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        let rec = match self.record {
            Some(rec) => rec,
            None => { return Err(Error::Stale); }
        };
        if !same_key_exec(rec.target, ticket.target)
            || !is_same_instance(rec.instance, ticket.instance)
            || rec.revision != ticket.revision
            || rec.object.id != ticket.object.id
            || rec.object.inc != ticket.object.inc
            || rec.observer.id.bits != ticket.observer.id.bits
            || rec.observer.inc != ticket.observer.inc
        {
            return Err(Error::Stale);
        }
        let progress = match rec.dependency {
            Some(d) => if d.satisfied { Progress::Ready } else { Progress::Pending },
            None => Progress::Ready,
        };
        assert(poll_observed(self, old(self), progress));
        Ok(progress)
    }

    /// Private retirement entry: sealed provider evidence ends exactly the
    /// activity the evidence names. It clears the retained slot and marks a
    /// recorded obligation on that same key `Satisfied`; a wrong, replayed or
    /// already-ended key is `Stale` and changes neither slot nor record.
    fn deliver_done(&mut self, done: SyntheticDone) -> (r: Result<(), Error>)
        ensures
            r.is_ok() == done_matches(old(self), done.key),
            match r {
                Ok(_) => activity_ended(final(self), old(self), done.key),
                Err(e) => unchanged(final(self), old(self)) && e == Error::Stale,
            },
            inv(old(self)) ==> inv(final(self)),
    {
        broadcast use done_preserves_inv, unchanged_preserves_inv;
        let key = done.key;
        if !same_effect_key_option_exec(self.retained, Some(key)) {
            return Err(Error::Stale);
        }
        // End exactly that activity. The key came from the provider's capture at
        // retention, never from the current slot, so an affected grant that has
        // since been fenced or removed cannot be confused for a live one.
        self.retained = None;
        match self.record {
            Some(r) => match r.dependency {
                Some(d) => {
                    if same_effect_key_exec(d.key, key) && !d.satisfied {
                        self.record = Some(RetirementRecord {
                            dependency: Some(Dependency { key: d.key, satisfied: true }),
                            ..r
                        });
                    }
                },
                None => {}
            },
            None => {},
        }
        assert(activity_ended(self, old(self), key));
        Ok(())
    }

    /// Private finalizer: match the exact current ticket, then either report
    /// `Pending` while the one obligation is awaiting, or remove exactly the
    /// fenced grants in the record's affected set, consume the record and report
    /// `Completed`. It mints no grant, admits nothing and needs no fresh number.
    fn finalize(&mut self, ticket: Ticket) -> (r: Result<Completion, Error>)
        ensures
            r.is_ok() == finalize_admissible(old(self), ticket),
            match r {
                Ok(c) => finalize_observed(final(self), old(self), ticket, c),
                Err(e) => unchanged(final(self), old(self)) && e == Error::Stale,
            },
            inv(old(self)) ==> inv(final(self)),
    {
        broadcast use finalize_preserves_inv, unchanged_preserves_inv;
        let rec = match self.record {
            Some(r) => r,
            None => {
                return Err(Error::Stale);
            },
        };
        if !is_same_instance(rec.instance, ticket.instance)
            || !same_key_exec(rec.target, ticket.target)
            || !same_object_exec(rec.object, ticket.object)
            || rec.revision != ticket.revision
            || !same_domain_exec(rec.observer, ticket.observer)
        {
            return Err(Error::Stale);
        }
        assert(finalize_error(old(self), ticket) == None);
        // Readiness is checked before anything is removed: an awaiting
        // obligation, or one a late completion has already satisfied, decides
        // between `Pending` and `Completed`.
        match rec.dependency {
            Some(d) => {
                if !d.satisfied {
                    assert(finalize_observed(self, old(self), ticket, Completion::Pending));
                    return Ok(Completion::Pending);
                }
            },
            None => {},
        }
        let affected = rec.affected;
        let cleared: [SlotEntry; TOTAL_SLOTS] = [
            self.cleared_entry_at(0, &affected),
            self.cleared_entry_at(1, &affected),
            self.cleared_entry_at(2, &affected),
            self.cleared_entry_at(3, &affected),
            self.cleared_entry_at(4, &affected),
        ];
        self.slots = cleared;
        self.record = None;
        assert(self.slots@ =~= cleared_table(old(self), rec.affected@));
        assert(finalize_observed(self, old(self), ticket, Completion::Completed));
        Ok(Completion::Completed)
    }

    /// Install a same-domain child with rights/scope no broader than the parent.
    fn attenuate(&mut self, ctx: &AuthCtx, parent: Handle, rights: Rights, scope: Scope) -> (r: Result<Handle, Error>)
        ensures
            r.is_ok() == attenuate_admissible(old(self), ctx, parent, rights, scope),
            match r {
                Ok(h) => {
                    &&& child_installed(final(self), h, parent, ctx.domain, rights, scope)
                    &&& old_parent_ok(old(self), parent, rights, scope)
                    &&& same_instance(final(self).instance, old(self).instance)
                    &&& final(self).manifest == old(self).manifest
                    &&& final(self).boot_id == old(self).boot_id
                    &&& h.serial == old(self).next_serial
                    &&& final(self).next_serial == old(self).next_serial + 1
                    &&& final(self).admissions == old(self).admissions
                    &&& final(self).delegation_used == old(self).delegation_used
                    &&& final(self).cut_revision == old(self).cut_revision
                    &&& same_record_option(final(self).record, old(self).record)
                    &&& same_effect_key_option(final(self).retained, old(self).retained)
                    &&& old(self).slots[base(ctx.domain.id) + h.local] == SlotEntry::Empty
                    &&& only_slot_changed(old(self).slots@, final(self).slots@, base(ctx.domain.id) + h.local)
                },
                Err(_) => unchanged(final(self), old(self)),
            }
    {
        if !is_same_instance(ctx.instance, self.instance) {
            return Err(Error::Stale);
        }
        if ctx.boot_id != self.boot_id {
            return Err(Error::Stale);
        }
        if ctx.class.bits != CORE_CLASS {
            return Err(Error::Unsupported);
        }
        if !self.valid_domain(ctx.domain) {
            return Err(Error::Denied);
        }
        if !is_same_instance(parent.instance, self.instance) {
            return Err(Error::Stale);
        }
        if parent.domain.id.bits != ctx.domain.id.bits || parent.domain.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if parent.local >= domain_capacity_exec(parent.domain.id) {
            return Err(Error::Invalid);
        }
        let pg = match self.slots[base_exec(parent.domain.id) + parent.local] {
            SlotEntry::Grant(g) => g,
            _ => { return Err(Error::Stale); }
        };
        assert(grant_at(self, parent.domain.id, parent.local) == Some(pg));
        if parent.serial != pg.serial || parent.object.id != pg.object.id || parent.object.inc != pg.object.inc {
            return Err(Error::Stale);
        }
        if pg.holder.id.bits != ctx.domain.id.bits || pg.holder.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if pg.fenced {
            return Err(Error::Stale);
        }
        // C3 admits derive/delegate only from a parent that may both use and
        // derive. The conjunctive rule is what keeps a derive-only grant from
        // minting children or consuming the delegation permit.
        if !pg.rights.may_use || !pg.rights.may_derive {
            return Err(Error::Denied);
        }
        if !rights.is_subset_of(pg.rights) || !scope.is_subset_of(pg.scope) {
            return Err(Error::Denied);
        }
        if self.next_serial == u64::MAX {
            return Err(Error::NoSpace);
        }
        let base = base_exec(ctx.domain.id);
        assert(base < TOTAL_SLOTS);
        let local = match self.first_free_local(ctx.domain.id) {
            Some(l) => l,
            None => { return Err(Error::NoSpace); }
        };
        assert((local as int) < domain_capacity(ctx.domain.id));
        assert(slot_empty(self, (base as int) + (local as int)));
        let idx = base + local;
        assert(idx < TOTAL_SLOTS);
        let serial = self.next_serial;
        let child = Grant {
            holder: ctx.domain,
            local,
            object: pg.object,
            parent: Some(GrantKey {
                instance: ctx.instance,
                domain: parent.domain,
                local: parent.local,
                serial: parent.serial,
            }),
            rights,
            scope,
            serial,
            fenced: false,
        };
        self.slots[idx] = SlotEntry::Grant(child);
        self.next_serial = serial + 1;
        let h = Handle { instance: ctx.instance, domain: ctx.domain, local, serial, object: pg.object };
        assert(grant_at(self, h.domain.id, h.local) == Some(child));
        assert(child_installed(self, h, parent, ctx.domain, rights, scope));
        assert(only_slot_changed(old(self).slots@, self.slots@, idx as int));
        Ok(h)
    }

    /// Install the one bootstrap-preauthorized cross-domain child.
    fn delegate(
        &mut self,
        ctx: &AuthCtx,
        parent: Handle,
        target: DomainId,
        destination: usize,
        rights: Rights,
        scope: Scope,
    ) -> (r: Result<Handle, Error>)
        ensures
            r.is_ok() == delegate_admissible(old(self), ctx, parent, target, destination, rights, scope),
            match r {
                Ok(h) => {
                    &&& child_installed(final(self), h, parent, final(self).manifest.permit.target, rights, scope)
                    &&& old_parent_ok(old(self), parent, rights, scope)
                    &&& h.domain.id.bits == final(self).manifest.permit.target.id.bits
                    &&& h.domain.inc == final(self).manifest.permit.target.inc
                    &&& h.local == destination
                    &&& same_instance(final(self).instance, old(self).instance)
                    &&& final(self).manifest == old(self).manifest
                    &&& final(self).boot_id == old(self).boot_id
                    &&& h.serial == old(self).next_serial
                    &&& final(self).delegation_used == true
                    &&& final(self).next_serial == old(self).next_serial + 1
                    &&& final(self).admissions == old(self).admissions
                    &&& final(self).cut_revision == old(self).cut_revision
                    &&& same_record_option(final(self).record, old(self).record)
                    &&& same_effect_key_option(final(self).retained, old(self).retained)
                    &&& old(self).slots[base(final(self).manifest.permit.target.id) + destination] == SlotEntry::Empty
                    &&& only_slot_changed(old(self).slots@, final(self).slots@, base(final(self).manifest.permit.target.id) + destination)
                    &&& rights.subset_of(final(self).manifest.permit.rights)
                    &&& scope.subset_of(final(self).manifest.permit.scope)
                },
                Err(_) => unchanged(final(self), old(self)),
            }
    {
        if !is_same_instance(ctx.instance, self.instance) {
            return Err(Error::Stale);
        }
        if ctx.boot_id != self.boot_id {
            return Err(Error::Stale);
        }
        if ctx.class.bits != CORE_CLASS {
            return Err(Error::Unsupported);
        }
        if !self.valid_domain(ctx.domain) {
            return Err(Error::Denied);
        }
        if !is_same_instance(parent.instance, self.instance) {
            return Err(Error::Stale);
        }
        if parent.domain.id.bits != ctx.domain.id.bits || parent.domain.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if parent.local >= domain_capacity_exec(parent.domain.id) {
            return Err(Error::Invalid);
        }
        let pg = match self.slots[base_exec(parent.domain.id) + parent.local] {
            SlotEntry::Grant(g) => g,
            _ => { return Err(Error::Stale); }
        };
        assert(grant_at(self, parent.domain.id, parent.local) == Some(pg));
        if parent.serial != pg.serial || parent.object.id != pg.object.id || parent.object.inc != pg.object.inc {
            return Err(Error::Stale);
        }
        if pg.holder.id.bits != ctx.domain.id.bits || pg.holder.inc != ctx.domain.inc {
            return Err(Error::Denied);
        }
        if pg.fenced {
            return Err(Error::Stale);
        }
        if !pg.rights.may_use || !pg.rights.may_derive {
            return Err(Error::Denied);
        }
        if !rights.is_subset_of(pg.rights) || !scope.is_subset_of(pg.scope) {
            return Err(Error::Denied);
        }
        if !same_domain_exec(self.manifest.permit.source, ctx.domain) {
            return Err(Error::Denied);
        }
        if target.bits != self.manifest.permit.target.id.bits {
            return Err(Error::Denied);
        }
        if destination >= domain_capacity_exec(self.manifest.permit.target.id) {
            return Err(Error::Invalid);
        }
        if destination != self.manifest.permit.destination {
            return Err(Error::Denied);
        }
        if !rights.is_subset_of(self.manifest.permit.rights) || !scope.is_subset_of(self.manifest.permit.scope) {
            return Err(Error::Denied);
        }
        if self.delegation_used {
            return Err(Error::Denied);
        }
        if self.next_serial == u64::MAX {
            return Err(Error::NoSpace);
        }
        let dbase = base_exec(self.manifest.permit.target.id);
        assert(dbase < TOTAL_SLOTS);
        assert(dbase + destination < TOTAL_SLOTS);
        let idx = dbase + destination;
        match self.slots[idx] {
            SlotEntry::Empty => {}
            _ => { return Err(Error::NoSpace); }
        }
        let serial = self.next_serial;
        let child = Grant {
            holder: self.manifest.permit.target,
            local: destination,
            object: pg.object,
            parent: Some(GrantKey {
                instance: ctx.instance,
                domain: parent.domain,
                local: parent.local,
                serial: parent.serial,
            }),
            rights,
            scope,
            serial,
            fenced: false,
        };
        self.slots[idx] = SlotEntry::Grant(child);
        self.next_serial = serial + 1;
        self.delegation_used = true;
        let h = Handle {
            instance: ctx.instance,
            domain: self.manifest.permit.target,
            local: destination,
            serial,
            object: pg.object,
        };
        assert(grant_at(self, h.domain.id, h.local) == Some(child));
        assert(child_installed(self, h, parent, self.manifest.permit.target, rights, scope));
        assert(only_slot_changed(old(self).slots@, self.slots@, idx as int));
        Ok(h)
    }

    fn dispatch(&mut self, ctx: &AuthCtx, request: Request) -> (r: Result<Response, Error>)
        ensures
            // The reachable-state bridge: whichever request arrives, the step
            // either refuses before touching the core or commits through a
            // transition whose frame preserves the inductive invariant, so a
            // client that can only reach the core through these entries can
            // never move it out of the invariant.
            inv(old(self)) ==> inv(final(self)),
            // Every refusal leaves the whole core unchanged, including the
            // pre-lookup context checks: the wrapper's error frame reads this.
            r.is_err() ==> unchanged(final(self), old(self)),
            // Exactly one outcome moves the retained key. Every other step,
            // refusal included, pins it.
            committed_retention(r) || same_effect_key_option(final(self).retained, old(self).retained),
            // And that outcome answers exactly a successful `Retain`: the routing
            // step's capture gate is this predicate, not an inspection.
            committed_retention(r) == match request {
                Request::Retain { .. } => r.is_ok(),
                _ => false,
            },
    {
        // The lifting lemmas are broadcast here and nowhere else: each arm's own
        // postcondition supplies the frame term that instantiates one, so the
        // invariant is carried by the transitions rather than by a hand-written
        // hypothesis.
        broadcast use install_preserves_inv, exec_install_preserves_inv, attenuate_has_no_service_local,
            retain_preserves_inv, unchanged_preserves_inv, use_preserves_inv, revoke_preserves_inv;
        if !is_same_instance(ctx.instance, self.instance) {
            return Err(Error::Stale);
        }
        if ctx.boot_id != self.boot_id {
            return Err(Error::Stale);
        }
        if ctx.class.bits != CORE_CLASS {
            return Err(Error::Unsupported);
        }
        if !self.valid_domain(ctx.domain) {
            return Err(Error::Denied);
        }
        match request {
            Request::Use { handle, effect } => match self.use_grant(ctx, handle, effect) {
                Ok(receipt) => Ok(Response::Used(receipt)),
                Err(e) => Err(e),
            },
            Request::Retain { handle, effect } => match self.retain(ctx, handle, effect) {
                Ok(receipt) => Ok(Response::Retained(receipt)),
                Err(e) => Err(e),
            },
            Request::BeginRevoke { revoker, target, disposition } => {
                match self.begin_revoke(ctx, revoker, target, disposition) {
                    Ok(ticket) => Ok(Response::Started(ticket)),
                    Err(e) => Err(e),
                }
            },
            Request::Poll { ticket } => match self.poll(ctx, ticket) {
                Ok(progress) => Ok(Response::Progress(progress)),
                Err(e) => Err(e),
            },
            Request::Attenuate { parent, rights, scope } => match self.attenuate(ctx, parent, rights, scope) {
                Ok(h) => Ok(Response::Attenuated(h)),
                Err(e) => Err(e),
            },
            Request::Delegate { parent, target, destination, rights, scope } => {
                match self.delegate(ctx, parent, target, destination, rights, scope) {
                    Ok(h) => Ok(Response::Delegated(h)),
                    Err(e) => Err(e),
                }
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Public requests and fixed entries
// ---------------------------------------------------------------------------

#[allow(inconsistent_fields)]
pub enum Request {
    Use { handle: Handle, effect: Effect },
    /// `Use`, plus recording the effect as the one outstanding activity.
    Retain { handle: Handle, effect: Effect },
    Attenuate { parent: Handle, rights: Rights, scope: Scope },
    Delegate { parent: Handle, target: DomainId, destination: usize, rights: Rights, scope: Scope },
    /// Cut authority at the target. `revoker` must be live with `Revoke`; the
    /// target must be a live node in the caller's namespace and in the revoker's
    /// inclusive subtree. `disposition` is request-local.
    BeginRevoke { revoker: Handle, target: Handle, disposition: Disposition },
    /// Observe the one recorded obligation. Read-only.
    Poll { ticket: Ticket },
}

pub enum Response {
    Used(UseReceipt),
    Retained(UseReceipt),
    Attenuated(Handle),
    Delegated(Handle),
    Started(Ticket),
    Progress(Progress),
}

/// The one outcome of `Core::dispatch` that moves the retained key, and the one
/// condition the private routing step captures the provider's key on. Stated as
/// a predicate so the routing step's gate and the core's frame can be compared
/// by the prover instead of by inspection.
spec fn committed_retention(r: Result<Response, Error>) -> bool {
    match r {
        Ok(Response::Retained(_)) => true,
        _ => false,
    }
}

/// The host model's composition-root entry. It installs the fixed synthetic
/// manifest through the private one-time token; it takes no caller-supplied
/// manifest, domain, object or rights. In an image the C1 entry calls this once.
pub struct Dispatcher {
    core: Core,
    /// The one fixture provider. Its custody is a named trust assumption, like
    /// the dispatcher's: the field is private and only the crate's own driver
    /// reaches it.
    provider: Provider,
}

impl Dispatcher {
    /// Explicit issue of the bootstrap root selector. It is the root grant's
    /// handle, not a new grant.
    pub fn root_handle(&self) -> (h: Handle) {
        Handle {
            instance: self.core.instance,
            domain: self.core.manifest.root,
            local: 0,
            serial: FIRST_ROOT_SERIAL,
            object: self.core.manifest.object,
        }
    }

    /// The fixed `Root` entry. The request cannot name or select a principal;
    /// this entry constructs the authenticated context from the fixed manifest.
    pub fn root(&mut self, request: Request) -> (r: Result<Response, Error>)
        ensures
            // Both public entries pass the reachable-state bridge through, so a
            // client of the published surface, not just of the private `entry`,
            // stays inside the invariant.
            dispatcher_inv(old(self)) ==> dispatcher_inv(final(self)),
    {
        let ctx = AuthCtx {
            instance: self.core.instance,
            boot_id: self.core.boot_id,
            domain: self.core.manifest.root,
            class: ExecClass::CORE,
        };
        self.entry(&ctx, request)
    }

    /// The fixed `Service` entry. No initial service grant exists; the service
    /// can act only through a handle explicitly delegated to it.
    pub fn service(&mut self, request: Request) -> (r: Result<Response, Error>)
        ensures
            dispatcher_inv(old(self)) ==> dispatcher_inv(final(self)),
    {
        let ctx = AuthCtx {
            instance: self.core.instance,
            boot_id: self.core.boot_id,
            domain: self.core.manifest.service,
            class: ExecClass::CORE,
        };
        self.entry(&ctx, request)
    }

    /// The one composition-root routing step shared by both fixture entries.
    /// The only work beyond `Core::dispatch` is the fixture provider's capture
    /// of a freshly committed retention: it reads the record that same
    /// serialized step just committed, so the provider never has to stamp a key
    /// from the slot when the activity ends.
    fn entry(&mut self, ctx: &AuthCtx, request: Request) -> (r: Result<Response, Error>)
        ensures
            // A committed retention leaves the provider's capture naming exactly
            // the key the core now retains: the capture reads the record that
            // same serialized step wrote. Every other outcome leaves both the
            // capture and the retained key where they were.
            match r {
                Ok(Response::Retained(_)) => same_effect_key_option(
                    final(self).provider.captured,
                    final(self).core.retained,
                ),
                _ => {
                    &&& same_effect_key_option(final(self).provider.captured, old(self).provider.captured)
                    &&& same_effect_key_option(final(self).core.retained, old(self).core.retained)
                },
            },
            // The composition root passes the reachable-state bridge through:
            // routing adds only the provider's capture on exactly the outcome
            // that moved the retained key, so every request the fixed entries
            // accept preserves the whole dispatcher invariant.
            dispatcher_inv(old(self)) ==> dispatcher_inv(final(self)),
    {
        broadcast use capture_unchanged_carries_relation;
        let retain = match request {
            Request::Retain { .. } => true,
            _ => false,
        };
        let before_captured = self.provider.captured;
        let r = self.core.dispatch(ctx, request);
        if retain && r.is_ok() {
            self.provider.capture_from(&self.core);
            assert(same_effect_key_option(self.provider.captured, self.core.retained));
        } else {
            assert(same_effect_key_option(self.provider.captured, before_captured));
        }
        r
    }

    /// Private composition entry: the one fixture provider delivers sealed
    /// end-of-activity evidence. No fixture request routes here, and it takes no
    /// caller-supplied key: the provider only hands back the key it captured at
    /// a retention that committed.
    fn deliver_done(&mut self) -> (r: Result<(), Error>)
        ensures
            // The wrapper accepts exactly the evidence the core still owns.
            r.is_ok() == match old(self).provider.captured {
                Some(k) => same_effect_key_option(old(self).core.retained, Some(k)),
                None => false,
            },
            match r {
                Ok(_) => exists|dk: EffectKey|
                    same_effect_key_option(old(self).provider.captured, Some(dk))
                        && activity_ended(&final(self).core, &old(self).core, dk),
                Err(_) => unchanged(&final(self).core, &old(self).core),
            },
            // The evidence is consumed either way: an end the core refuses is
            // lost, not replayed.
            effect_key_is_none(final(self).provider.captured),
            // Conditioned on the reachable-state invariant, a refusal is the
            // "nothing captured" case only, so it leaves the provider's capture
            // too: on a reachable state the end that the core refuses cannot be
            // produced at all.
            r.is_err() ==> (dispatcher_inv(old(self))
                ==> same_effect_key_option(final(self).provider.captured, old(self).provider.captured)),
            dispatcher_inv(old(self)) ==> dispatcher_inv(final(self)),
    {
        match self.provider.end() {
            Some(done) => {
                let r = self.core.deliver_done(done);
                assert(r.is_ok() == same_effect_key_option(old(self).core.retained, Some(done.key)));
                assert(effect_key_is_none(self.provider.captured));
                r
            }
            None => Err(Error::Stale),
        }
    }

    /// Private composition entry: finalization against the exact current ticket.
    /// It has no grant-minting, admission or arbitrary-free operation; the stored
    /// affected set is the only thing it can remove.
    fn finalize(&mut self, ticket: Ticket) -> (r: Result<Completion, Error>)
        ensures
            r.is_ok() == finalize_admissible(&old(self).core, ticket),
            match r {
                Ok(c) => finalize_observed(&final(self).core, &old(self).core, ticket, c),
                Err(e) => unchanged(&final(self).core, &old(self).core) && e == Error::Stale,
            },
            // Finalization never touches the provider's capture.
            same_effect_key_option(final(self).provider.captured, old(self).provider.captured),
            dispatcher_inv(old(self)) ==> dispatcher_inv(final(self)),
    {
        self.core.finalize(ticket)
    }
}

/// Verified construction of one dispatcher from an instance id. The id is
/// allocated by the host seam above; this function proves that construction
/// succeeds in the booted state for the fixed manifest and exactly the id it was
/// handed, so every handle and context derived from it carries that id. Its
/// `Err` arm is unreachable: `boot_core` is proved to succeed for the fixed
/// fixture. Issuer exhaustion is therefore handled by the host wrapper before
/// the call, not here.
fn boot_with_instance(bits: u64) -> (r: Result<Dispatcher, BootError>)
    ensures
        r.is_ok(),
        match r {
            Ok(d) => {
                &&& is_booted(&d.core, &fixture_manifest_spec(), InstanceId { bits })
                // The base case of the reachable-state bridge, in the same
                // published form as the entries: every dispatcher the verified
                // constructor returns starts inside the invariant.
                &&& dispatcher_inv(&d)
            },
            Err(_) => true,
        },
{
    let instance = InstanceId { bits };
    match boot_core(instance) {
        Ok(core) => {
            assert(inv(&core)) by {
                inv_at_boot(&core, &fixture_manifest_spec(), instance);
            }
            // The correspondence holds at boot too: nothing is captured and
            // nothing is retained.
            assert(effect_key_is_none(core.retained));
            Ok(Dispatcher { core, provider: Provider { captured: None } })
        }
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Invariant proofs: boot establishes it, enabled transitions preserve it
// ---------------------------------------------------------------------------

/// The checked initial state satisfies the invariant.
proof fn inv_at_boot(c: &Core, m: &Manifest, instance: InstanceId)
    requires
        is_booted(c, m, instance),
        manifest_valid(m),
    ensures inv(c)
{
    assert(c.boot_id == BOOT_ID);
    assert(c.manifest == *m);
    assert(manifest_valid(&c.manifest));
    assert(base(m.root.id) == 0);
    assert(base(m.service.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(m.root.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(m.service.id) == SERVICE_CAPACITY as int);
    assert(c.next_serial == FIRST_FREE_SERIAL);
    assert(FIRST_FREE_SERIAL != 0);
    assert(c.slots[0] == SlotEntry::Grant(root_grant(m)));
    assert(c.slots[1] == SlotEntry::Empty);
    assert(c.slots[2] == SlotEntry::Empty);
    assert(c.slots[3] == SlotEntry::Empty);
    assert(c.slots[4] == SlotEntry::Reserved);

    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] service_bounded(c, i) by {
        if i == 0 {
            assert(slot_grant(c, i) == Some(root_grant(m)));
        } else if i == 1 {
            assert(slot_grant(c, i) == None);
        } else if i == 2 {
            assert(slot_grant(c, i) == None);
        } else if i == 3 {
            assert(slot_grant(c, i) == None);
        } else {
            assert(slot_grant(c, i) == None);
        }
    }

    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] placed_wf(c, i) by {
        if i == 0 {
        } else if i == 1 {
        } else if i == 2 {
        } else if i == 3 {
        } else {
        }
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(c, i) by {
        if i == 0 {
            assert(!slot_is_reserved(c, i));
        } else if i == 1 {
            assert(!slot_is_reserved(c, i));
        } else if i == 2 {
            assert(!slot_is_reserved(c, i));
        } else if i == 3 {
            assert(!slot_is_reserved(c, i));
        } else {
            assert(slot_is_reserved(c, i));
        }
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] link_at(c, i) by {
        if i == 0 {
        } else if i == 1 {
        } else if i == 2 {
        } else if i == 3 {
        } else {
        }
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] live_at(c, i) by {
        if i == 0 {
        } else if i == 1 {
        } else if i == 2 {
        } else if i == 3 {
        } else {
        }
    }
    assert forall|i: int, j: int|
        0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j implies
            #[trigger] serials_distinct_at(c, i, j) by {
        if i == 0 {
        }
    }
    assert(root_placed(c));
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] unfenced_at(c, i) by {
        if i == 0 {
        }
    }
    // No record was ever written, so there is no cut to keep exact.
    assert(cut_ledger(c));
}

/// With no grant in any slot, no holder's own index holds one either.
proof fn no_placed_grant(c: &Core, d: DomainId, l: usize)
    requires forall|i: int| 0 <= i < TOTAL_SLOTS ==> !slot_is_grant(c, i)
    ensures !grant_at_is_some(c, d, l)
{
    if (l as int) < domain_capacity(d) {
        slot_index_bounds(d, l);
        grant_at_slot_grant(c, d, l);
        assert(!slot_is_grant(c, base(d) + (l as int)));
        assert(slot_grant(c, base(d) + (l as int)) == None);
    }
}

/// With no grant in any slot nothing can be installed beneath the retired
/// table: both child-installing entries need a placed, live parent, so they are
/// rejected. A whole-root cut can therefore never be followed by a fresh root or
/// a fresh child.
proof fn absent_root_blocks_installs(
    c: &Core,
    ctx: &AuthCtx,
    parent: Handle,
    target: DomainId,
    destination: usize,
    rights: Rights,
    scope: Scope,
)
    requires forall|i: int| 0 <= i < TOTAL_SLOTS ==> !slot_is_grant(c, i)
    ensures
        !attenuate_admissible(c, ctx, parent, rights, scope),
        !delegate_admissible(c, ctx, parent, target, destination, rights, scope),
{
    no_placed_grant(c, parent.domain.id, parent.local);
    assert(!attenuate_admissible(c, ctx, parent, rights, scope)) by {
        if attenuate_admissible(c, ctx, parent, rights, scope) {
            assert(grant_at_is_some(c, parent.domain.id, parent.local));
            assert(false);
        }
    }
    assert(!delegate_admissible(c, ctx, parent, target, destination, rights, scope)) by {
        if delegate_admissible(c, ctx, parent, target, destination, rights, scope) {
            assert(grant_at_is_some(c, parent.domain.id, parent.local));
            assert(false);
        }
    }
}

/// `grant_at` returned a grant.
spec fn grant_at_is_some(c: &Core, d: DomainId, local: usize) -> bool {
    match grant_at(c, d, local) {
        Some(_) => true,
        None => false,
    }
}

/// The key resolves, and to a fenced grant.
spec fn resolves_fenced(c: &Core, k: GrantKey) -> bool {
    match key_resolve(c, k) {
        Some(g) => g.fenced,
        None => false,
    }
}

/// A slot an install did not touch keeps its exact value.
proof fn slot_grant_untouched(old: &Core, new: &Core, idx: int, i: int)
    requires
        only_slot_changed(old.slots@, new.slots@, idx),
        0 <= i < TOTAL_SLOTS,
        i != idx,
    ensures slot_grant(new, i) == slot_grant(old, i)
{
    assert(new.slots@[i] == old.slots@[i]);
}

/// Two `same_key` keys resolve identically: the instance guard, the slot and the
/// serial/domain checks all agree.
proof fn resolve_same_key(c: &Core, k1: GrantKey, k2: GrantKey)
    requires same_key(k1, k2)
    ensures key_resolve(c, k1) == key_resolve(c, k2)
{
    assert(grant_at(c, k1.domain.id, k1.local) == grant_at(c, k2.domain.id, k2.local));
}

/// A key that occupied a grant slot before the install resolves to the same
/// grant after it: the installed slot was empty, so no existing key named it.
proof fn resolve_unchanged(old: &Core, new: &Core, idx: int, k: GrantKey)
    requires
        only_slot_changed(old.slots@, new.slots@, idx),
        same_instance(new.instance, old.instance),
        same_instance(k.instance, old.instance),
        old.slots[idx] == SlotEntry::Empty,
        grant_at_is_some(old, k.domain.id, k.local),
    ensures key_resolve(new, k) == key_resolve(old, k)
{
    let li = base(k.domain.id) + (k.local as int);
    assert((k.local as int) < domain_capacity(k.domain.id));
    assert(0 <= li && li < TOTAL_SLOTS) by {
        if k.domain.id.bits == DomainId::ROOT.bits {
            assert(base(k.domain.id) == 0);
            assert(domain_capacity(k.domain.id) == ROOT_CAPACITY as int);
        } else {
            assert(base(k.domain.id) == ROOT_CAPACITY as int);
            assert(domain_capacity(k.domain.id) == SERVICE_CAPACITY as int);
        }
        assert(ROOT_CAPACITY as int + SERVICE_CAPACITY as int == TOTAL_SLOTS);
    }
    match grant_at(old, k.domain.id, k.local) {
        Some(g) => {
            assert(old.slots[li] == SlotEntry::Grant(g));
            assert(li != idx) by {
                assert(old.slots[idx] == SlotEntry::Empty);
            }
            assert(new.slots@[li] == old.slots@[li]);
            assert(new.slots[li] == old.slots[li]);
            assert(grant_at(new, k.domain.id, k.local) == Some(g));
        },
        None => {},
    }
}

/// The retained slot's key is unaffected by an install.
proof fn retained_preserved(old: &Core, new: &Core, idx: int, k: EffectKey)
    requires
        only_slot_changed(old.slots@, new.slots@, idx),
        same_instance(new.instance, old.instance),
        new.manifest == old.manifest,
        new.admissions == old.admissions,
        old.slots[idx] == SlotEntry::Empty,
        retained_key_wf(old, k),
    ensures retained_key_wf(new, k)
{
    assert(same_instance(k.instance, new.instance));
    assert(same_object(k.object, new.manifest.object));
    assert(k.number != 0);
    assert(k.number <= new.admissions);
    assert(same_instance(k.grant.instance, old.instance));
    assert(grant_at_is_some(old, k.grant.domain.id, k.grant.local));
    resolve_unchanged(old, new, idx, k.grant);
    match key_resolve(old, k.grant) {
        Some(g) => {
            assert(g.scope.allows(k.kind));
            assert(key_resolve(new, k.grant) == Some(g));
        },
        None => {},
    }
}

/// Affected-set membership depends only on the record's stored keys.
proof fn in_affected_cong(r: RetirementRecord, s: RetirementRecord, k: GrantKey)
    requires r.affected@ == s.affected@
    ensures in_affected(r, k) == in_affected(s, k)
{
    if in_affected(r, k) {
        let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r, j, k);
        assert(affected_has(s, j, k));
    }
    if in_affected(s, k) {
        let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(s, j, k);
        assert(affected_has(r, j, k));
    }
}

/// Membership is insensitive to the instance field it compares by `same_key`.
proof fn in_affected_same_key(r: RetirementRecord, k1: GrantKey, k2: GrantKey)
    requires same_key(k1, k2)
    ensures in_affected(r, k1) == in_affected(r, k2)
{
    if in_affected(r, k1) {
        let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r, j, k1);
        assert(affected_has(r, j, k2));
    }
    if in_affected(r, k2) {
        let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r, j, k2);
        assert(affected_has(r, j, k1));
    }
}

/// A key that resolves to a live, unfenced grant is not in the affected set:
/// every affected key resolves to a fenced one.
proof fn live_key_not_affected(c: &Core, r: RetirementRecord, k: GrantKey, g: Grant)
    requires
        forall|j: int| 0 <= j < TOTAL_SLOTS ==> #[trigger] affected_wf(c, r, j),
        key_resolve(c, k) == Some(g),
        !g.fenced,
    ensures !in_affected(r, k)
{
    if in_affected(r, k) {
        affected_resolves(c, r, k);
        assert(resolves_fenced(c, k));
        assert(g.fenced);
    }
}

/// Every key a record calls affected resolves, and to a fenced grant. So a key
/// that does not resolve at all cannot be in the set.
proof fn affected_resolves(c: &Core, r: RetirementRecord, k: GrantKey)
    requires
        forall|j: int| 0 <= j < TOTAL_SLOTS ==> #[trigger] affected_wf(c, r, j),
        in_affected(r, k),
    ensures resolves_fenced(c, k)
{
    let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r, j, k);
    assert(affected_wf(c, r, j));
    match r.affected[j] {
        Some(k2) => {
            assert(same_key(k2, k));
            assert(resolves_fenced(c, k2));
            assert(key_resolve(c, k2) == key_resolve(c, k));
            assert(resolves_fenced(c, k));
        },
        None => {},
    }
}

/// Lineage traversal is unaffected by an install: every key on a chain that
/// existed before still resolves to the same grant.
proof fn reach_unchanged(old: &Core, new: &Core, idx: int, anc: GrantKey, k: GrantKey, fuel: nat)
    requires
        only_slot_changed(old.slots@, new.slots@, idx),
        same_instance(new.instance, old.instance),
        old.slots[idx] == SlotEntry::Empty,
        reach_serial(old, anc, k, fuel),
    ensures reach_serial(new, anc, k, fuel)
    decreases fuel
{
    if same_key(k, anc) {
        assert(reach_serial(new, anc, k, fuel));
    } else if fuel == 0 {
        assert(false);
    } else {
        match key_resolve(old, k) {
            Some(g) => {
                assert(same_instance(k.instance, old.instance));
                assert(grant_at_is_some(old, k.domain.id, k.local));
                resolve_unchanged(old, new, idx, k);
                assert(key_resolve(new, k) == Some(g));
                match g.parent {
                    Some(p) => {
                        if (p.serial as nat) < fuel {
                            reach_unchanged(old, new, idx, anc, p, p.serial as nat);
                            assert(reach_serial(new, anc, k, fuel));
                        } else {
                            assert(false);
                        }
                    },
                    None => { assert(false); }
                }
            },
            None => { assert(false); }
        }
    }
}

/// Traversal only compares the ancestor key by `same_key`, so equal ancestors
/// give equal traversal.
proof fn reach_anc_same_key(c: &Core, a1: GrantKey, a2: GrantKey, k: GrantKey, fuel: nat)
    requires same_key(a1, a2)
    ensures reach_serial(c, a1, k, fuel) == reach_serial(c, a2, k, fuel)
    decreases fuel
{
    if same_key(k, a1) {
        assert(same_key(k, a2));
    } else if fuel == 0 {
        assert(!reach_serial(c, a1, k, 0));
        assert(!reach_serial(c, a2, k, 0));
    } else {
        assert(!same_key(k, a2));
        match key_resolve(c, k) {
            Some(g) => match g.parent {
                Some(p) => {
                    if (p.serial as nat) < fuel {
                        reach_anc_same_key(c, a1, a2, p, p.serial as nat);
                    }
                },
                None => {},
            },
            None => {},
        }
    }
}

/// The freshly installed grant's key is never in the current record's affected
/// set: affected keys resolve to fenced grants, and this slot was empty.
proof fn installed_key_not_affected(old: &Core, r: RetirementRecord, g: Grant, idx: int)
    requires
        forall|j: int| 0 <= j < TOTAL_SLOTS ==> #[trigger] affected_wf(old, r, j),
        old.slots[idx] == SlotEntry::Empty,
        base(g.holder.id) + (g.local as int) == idx,
        (g.local as int) < domain_capacity(g.holder.id),
    ensures
        !in_affected(r, GrantKey {
            instance: old.instance,
            domain: g.holder,
            local: g.local,
            serial: g.serial,
        })
{
    let k = GrantKey { instance: old.instance, domain: g.holder, local: g.local, serial: g.serial };
    if in_affected(r, k) {
        affected_resolves(old, r, k);
        assert(resolves_fenced(old, k));
        assert(!grant_at_is_some(old, g.holder.id, g.local));
        assert(key_resolve(old, k) == None);
        assert(false);
    }
}

/// With no retirement record nothing is fenced, so one unfenced install keeps
/// the ledger invariant.
proof fn install_ledger_empty(old: &Core, new: &Core, idx: int, g: Grant)
    requires
        inv(old),
        installs_child(old, new, idx, g),
        !g.fenced,
        record_is_none(old.record),
    ensures ledger_wf(new)
{
    match new.record {
        None => {
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] unfenced_at(new, i) by {
                if i == idx {
                    assert(!g.fenced);
                } else {
                    slot_grant_untouched(old, new, idx, i);
                    assert(unfenced_at(old, i));
                }
            }
            match new.retained {
                None => {},
                Some(k) => {
                    assert(retained_key_wf(old, k));
                    retained_preserved(old, new, idx, k);
                },
            }
        },
        Some(_) => {},
    }
}

/// With a record installed the install adds one live, unfenced grant whose key
/// the record cannot own, so the fenced set and the dependency are unchanged.
proof fn install_ledger_record(old: &Core, new: &Core, idx: int, g: Grant)
    requires
        inv(old),
        installs_child(old, new, idx, g),
        !g.fenced,
        base(g.holder.id) + (g.local as int) == idx,
        (g.local as int) < domain_capacity(g.holder.id),
        record_is_some(old.record),
    ensures ledger_wf(new)
{
    assert(same_record_option(new.record, old.record));
    match new.record {
        None => {},
        Some(r_new) => match old.record {
            None => {
                assert(false);
            },
            Some(r_old) => {
                assert(same_instance(r_new.instance, new.instance));
                assert(same_object(r_new.object, new.manifest.object));
                assert(r_new.revision != 0);
                assert(r_new.revision <= new.cut_revision);
                assert(same_domain(r_new.observer, new.manifest.root)
                    || same_domain(r_new.observer, new.manifest.service));
                assert(same_key(r_new.target, r_old.target));
                assert(r_new.affected@ == r_old.affected@);

                // The target stays a member of the affected set.
                assert(in_affected(r_old, r_old.target));
                in_affected_cong(r_old, r_new, r_old.target);
                in_affected_same_key(r_new, r_new.target, r_old.target);
                assert(in_affected(r_new, r_new.target));

                // The one retained activity's grant survives an install elsewhere.
                match new.retained {
                    None => {},
                    Some(k) => {
                        assert(retained_key_wf(old, k));
                        retained_preserved(old, new, idx, k);
                    },
                }

                // The fenced set is exactly the affected set.
                assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] fenced_matches(new, r_new, i) by {
                    if i == idx {
                        let k_new = grant_key(new, g);
                        if in_affected(r_new, k_new) {
                            in_affected_cong(r_new, r_old, k_new);
                            assert(in_affected(r_old, k_new));
                            assert(same_instance(k_new.instance, old.instance));
                            installed_key_not_affected(old, r_old, g, idx);
                            assert(!in_affected(r_old, k_new)) by {
                                assert(same_key(k_new, GrantKey {
                                    instance: old.instance,
                                    domain: g.holder,
                                    local: g.local,
                                    serial: g.serial,
                                }));
                            }
                            assert(false);
                        }
                        assert(slot_grant(new, i) == Some(g));
                        assert(!g.fenced);
                    } else {
                        slot_grant_untouched(old, new, idx, i);
                        match slot_grant(old, i) {
                            Some(gi) => {
                                assert(slot_grant(new, i) == Some(gi));
                                assert(fenced_matches(old, r_old, i));
                                let k_new = grant_key(new, gi);
                                let k_old = grant_key(old, gi);
                                assert(same_key(k_new, k_old));
                                assert(r_old.affected@ == r_new.affected@);
                                in_affected_cong(r_old, r_new, k_old);
                                in_affected_same_key(r_new, k_new, k_old);
                            },
                            None => {},
                        }
                    }
                }

                // Every affected key still resolves to the same fenced grant,
                // still inside the record's lineage.
                assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] affected_wf(new, r_new, i) by {
                    match r_new.affected[i] {
                        None => {},
                        Some(k) => {
                            assert(r_old.affected[i] == r_new.affected[i]);
                            assert(affected_wf(old, r_old, i));
                            assert(resolves_fenced(old, k));
                            assert(same_instance(k.instance, old.instance));
                            assert(grant_at_is_some(old, k.domain.id, k.local));
                            resolve_unchanged(old, new, idx, k);
                            assert(resolves_fenced(new, k));
                            assert(descendant_or_self(old, r_old.target, k));
                            reach_anc_same_key(old, r_old.target, r_new.target, k, k.serial as nat);
                            assert(descendant_or_self(old, r_new.target, k));
                            reach_unchanged(old, new, idx, r_new.target, k, k.serial as nat);
                            assert(descendant_or_self(new, r_new.target, k));
                        },
                    }
                }

                // The one dependency is untouched.
                assert(same_dependency_option(r_new.dependency, r_old.dependency));
                match r_new.dependency {
                    None => {
                        match new.retained {
                            None => {},
                            Some(k) => {
                                assert(retained_key_wf(old, k));
                                retained_preserved(old, new, idx, k);
                                assert(!in_affected(r_old, k.grant));
                                in_affected_cong(r_old, r_new, k.grant);
                                assert(!in_affected(r_new, k.grant));
                            },
                        }
                    },
                    Some(d) => {
                        match r_old.dependency {
                            None => {},
                            Some(d_old) => {
                                assert(same_effect_key(d.key, d_old.key));
                                assert(same_instance(d.key.instance, new.instance));
                                assert(same_object(d.key.object, new.manifest.object));
                                assert(d.key.number != 0);
                                assert(d.key.number <= new.admissions);
                                assert(d.satisfied == d_old.satisfied);
                                resolve_same_key(old, d.key.grant, d_old.key.grant);
                                assert(grant_at_is_some(old, d.key.grant.domain.id, d.key.grant.local));
                                assert(same_instance(d.key.grant.instance, old.instance));
                                resolve_unchanged(old, new, idx, d.key.grant);
                                match key_resolve(old, d_old.key.grant) {
                                    Some(g) => {
                                        assert(g.scope.allows(d_old.key.kind));
                                        assert(d.key.kind == d_old.key.kind);
                                        assert(key_resolve(new, d.key.grant) == Some(g));
                                    },
                                    None => {},
                                }
                                assert(in_affected(r_old, d_old.key.grant));
                                in_affected_same_key(r_old, d_old.key.grant, d.key.grant);
                                in_affected_cong(r_old, r_new, d.key.grant);
                                assert(in_affected(r_new, d.key.grant));
                                match new.retained {
                                    None => {
                                        // `Awaiting` keeps the effect in the
                                        // retained slot, so an occupied record
                                        // with no retained effect is satisfied.
                                        assert(d.satisfied);
                                    },
                                    Some(k) => {
                                        assert(same_effect_key_option(new.retained, old.retained));
                                        match old.retained {
                                            None => {},
                                            Some(k_old) => {
                                                assert(same_effect_key(k, k_old));
                                                if d.satisfied {
                                                    assert(!same_effect_key(k_old, d_old.key));
                                                    assert(!same_effect_key(k, d.key));
                                                } else {
                                                    assert(same_effect_key(k_old, d_old.key));
                                                    assert(same_effect_key(k, d.key));
                                                }
                                                assert(!in_affected(r_old, k_old.grant)
                                                    || same_effect_key(k_old, d_old.key));
                                                in_affected_same_key(r_old, k.grant, k_old.grant);
                                                in_affected_cong(r_old, r_new, k.grant);
                                                assert(!in_affected(r_new, k.grant)
                                                    || same_effect_key(k, d.key));
                                            },
                                        }
                                    },
                                }
                            },
                        }
                    },
                }
                assert(dependency_wf(new, r_new)) by {
                }
                assert(ledger_wf(new));
            },
        },
    }
}

/// Installing one live, well-formed child through a live parent preserves the
/// whole invariant.
broadcast proof fn install_preserves_inv(old: &Core, new: &Core, idx: int, g: Grant)
    requires
        inv(old),
        #[trigger] installs_child(old, new, idx, g),
        child_link_ok(old, g),
        !g.fenced,
        same_domain(g.holder, old.manifest.root) || same_domain(g.holder, old.manifest.service),
        base(g.holder.id) + (g.local as int) == idx,
        (g.local as int) < domain_capacity(g.holder.id),
        same_object(g.object, old.manifest.object),
        // A child installed in the service domain is the manifest's one
        // preauthorized delegation, and the install is that delegation's
        // commit. Both callers discharge this: the delegation itself from its
        // own checked permit, attenuation because it can never install there.
        same_domain(g.holder, old.manifest.service) ==> same_domain(old.manifest.permit.target, old.manifest.service),
        same_domain(g.holder, old.manifest.service) ==> g.local == old.manifest.permit.destination,
        same_domain(g.holder, old.manifest.service) ==> g.rights.subset_of(old.manifest.permit.rights),
        same_domain(g.holder, old.manifest.service) ==> g.scope.subset_of(old.manifest.permit.scope),
        same_domain(g.holder, old.manifest.service) ==> new.delegation_used,
        same_domain(g.holder, old.manifest.service) ==> (match g.parent {
            Some(p) => same_domain(p.domain, old.manifest.permit.source),
            None => false,
        }),
    ensures inv(new)
{
    assert(same_instance(new.instance, old.instance));
    assert(new.manifest == old.manifest);
    assert(new.boot_id == old.boot_id);
    assert(old.slots[idx] == SlotEntry::Empty);
    assert(new.slots[idx] == SlotEntry::Grant(g));
    assert(g.serial == old.next_serial);
    assert(new.next_serial == old.next_serial + 1);
    assert(old.next_serial < u64::MAX);
    assert(0 <= idx && idx < TOTAL_SLOTS) by {
        assert(base(old.manifest.root.id) == 0);
        assert(base(old.manifest.service.id) == ROOT_CAPACITY as int);
        assert(ROOT_CAPACITY as int + SERVICE_CAPACITY as int == TOTAL_SLOTS);
        if g.holder.id.bits == DomainId::ROOT.bits {
            assert(base(g.holder.id) == 0);
            assert(domain_capacity(g.holder.id) == ROOT_CAPACITY as int);
            assert(idx < ROOT_CAPACITY as int);
        } else {
            assert(base(g.holder.id) == ROOT_CAPACITY as int);
            assert(domain_capacity(g.holder.id) == SERVICE_CAPACITY as int);
            assert(idx < ROOT_CAPACITY as int + SERVICE_CAPACITY as int);
        }
    }

    // Every placed grant keeps its own key and the frontier stays above it.
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] placed_wf(new, i) by {
        if i == idx {
            assert(slot_grant(new, i) == Some(g));
            assert(g.serial != 0);
            assert(g.serial < new.next_serial);
        } else {
            slot_grant_untouched(old, new, idx, i);
            assert(placed_wf(old, i));
        }
    }

    // The one bootstrap reservation keeps its exact place, and no other entry is
    // reserved: the install slot was empty, so it is not the reserved one.
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(new, i) by {
        if i == idx {
            assert(!slot_is_reserved(new, i));
            assert(!slot_is_reserved(old, i)) by {
                assert(old.slots[idx] == SlotEntry::Empty);
            }
            assert(slot_is_reserved(old, base(old.manifest.service.id) + SERVICE_RESERVED_LOCAL)) by {
                assert(base(old.manifest.service.id) == ROOT_CAPACITY as int);
                assert(0 <= base(old.manifest.service.id) + SERVICE_RESERVED_LOCAL < TOTAL_SLOTS);
                assert(reserved_wf(old, base(old.manifest.service.id) + SERVICE_RESERVED_LOCAL));
            }
            assert(i != base(new.manifest.service.id) + SERVICE_RESERVED_LOCAL) by {
                if i == base(new.manifest.service.id) + SERVICE_RESERVED_LOCAL {
                    assert(slot_is_reserved(old, i));
                    assert(false);
                }
            }
        } else {
            assert(new.slots[i] == old.slots[i]);
            assert(slot_is_reserved(new, i) == slot_is_reserved(old, i));
            assert(reserved_wf(old, i));
        }
    }

    // The manifest and every service grant's permit bound.
    assert(manifest_valid(&new.manifest));
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] service_bounded(new, i) by {
        assert(service_bounded(old, i));
        if i == idx {
            assert(slot_grant(new, i) == Some(g));
            if same_domain(g.holder, old.manifest.service) {
                assert(new.manifest == old.manifest);
            } else {
                assert(!same_domain(g.holder, new.manifest.service));
            }
        } else {
            slot_grant_untouched(old, new, idx, i);
            assert(new.manifest == old.manifest);
        }
    }

    // Parent links: untouched grants keep theirs, the new child's is checked.
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] link_at(new, i) by {
        if i == idx {
            assert(slot_grant(new, i) == Some(g));
            assert(child_link_ok(old, g));
            match g.parent {
                Some(p) => {
                    assert(p.serial < g.serial);
                    match key_resolve(old, p) {
                        Some(pg) => {
                            assert(!pg.fenced);
                            assert(same_object(pg.object, g.object));
                            assert(g.rights.subset_of(pg.rights));
                            assert(g.scope.subset_of(pg.scope));
                            assert(same_instance(p.instance, old.instance));
                            assert(grant_at_is_some(old, p.domain.id, p.local));
                            resolve_unchanged(old, new, idx, p);
                            assert(key_resolve(new, p) == Some(pg));
                        },
                        None => {},
                    }
                },
                None => {},
            }
        } else {
            slot_grant_untouched(old, new, idx, i);
            assert(link_at(old, i));
            match slot_grant(old, i) {
                Some(gi) => match gi.parent {
                    Some(p) => {
                        match key_resolve(old, p) {
                            Some(pg) => {
                                assert(same_instance(p.instance, old.instance));
                                assert(grant_at_is_some(old, p.domain.id, p.local));
                                resolve_unchanged(old, new, idx, p);
                                assert(key_resolve(new, p) == Some(pg));
                            },
                            None => {},
                        }
                    },
                    None => {},
                },
                None => {},
            }
        }
    }

    // No live grant hangs below a fenced one.
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] live_at(new, i) by {
        if i == idx {
            assert(slot_grant(new, i) == Some(g));
            assert(!g.fenced);
            match g.parent {
                Some(p) => match key_resolve(old, p) {
                    Some(pg) => {
                        assert(!pg.fenced);
                        assert(same_instance(p.instance, old.instance));
                        assert(grant_at_is_some(old, p.domain.id, p.local));
                        resolve_unchanged(old, new, idx, p);
                        assert(key_resolve(new, p) == Some(pg));
                    },
                    None => {},
                },
                None => {},
            }
        } else {
            slot_grant_untouched(old, new, idx, i);
            assert(live_at(old, i));
            match slot_grant(old, i) {
                Some(gi) => match gi.parent {
                    Some(p) => match key_resolve(old, p) {
                        Some(pg) => {
                            assert(same_instance(p.instance, old.instance));
                            assert(grant_at_is_some(old, p.domain.id, p.local));
                            resolve_unchanged(old, new, idx, p);
                            assert(key_resolve(new, p) == Some(pg));
                        },
                        None => {},
                    },
                    None => {},
                },
                None => {},
            }
        }
    }

    // Serials stay pairwise distinct: the new serial is the old frontier and
    // every other grant sits strictly below it.
    assert forall|i: int, j: int|
        0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j implies
            #[trigger] serials_distinct_at(new, i, j) by {
        if i == idx {
            slot_grant_untouched(old, new, idx, j);
            match slot_grant(old, j) {
                Some(b) => {
                    assert(placed_wf(old, j));
                    assert(b.serial < old.next_serial);
                    assert(slot_grant(new, i) == Some(g));
                },
                None => {},
            }
        } else if j == idx {
            slot_grant_untouched(old, new, idx, i);
            match slot_grant(old, i) {
                Some(a) => {
                    assert(placed_wf(old, i));
                    assert(a.serial < old.next_serial);
                    assert(slot_grant(new, j) == Some(g));
                },
                None => {},
            }
        } else {
            slot_grant_untouched(old, new, idx, i);
            slot_grant_untouched(old, new, idx, j);
            assert(serials_distinct_at(old, i, j));
        }
    }

    // The bootstrap root keeps its fixed slot: the install was elsewhere.
    assert(root_placed(new)) by {
        assert(base(old.manifest.root.id) == 0);
        // The install is not the root's own slot: the child hangs from a live
        // parent, so some live grant is placed, so the root slot is occupied.
        assert(idx != 0) by {
            if idx == 0 {
                assert(old.slots[0] == SlotEntry::Empty);
                match g.parent {
                    None => { assert(false); },
                    Some(p) => {
                        match key_resolve(old, p) {
                            None => { assert(false); },
                            Some(pg) => {
                                assert(!pg.fenced);
                                resolved_grant_placed(old, p, pg);
                                let j = base(pg.holder.id) + (pg.local as int);
                                assert(slot_grant(old, j) == Some(pg));
                                live_has_root(old, j, pg, pg.serial as nat);
                                assert(grant_at(old, old.manifest.root.id, 0) == None) by {
                                    assert((0 as int) < domain_capacity(old.manifest.root.id));
                                    assert(old.slots[0] == SlotEntry::Empty);
                                    assert(slot_grant(old, 0) == None);
                                }
                                assert(false);
                            },
                        }
                    },
                }
            }
        }
        assert(grant_at(old, old.manifest.root.id, 0) == grant_at(new, old.manifest.root.id, 0)) by {
            slot_grant_untouched(old, new, idx, 0);
        }
        assert(root_placed(old));
        // The child always hangs from a live parent under `old`, and a live
        // grant's lineage ends at an occupied root slot, so the old root slot is
        // not empty here; its exact bootstrap fields then transfer untouched.
        match grant_at(old, old.manifest.root.id, 0) {
            None => {
                match g.parent {
                    None => { assert(false); },
                    Some(p) => {
                        match key_resolve(old, p) {
                            None => { assert(false); },
                            Some(pg) => {
                                assert(!pg.fenced);
                                resolved_grant_placed(old, p, pg);
                                let j = base(pg.holder.id) + (pg.local as int);
                                assert(0 <= j < TOTAL_SLOTS);
                                assert(slot_grant(old, j) == Some(pg));
                                live_has_root(old, j, pg, pg.serial as nat);
                                assert(grant_at(old, old.manifest.root.id, 0) != None);
                                assert(false);
                            },
                        }
                    },
                }
            },
            Some(g0) => {
                assert(grant_at(new, new.manifest.root.id, 0) == Some(g0));
                match g0.parent {
                    None => {},
                    Some(_) => { assert(false); },
                }
            },
        }
    }

    // The retirement ledger.
    if record_is_none(old.record) {
        install_ledger_empty(old, new, idx, g);
    } else {
        assert(record_is_some(old.record));
        install_ledger_record(old, new, idx, g);
    }

    // An install beneath an outstanding cut keeps the cut exact: the new child
    // hangs from a live parent, so it cannot descend from the fenced target.
    assert(inv_core(new));
    if record_is_none(old.record) {
        assert(cut_ledger(new));
    } else {
        let r_old = choose|r: RetirementRecord| old.record == Some(r);
        assert(old.record == Some(r_old));
        install_keeps_cut_ledger(old, new, idx, g, r_old);
    }
}

/// Attenuation installs only into the caller's own domain, and the service
/// domain's one spare local is permanently `Reserved`, so a caller holding a
/// grant in the service domain has no local left to install into: local 0 holds
/// the parent it derived from and local 1 can never hold anything but the
/// reservation. Only the checked delegation reaches the manifest permit's
/// service slot, so every attenuation leaves the permit's service clause true.
/// This is what lets the install lemma take `attenuate`'s own postcondition as
/// its input without a hand-written service clause.
broadcast proof fn attenuate_has_no_service_local(
    c: &Core,
    ctx: &AuthCtx,
    parent: Handle,
    rights: Rights,
    scope: Scope,
)
    requires
        inv(c),
        #[trigger] attenuate_admissible(c, ctx, parent, rights, scope),
    ensures
        !same_domain(ctx.domain, c.manifest.service),
{
    if same_domain(ctx.domain, c.manifest.service) {
        let d = ctx.domain.id;
        assert(same_domain(parent.domain, ctx.domain));
        assert((parent.local as int) < domain_capacity(parent.domain.id));
        assert(parent.domain.id.bits == d.bits);
        assert(base(parent.domain.id) == base(d));
        assert(base(d) == base(c.manifest.service.id));
        assert(domain_capacity(d) == domain_capacity(c.manifest.service.id));
        assert(domain_capacity(d) == SERVICE_CAPACITY as int);
        assert(grant_at_is_some(c, parent.domain.id, parent.local));
        grant_at_slot_grant(c, parent.domain.id, parent.local);
        assert(!slot_empty(c, base(parent.domain.id) + (parent.local as int)));
        assert(!slot_empty(c, base(d) + (parent.local as int)));
        // Local 1 is reserved for the whole life of the core.
        assert(reserved_wf(c, base(d) + SERVICE_RESERVED_LOCAL as int));
        assert(slot_is_reserved(c, base(d) + SERVICE_RESERVED_LOCAL as int));
        assert(base(d) + SERVICE_RESERVED_LOCAL as int == base(d) + 1);
        assert(!slot_empty(c, base(d) + 1));
        if parent.local == 0 {
            assert(!slot_empty(c, base(d)));
            assert(first_free(c, d) != Some(0));
            assert(first_free(c, d) != Some(1));
            assert(first_free(c, d) != Some(2));
            assert(first_free(c, d) == None);
            assert(!has_free_local(c, d));
        } else {
            assert(parent.local == 1) by {
                assert(domain_capacity(d) > (parent.local as int));
                assert(domain_capacity(d) == 2);
            }
            assert(false) by {
                assert(grant_at(c, parent.domain.id, parent.local) == slot_grant(
                    c,
                    base(parent.domain.id) + (parent.local as int),
                ));
                assert(slot_is_grant(c, base(d) + 1));
                assert(!slot_is_reserved(c, base(d) + 1));
            }
        }
    }
}

// ---------------------------------------------------------------------------
/// Bridge from a real install to the invariant lemma: the proved success frame
/// of `attenuate`/`delegate` supplies every input `install_preserves_inv`
/// needs. Nothing here is assumed -- each fact is read off the transition's own
/// postcondition, so the invariant is exercised by the executable transitions
/// rather than only by a hand-written `installs_child` hypothesis.
broadcast proof fn exec_install_preserves_inv(
    old: &Core,
    new: &Core,
    h: Handle,
    parent: Handle,
    holder: DomainKey,
    rights: Rights,
    scope: Scope,
)
    requires
        inv(old),
        same_instance(new.instance, old.instance),
        new.manifest == old.manifest,
        new.boot_id == old.boot_id,
        #[trigger] child_installed(new, h, parent, holder, rights, scope),
        #[trigger] old_parent_ok(old, parent, rights, scope),
        same_instance(h.instance, old.instance),
        same_instance(parent.instance, old.instance),
        same_domain(h.domain, holder),
        h.serial == old.next_serial,
        new.next_serial == old.next_serial + 1,
        new.admissions == old.admissions,
        new.cut_revision == old.cut_revision,
        same_record_option(new.record, old.record),
        same_effect_key_option(new.retained, old.retained),
        old.slots[base(h.domain.id) + h.local] == SlotEntry::Empty,
        only_slot_changed(old.slots@, new.slots@, base(h.domain.id) + h.local),
        (h.local as int) < domain_capacity(h.domain.id),
        same_domain(holder, old.manifest.root) || same_domain(holder, old.manifest.service),
        // The service-domain install is the one checked delegation.
        same_domain(holder, old.manifest.service) ==> h.local == old.manifest.permit.destination,
        same_domain(holder, old.manifest.service) ==> rights.subset_of(old.manifest.permit.rights),
        same_domain(holder, old.manifest.service) ==> scope.subset_of(old.manifest.permit.scope),
        same_domain(holder, old.manifest.service) ==> new.delegation_used,
        same_domain(holder, old.manifest.service) ==> same_domain(parent.domain, old.manifest.permit.source),
    ensures inv(new)
{
    let idx = base(h.domain.id) + (h.local as int);
    assert(same_domain(h.domain, holder));
    assert(base(h.domain.id) == base(holder.id));
    assert(idx == base(holder.id) + (h.local as int));
    assert(0 <= idx && idx < TOTAL_SLOTS) by {
        assert(ROOT_CAPACITY as int + SERVICE_CAPACITY as int == TOTAL_SLOTS);
        if h.domain.id.bits == DomainId::ROOT.bits {
            assert(base(h.domain.id) == 0);
            assert(domain_capacity(h.domain.id) == ROOT_CAPACITY as int);
        } else {
            assert(base(h.domain.id) == ROOT_CAPACITY as int);
            assert(domain_capacity(h.domain.id) == SERVICE_CAPACITY as int);
        }
    }
    match grant_at(new, h.domain.id, h.local) {
        Some(g) => {
            assert(child_installed(new, h, parent, holder, rights, scope));
            assert(same_domain(g.holder, holder));
            assert(!g.fenced);
            assert(g.serial == h.serial);
            assert(g.local == h.local);
            assert(same_domain(g.holder, old.manifest.root)
                || same_domain(g.holder, old.manifest.service));
            let pkey = GrantKey {
                instance: parent.instance,
                domain: parent.domain,
                local: parent.local,
                serial: parent.serial,
            };
            assert(parent_is(g, pkey));
            match g.parent {
                Some(p) => {
                    assert(same_instance(p.instance, pkey.instance));
                    assert(p.domain.id.bits == pkey.domain.id.bits);
                    assert(p.domain.inc == pkey.domain.inc);
                    assert(p.local == pkey.local);
                    assert(p.serial == pkey.serial);
                    match grant_at(old, parent.domain.id, parent.local) {
                        Some(pg) => {
                            assert(old_parent_ok(old, parent, rights, scope));
                            assert(grant_at(old, p.domain.id, p.local) == Some(pg));
                            assert(same_domain(p.domain, pg.holder));
                            assert((p.local as int) < domain_capacity(p.domain.id));
                            let pidx = base(p.domain.id) + (p.local as int);
                            assert(0 <= pidx && pidx < TOTAL_SLOTS) by {
                                assert(ROOT_CAPACITY as int + SERVICE_CAPACITY as int == TOTAL_SLOTS);
                                if p.domain.id.bits == DomainId::ROOT.bits {
                                    assert(base(p.domain.id) == 0);
                                    assert(domain_capacity(p.domain.id) == ROOT_CAPACITY as int);
                                } else {
                                    assert(base(p.domain.id) == ROOT_CAPACITY as int);
                                    assert(domain_capacity(p.domain.id) == SERVICE_CAPACITY as int);
                                }
                            }
                            assert(placed_wf(old, pidx));
                            assert(pg.serial < old.next_serial);
                            assert(same_object(pg.object, old.manifest.object));
                            assert(same_object(g.object, old.manifest.object));
                            assert(pg.serial == p.serial);
                            assert(p.serial < g.serial);
                            assert(key_resolve(old, p) == Some(pg));
                            assert(child_link_ok(old, g));
                        },
                        None => { assert(false); }
                    }
                },
                None => { assert(false); }
            }
            assert(installs_child(old, new, idx, g)) by {
                assert(new.slots[idx] == SlotEntry::Grant(g));
            }
            assert(same_domain(g.holder, old.manifest.service) ==> (g.local == old.manifest.permit.destination)) by {
                if same_domain(g.holder, old.manifest.service) {
                    assert(same_domain(holder, old.manifest.service));
                    assert(g.local == h.local);
                    assert(h.local == old.manifest.permit.destination);
                }
            }
            assert(same_domain(g.holder, old.manifest.service) ==> g.rights.subset_of(old.manifest.permit.rights)) by {
                if same_domain(g.holder, old.manifest.service) {
                    assert(same_domain(holder, old.manifest.service));
                    assert(g.rights.same(rights));
                    assert(rights.subset_of(old.manifest.permit.rights));
                }
            }
            assert(same_domain(g.holder, old.manifest.service) ==> g.scope.subset_of(old.manifest.permit.scope)) by {
                if same_domain(g.holder, old.manifest.service) {
                    assert(same_domain(holder, old.manifest.service));
                    assert(g.scope.same(scope));
                    assert(scope.subset_of(old.manifest.permit.scope));
                }
            }
            assert(same_domain(g.holder, old.manifest.service) ==> new.delegation_used) by {
                if same_domain(g.holder, old.manifest.service) {
                    assert(same_domain(holder, old.manifest.service));
                }
            }
            assert(same_domain(g.holder, old.manifest.service) ==> (match g.parent {
                Some(p) => same_domain(p.domain, old.manifest.permit.source),
                None => false,
            })) by {
                if same_domain(g.holder, old.manifest.service) {
                    assert(g.parent == Some(pkey));
                    assert(same_domain(pkey.domain, parent.domain));
                    assert(same_domain(parent.domain, old.manifest.permit.source));
                }
            }
            install_preserves_inv(old, new, idx, g);
        },
        None => { assert(false); }
    }
}

// ---------------------------------------------------------------------------
// Helpers: what a cut, a clearing and a table-preserving step do to the table
// ---------------------------------------------------------------------------

/// Two grants are the same incarnation when every field but the fenced bit
/// agrees. Fencing and clearing never change one.
spec fn same_incarnation(a: Grant, b: Grant) -> bool {
    &&& same_domain(a.holder, b.holder)
    &&& a.local == b.local
    &&& same_object(a.object, b.object)
    &&& a.parent == b.parent
    &&& a.rights == b.rights
    &&& a.scope == b.scope
    &&& a.serial == b.serial
}

/// A local index inside a domain's namespace is a table index.
proof fn slot_index_bounds(d: DomainId, l: usize)
    requires (l as int) < domain_capacity(d)
    ensures 0 <= base(d) + (l as int) < TOTAL_SLOTS
{
    assert(ROOT_CAPACITY as int + SERVICE_CAPACITY as int == TOTAL_SLOTS);
    if d.bits == DomainId::ROOT.bits {
        assert(base(d) == 0);
        assert(domain_capacity(d) == ROOT_CAPACITY as int);
    } else {
        assert(base(d) == ROOT_CAPACITY as int);
        assert(domain_capacity(d) == SERVICE_CAPACITY as int);
    }
}

/// `grant_at` is `slot_grant` at the holder's own index, bounds permitting.
proof fn grant_at_slot_grant(c: &Core, d: DomainId, l: usize)
    requires
        (l as int) < domain_capacity(d),
        0 <= base(d) + (l as int) < TOTAL_SLOTS,
    ensures grant_at(c, d, l) == slot_grant(c, base(d) + (l as int))
{
}

/// A cut rewrites one entry into the same grant, fenced exactly when the
/// affected set names its key.
proof fn cut_entry(old: &Core, new: &Core, affected: Seq<Option<GrantKey>>, i: int)
    requires
        new.slots@ == cut_table(old, affected),
        0 <= i < TOTAL_SLOTS,
    ensures
        slot_is_reserved(new, i) == slot_is_reserved(old, i),
        slot_empty(new, i) == slot_empty(old, i),
        match slot_grant(old, i) {
            None => slot_grant(new, i) == None,
            Some(g) => match slot_grant(new, i) {
                None => false,
                Some(g2) => {
                    &&& same_incarnation(g2, g)
                    // A grant the snapshot owns is fenced; every other entry keeps
                    // its exact grant, fence bit included.
                    &&& g2.fenced == (g.fenced || match affected[i] {
                        Some(k) => same_key(k, grant_key(old, g)),
                        None => false,
                    })
                },
            },
        },
{
    assert(new.slots@[i] == cut_table(old, affected)[i]);
    assert(cut_table(old, affected)[i] == fenced_entry(old, i, affected));
    match old.slots[i] {
        SlotEntry::Empty => {},
        SlotEntry::Reserved => {},
        SlotEntry::Grant(g) => {
            assert(slot_grant(old, i) == Some(g));
            match affected[i] {
                Some(k) => {
                    if same_key(k, grant_key(old, g)) {
                        assert(new.slots@[i] == SlotEntry::Grant(fence(g)));
                    } else {
                        assert(new.slots@[i] == SlotEntry::Grant(g));
                    }
                },
                None => {
                    assert(new.slots@[i] == SlotEntry::Grant(g));
                },
            }
        },
    }
}

/// A completed finalization rewrites one entry: an affected grant is removed and
/// every other entry keeps its exact contents.
proof fn clear_entry_facts(old: &Core, new: &Core, affected: Seq<Option<GrantKey>>, i: int)
    requires
        new.slots@ == cleared_table(old, affected),
        0 <= i < TOTAL_SLOTS,
    ensures
        slot_is_reserved(new, i) == slot_is_reserved(old, i),
        match slot_grant(old, i) {
            None => slot_grant(new, i) == None,
            Some(g0) => match slot_grant(new, i) {
                None => match affected[i] {
                    Some(k) => same_key(k, grant_key(old, g0)),
                    None => false,
                },
                Some(g) => {
                    &&& g == g0
                    &&& !(match affected[i] {
                        Some(k) => same_key(k, grant_key(old, g0)),
                        None => false,
                    })
                },
            },
        },
{
    assert(new.slots@[i] == cleared_table(old, affected)[i]);
    assert(cleared_table(old, affected)[i] == cleared_entry(old, i, affected));
    match old.slots[i] {
        SlotEntry::Empty => {},
        SlotEntry::Reserved => {},
        SlotEntry::Grant(g) => {
            assert(slot_grant(old, i) == Some(g));
            match affected[i] {
                Some(k) => {
                    if same_key(k, grant_key(old, g)) {
                        assert(new.slots@[i] == SlotEntry::Empty);
                    } else {
                        assert(new.slots@[i] == SlotEntry::Grant(g));
                    }
                },
                None => {
                    assert(new.slots@[i] == SlotEntry::Grant(g));
                },
            }
        },
    }
}

/// A key that resolved before a cut still resolves, to the same incarnation: the
/// cut keeps every entry's incident (holder, local, serial, object, parent,
/// rights, scope) and only writes the fenced bit.
proof fn cut_resolve(old: &Core, new: &Core, affected: Seq<Option<GrantKey>>, k: GrantKey)
    requires
        new.slots@ == cut_table(old, affected),
        same_instance(new.instance, old.instance),
    ensures
        match key_resolve(old, k) {
            None => key_resolve(new, k) == None,
            Some(g) => match key_resolve(new, k) {
                None => false,
                Some(g2) => same_incarnation(g2, g),
            },
        },
{
    if !same_instance(k.instance, old.instance) {
        assert(!same_instance(k.instance, new.instance));
    } else if !((k.local as int) < domain_capacity(k.domain.id)) {
    } else {
        let li = base(k.domain.id) + (k.local as int);
        slot_index_bounds(k.domain.id, k.local);
        assert(0 <= li && li < TOTAL_SLOTS);
        grant_at_slot_grant(old, k.domain.id, k.local);
        grant_at_slot_grant(new, k.domain.id, k.local);
        cut_entry(old, new, affected, li);
        match grant_at(old, k.domain.id, k.local) {
            None => {
                assert(slot_grant(old, li) == None);
                assert(slot_grant(new, li) == None);
                assert(key_resolve(old, k) == None);
                assert(key_resolve(new, k) == None);
            },
            Some(g) => {
                assert(slot_grant(old, li) == Some(g));
                // The key also checks the serial and the resolved holder domain, so
                // a grant at the right slot may still not be the one it names.
                if g.serial == k.serial && same_domain(k.domain, g.holder) {
                    assert(key_resolve(old, k) == Some(g));
                    match slot_grant(new, li) {
                        None => { assert(false); }
                        Some(g2) => {
                            assert(same_incarnation(g2, g));
                            assert(key_resolve(new, k) == Some(g2));
                        },
                    }
                } else {
                    assert(key_resolve(old, k) == None) by {
                        assert(slot_grant(old, li) == Some(g));
                    }
                    match slot_grant(new, li) {
                        None => {},
                        Some(g2) => {
                            assert(same_incarnation(g2, g));
                            assert(!(g2.serial == k.serial && same_domain(k.domain, g2.holder)));
                            assert(key_resolve(new, k) == None);
                        },
                    }
                }
            },
        }
    }
}

/// Resolution depends only on the instance and the table.
proof fn resolve_cong(c1: &Core, c2: &Core, k: GrantKey)
    requires
        same_instance(c1.instance, c2.instance),
        c1.slots@ == c2.slots@,
    ensures key_resolve(c1, k) == key_resolve(c2, k)
{
    if same_instance(k.instance, c1.instance) {
        assert(same_instance(k.instance, c2.instance));
        assert(grant_at(c1, k.domain.id, k.local) == grant_at(c2, k.domain.id, k.local)) by {
            if (k.local as int) < domain_capacity(k.domain.id) {
                assert(c1.slots@[base(k.domain.id) + (k.local as int)]
                    == c2.slots@[base(k.domain.id) + (k.local as int)]);
                assert(c1.slots[base(k.domain.id) + (k.local as int)]
                    == c2.slots[base(k.domain.id) + (k.local as int)]);
            }
        }
    }
}

/// The lineage walk only tests keys by `same_key` and follows stored parent
/// links, so equal keys give equal answers.
proof fn reach_same_key(c: &Core, a1: GrantKey, a2: GrantKey, k1: GrantKey, k2: GrantKey, fuel: nat)
    requires
        same_key(a1, a2),
        same_key(k1, k2),
    ensures reach_serial(c, a1, k1, fuel) == reach_serial(c, a2, k2, fuel)
    decreases fuel
{
    if same_key(k1, a1) {
        assert(same_key(k2, a2));
        assert(reach_serial(c, a1, k1, fuel));
        assert(reach_serial(c, a2, k2, fuel));
    } else if fuel == 0 {
        assert(!same_key(k2, a2));
        assert(!reach_serial(c, a1, k1, 0));
        assert(!reach_serial(c, a2, k2, 0));
    } else {
        assert(!same_key(k2, a2));
        resolve_same_key(c, k1, k2);
        match key_resolve(c, k1) {
            Some(g) => match g.parent {
                Some(p) => {
                    if (p.serial as nat) < fuel {
                        reach_same_key(c, a1, a2, p, p, p.serial as nat);
                    }
                },
                None => {},
            },
            None => {},
        }
    }
}

/// A cut changes no key's answer to the lineage question.
proof fn reach_cut(
    old: &Core,
    new: &Core,
    affected: Seq<Option<GrantKey>>,
    a1: GrantKey,
    a2: GrantKey,
    k: GrantKey,
    fuel: nat,
)
    requires
        new.slots@ == cut_table(old, affected),
        same_instance(new.instance, old.instance),
        same_key(a1, a2),
        reach_serial(old, a1, k, fuel),
    ensures reach_serial(new, a2, k, fuel)
    decreases fuel
{
    if same_key(k, a1) {
        assert(same_key(k, a2));
        assert(reach_serial(new, a2, k, fuel));
    } else if fuel == 0 {
        assert(false);
    } else {
        assert(!same_key(k, a2));
        match key_resolve(old, k) {
            Some(g) => {
                cut_resolve(old, new, affected, k);
                match g.parent {
                    Some(p) => {
                        if (p.serial as nat) < fuel {
                            reach_cut(old, new, affected, a1, a2, p, p.serial as nat);
                            match key_resolve(new, k) {
                                Some(g2) => {
                                    assert(g2.parent == g.parent);
                                    assert(g2.serial == g.serial);
                                    assert((p.serial as nat) < fuel);
                                    assert(reach_serial(new, a2, k, fuel));
                                },
                                None => { assert(false); }
                            }
                        } else {
                            assert(false);
                        }
                    },
                    None => { assert(false); }
                }
            },
            None => { assert(false); }
        }
    }
}

/// The lineage answer is an equality, not just an implication: a step that leaves
/// the table and the instance alone decides every walk the same way.
proof fn reach_slots_eq(c1: &Core, c2: &Core, anc: GrantKey, k: GrantKey, fuel: nat)
    requires
        same_instance(c1.instance, c2.instance),
        c1.slots@ == c2.slots@,
    ensures reach_serial(c1, anc, k, fuel) == reach_serial(c2, anc, k, fuel)
    decreases fuel
{
    if same_key(k, anc) {
        assert(reach_serial(c2, anc, k, fuel));
    } else if fuel == 0 {
        assert(!reach_serial(c2, anc, k, fuel));
    } else {
        resolve_cong(c1, c2, k);
        match key_resolve(c1, k) {
            Some(g) => match g.parent {
                Some(p) => {
                    assert(key_resolve(c2, k) == Some(g));
                    if (p.serial as nat) < fuel {
                        reach_slots_eq(c1, c2, anc, p, p.serial as nat);
                    }
                },
                None => {
                    assert(key_resolve(c2, k) == Some(g));
                },
            },
            None => {
                assert(key_resolve(c2, k) == None);
            },
        }
    }
}

/// A step that leaves the table and the instance alone keeps every reachable
/// answer reachable.
proof fn reach_same_slots(c1: &Core, c2: &Core, anc: GrantKey, k: GrantKey, fuel: nat)
    requires
        same_instance(c1.instance, c2.instance),
        c1.slots@ == c2.slots@,
        reach_serial(c1, anc, k, fuel),
    ensures reach_serial(c2, anc, k, fuel)
    decreases fuel
{
    if same_key(k, anc) {
        assert(reach_serial(c2, anc, k, fuel));
    } else if fuel == 0 {
        assert(false);
    } else {
        resolve_cong(c1, c2, k);
        match key_resolve(c1, k) {
            Some(g) => match g.parent {
                Some(p) => {
                    if (p.serial as nat) < fuel {
                        reach_same_slots(c1, c2, anc, p, p.serial as nat);
                        assert(reach_serial(c2, anc, k, fuel));
                    } else {
                        assert(false);
                    }
                },
                None => { assert(false); },
            },
            None => { assert(false); },
        }
    }
}

/// Every key the record calls affected is in its target's lineage.
proof fn affected_is_lineage(c: &Core, r: RetirementRecord, k: GrantKey)
    requires
        forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] affected_wf(c, r, i),
        in_affected(r, k),
    ensures descendant_or_self(c, r.target, k)
{
    let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r, j, k);
    assert(affected_wf(c, r, j));
    match r.affected[j] {
        Some(k2) => {
            assert(same_key(k2, k));
            assert(descendant_or_self(c, r.target, k2));
            assert(k2.serial == k.serial);
            reach_same_key(c, r.target, r.target, k2, k, k2.serial as nat);
            assert(descendant_or_self(c, r.target, k));
        },
        None => {},
    }
}

/// A placed grant in the target's exact lineage is in the record's affected set.
proof fn lineage_is_affected(c: &Core, r: RetirementRecord, g: Grant, i: int)
    requires
        r.affected@ == lineage_snapshot(c, r.target),
        0 <= i < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        descendant_or_self(c, r.target, grant_key(c, g)),
    ensures in_affected(r, grant_key(c, g))
{
    assert(lineage_snapshot(c, r.target)[i] == lineage_key(c, r.target, i));
    assert(lineage_key(c, r.target, i) == Some(grant_key(c, g)));
    assert(r.affected@[i] == Some(grant_key(c, g)));
    assert(r.affected[i] == Some(grant_key(c, g)));
    assert(affected_has(r, i, grant_key(c, g)));
    assert(in_affected(r, grant_key(c, g)));
}

/// A placed child of a grant the record owns is itself owned: `live_wf` says a
/// live grant has a live parent, and `fenced_matches` turns ownership into the
/// fenced bit and back.
proof fn affected_child_affected(
    c: &Core,
    r: RetirementRecord,
    i: int,
    j: int,
    g: Grant,
    pg: Grant,
)
    requires
        0 <= i < TOTAL_SLOTS,
        0 <= j < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        slot_grant(c, j) == Some(pg),
        match g.parent {
            Some(p) => key_resolve(c, p) == Some(pg),
            None => false,
        },
        forall|x: int| 0 <= x < TOTAL_SLOTS ==> #[trigger] fenced_matches(c, r, x),
        forall|x: int| 0 <= x < TOTAL_SLOTS ==> #[trigger] live_at(c, x),
        in_affected(r, grant_key(c, pg)),
    ensures in_affected(r, grant_key(c, g))
{
    assert(fenced_matches(c, r, j));
    assert(pg.fenced);
    assert(fenced_matches(c, r, i));
    if !in_affected(r, grant_key(c, g)) {
        assert(!g.fenced);
        assert(live_at(c, i));
        match g.parent {
            Some(p) => {
                assert(key_resolve(c, p) == Some(pg));
                assert(!pg.fenced);
            },
            None => {},
        }
        assert(false);
    }
}

// ---------------------------------------------------------------------------
// The retirement transitions preserve the invariant
// ---------------------------------------------------------------------------

/// A grant some key resolves to is placed at its holder's own table index.
proof fn resolved_grant_placed(c: &Core, k: GrantKey, g: Grant)
    requires
        inv_core(c),
        key_resolve(c, k) == Some(g),
    ensures
        slot_grant(c, base(g.holder.id) + (g.local as int)) == Some(g),
        0 <= base(g.holder.id) + (g.local as int) < TOTAL_SLOTS,
{
    assert(same_instance(k.instance, c.instance));
    assert(grant_at(c, k.domain.id, k.local) == Some(g));
    assert((k.local as int) < domain_capacity(k.domain.id));
    assert(same_domain(k.domain, g.holder));
    assert(g.serial == k.serial);
    assert(base(g.holder.id) == base(k.domain.id));
    // A placed grant sits at the index its own holder and local name, so the slot
    // the key named is the grant's own index.
    let li = base(k.domain.id) + (k.local as int);
    slot_index_bounds(k.domain.id, k.local);
    grant_at_slot_grant(c, k.domain.id, k.local);
    assert(slot_grant(c, li) == Some(g));
    assert(placed_wf(c, li));
    assert(base(g.holder.id) + (g.local as int) == li);
    assert(base(g.holder.id) + (g.local as int) == base(g.holder.id) + (k.local as int));
    slot_index_bounds(g.holder.id, g.local);
}

/// The affected set owns a placed grant's key exactly when the snapshot entry at
/// that grant's own index names it: grant keys are unique in the table.
proof fn affected_at_own_index(c: &Core, r: RetirementRecord, g: Grant, i: int)
    requires
        inv(c),
        r.affected@ == lineage_snapshot(c, r.target),
        0 <= i < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
    ensures
        in_affected(r, grant_key(c, g)) == (match r.affected[i] {
            Some(k) => same_key(k, grant_key(c, g)),
            None => false,
        })
{
    let gk = grant_key(c, g);
    if match r.affected[i] {
        Some(k) => same_key(k, gk),
        None => false,
    } {
        assert(affected_has(r, i, gk));
        assert(in_affected(r, gk));
    }
    if in_affected(r, gk) {
        let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r, j, gk);
        assert(affected_has(r, j, gk));
        assert(r.affected@[j] == lineage_snapshot(c, r.target)[j]);
        assert(lineage_snapshot(c, r.target)[j] == lineage_key(c, r.target, j));
        match r.affected[j] {
            Some(kj) => {
                assert(same_key(kj, gk));
                match slot_grant(c, j) {
                    Some(gj) => {
                        assert(descendant_or_self(c, r.target, grant_key(c, gj)));
                        assert(lineage_key(c, r.target, j) == Some(grant_key(c, gj)));
                        assert(same_key(grant_key(c, gj), kj));
                        assert(gj.serial == gk.serial);
                        if j != i {
                            assert(serials_distinct_at(c, i, j)) by {
                                assert(serials_distinct(c));
                            }
                            assert(g.serial != gj.serial);
                            assert(g.serial == gk.serial);
                            assert(false);
                        }
                        assert(j == i);
                    },
                    None => { assert(false); },
                }
            },
            None => { assert(false); },
        }
    }
}

/// A key that resolves names a placed grant: under the invariant the grant sits
/// at the key's own index, so the key and that grant's exact key agree.
proof fn resolved_key_is_exact(c: &Core, p: GrantKey, pg: Grant)
    requires
        inv_core(c),
        key_resolve(c, p) == Some(pg),
    ensures same_key(p, grant_key(c, pg))
{
    assert(same_instance(p.instance, c.instance));
    assert(grant_at(c, p.domain.id, p.local) == Some(pg));
    assert((p.local as int) < domain_capacity(p.domain.id));
    assert(pg.serial == p.serial);
    assert(same_domain(p.domain, pg.holder));
    assert(base(pg.holder.id) == base(p.domain.id));
    let li = base(p.domain.id) + (p.local as int);
    slot_index_bounds(p.domain.id, p.local);
    grant_at_slot_grant(c, p.domain.id, p.local);
    assert(slot_grant(c, li) == Some(pg));
    assert(placed_wf(c, li));
    assert(base(pg.holder.id) + (pg.local as int) == li);
    assert(base(pg.holder.id) + (pg.local as int) == base(p.domain.id) + (p.local as int));
    assert(same_instance(p.instance, grant_key(c, pg).instance));
    assert(same_domain(p.domain, grant_key(c, pg).domain));
    assert(p.local == grant_key(c, pg).local);
    assert(p.serial == grant_key(c, pg).serial);
    assert(same_key(p, grant_key(c, pg)));
}

/// A live grant's ancestor chain ends at the bootstrap root: `live_wf` keeps every
/// link of that chain live, `link_at` makes it strictly descend in serial, and a
/// chain can only end at the parentless grant in the root's own slot. So while
/// anything live is placed, the root slot is occupied.
proof fn live_has_root(c: &Core, i: int, g: Grant, fuel: nat)
    requires
        inv(c),
        0 <= i < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        !g.fenced,
        (g.serial as nat) <= fuel,
    ensures grant_at(c, c.manifest.root.id, 0) != None
    decreases fuel
{
    assert(live_at(c, i));
    assert(link_at(c, i));
    match g.parent {
        None => {
            assert(i == base(c.manifest.root.id));
            assert(base(c.manifest.root.id) == 0);
            assert((0 as int) < domain_capacity(c.manifest.root.id));
            assert(grant_at(c, c.manifest.root.id, 0) == slot_grant(c, i));
            assert(grant_at(c, c.manifest.root.id, 0) == Some(g));
        },
        Some(p) => {
            match key_resolve(c, p) {
                None => { assert(false); },
                Some(pg) => {
                    assert(!pg.fenced);
                    assert(p.serial < g.serial);
                    assert(p.serial == pg.serial);
                    resolved_grant_placed(c, p, pg);
                    let j = base(pg.holder.id) + (pg.local as int);
                    assert(slot_grant(c, j) == Some(pg));
                    assert((pg.serial as nat) <= (p.serial as nat));
                    assert((p.serial as nat) < (g.serial as nat));
                    assert((p.serial as nat) < fuel);
                    live_has_root(c, j, pg, p.serial as nat);
                },
            }
        },
    }
}

/// The exact key of a placed grant resolves to that grant.
proof fn grant_key_resolves(c: &Core, i: int, g: Grant)
    requires
        inv_core(c),
        0 <= i < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
    ensures key_resolve(c, grant_key(c, g)) == Some(g)
{
    assert(placed_wf(c, i));
    assert(base(g.holder.id) + (g.local as int) == i);
    assert((g.local as int) < domain_capacity(g.holder.id));
    assert(0 <= base(g.holder.id) + (g.local as int) < TOTAL_SLOTS);
    grant_at_slot_grant(c, g.holder.id, g.local);
    assert(grant_at(c, g.holder.id, g.local) == Some(g));
    assert(same_instance(grant_key(c, g).instance, c.instance));
    assert(grant_key(c, g).serial == g.serial);
    assert(same_domain(grant_key(c, g).domain, g.holder));
}

/// A placed child of a grant the record owns is itself owned: the affected set is
/// the exact lineage, and a live parent link is one descent step inside it.
proof fn lineage_child_owned(
    c: &Core,
    r: RetirementRecord,
    i: int,
    j: int,
    g: Grant,
    pg: Grant,
)
    requires
        inv(c),
        r.affected@ == lineage_snapshot(c, r.target),
        0 <= i < TOTAL_SLOTS,
        0 <= j < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        slot_grant(c, j) == Some(pg),
        match g.parent {
            Some(p) => key_resolve(c, p) == Some(pg),
            None => false,
        },
        in_affected(r, grant_key(c, pg)),
    ensures in_affected(r, grant_key(c, g))
{
    // The owned key names the slot it sits in, so it is a true lineage entry.
    affected_at_own_index(c, r, pg, j);
    assert(lineage_key(c, r.target, j) == Some(grant_key(c, pg)));
    assert(descendant_or_self(c, r.target, grant_key(c, pg)));
    // One more step down the same chain stays inside the lineage.
    let p = choose|p: GrantKey| g.parent == Some(p) && key_resolve(c, p) == Some(pg);
    assert(g.parent == Some(p));
    assert(key_resolve(c, p) == Some(pg));
    resolved_key_is_exact(c, p, pg);
    assert(same_key(p, grant_key(c, pg)));
    assert(reach_serial(c, r.target, grant_key(c, pg), pg.serial as nat));
    assert(p.serial == pg.serial);
    reach_same_key(c, r.target, r.target, grant_key(c, pg), p, p.serial as nat);
    assert(reach_serial(c, r.target, p, p.serial as nat));
    assert(link_at(c, i));
    assert(p.serial < g.serial);
    assert(placed_wf(c, i));
    assert(g.serial != 0);
    grant_key_resolves(c, i, g);
    assert(key_resolve(c, grant_key(c, g)) == Some(g));
    assert(descendant_or_self(c, r.target, grant_key(c, g)));
    lineage_is_affected(c, r, g, i);
}

/// The key a `Retain` records names exactly the grant it was admitted through,
/// still resolving in the new state with a scope that admits the effect.
proof fn retained_key_wf_at(
    old: &Core,
    new: &Core,
    ctx: &AuthCtx,
    h: Handle,
    g: Grant,
    effect: Effect,
    receipt: UseReceipt,
    k: EffectKey,
)
    requires
        retention_recorded(new, old, ctx, h, effect, receipt),
        grant_at(old, h.domain.id, h.local) == Some(g),
        same_object(g.object, old.manifest.object),
        same_instance(h.instance, new.instance),
        new.retained == Some(k),
    ensures retained_key_wf(new, k)
{
    // Bind the recorded key: `retention_recorded` states the recording for the
    // key the slot actually holds, and the caller names that same key.
    let kx = choose|kx: EffectKey| new.retained == Some(kx)
        && same_key(kx.grant, receipt.grant)
        && kx.kind == effect
        && same_instance(kx.instance, new.instance)
        && same_object(kx.object, new.manifest.object)
        && kx.number == new.admissions;
    assert(new.retained == Some(kx));
    assert(kx == k);
    assert(same_instance(k.instance, new.instance));
    assert(same_object(k.object, new.manifest.object));
    assert(k.number != 0);
    assert(k.number <= new.admissions);
    assert(new.slots@ == old.slots@);
    assert(same_key(k.grant, receipt.grant));
    assert(same_instance(receipt.grant.instance, h.instance));
    assert(same_instance(k.grant.instance, new.instance));
    assert(k.grant.local == h.local);
    assert(k.grant.serial == h.serial);
    assert(same_domain(k.grant.domain, h.domain));
    assert(g.serial == h.serial);
    assert(same_domain(h.domain, g.holder));
    assert((h.local as int) < domain_capacity(h.domain.id));
    slot_index_bounds(h.domain.id, h.local);
    grant_at_slot_grant(old, h.domain.id, h.local);
    grant_at_slot_grant(new, h.domain.id, h.local);
    assert(slot_grant(old, base(h.domain.id) + (h.local as int)) == Some(g));
    assert(slot_grant(new, base(h.domain.id) + (h.local as int)) == Some(g));
    assert(grant_at(new, k.grant.domain.id, k.grant.local) == Some(g));
    assert(key_resolve(new, k.grant) == Some(g));
    assert(g.scope.allows(effect));
    assert(k.kind == effect);
}

/// Recording one retained activity keeps the invariant: the table, the serials
/// and the retirement record are untouched, and the one new key names a live,
/// unfenced grant the record cannot own.
broadcast proof fn retain_preserves_inv(
    old: &Core,
    new: &Core,
    ctx: &AuthCtx,
    h: Handle,
    effect: Effect,
    receipt: UseReceipt,
)
    requires
        inv(old),
        #[trigger] retention_recorded(new, old, ctx, h, effect, receipt),
        effect_key_is_none(old.retained),
        same_instance(h.instance, new.instance),
    ensures inv(new)
{
    assert(admission_frame(new, old, ctx.domain, h, effect, receipt));
    let g = choose|g: Grant| grant_at(old, h.domain.id, h.local) == Some(g);
    assert(grant_at(old, h.domain.id, h.local) == Some(g));
    assert(same_instance(new.instance, old.instance));
    assert(new.manifest == old.manifest);
    assert(new.boot_id == old.boot_id);
    assert(new.slots@ == old.slots@);
    assert(new.next_serial == old.next_serial);
    assert(new.admissions == old.admissions + 1);
    assert(new.cut_revision == old.cut_revision);
    assert(same_record_option(new.record, old.record));
    unchanged_keeps_inventory(old, new);
    assert(new.boot_id == BOOT_ID);
    assert(base(new.manifest.root.id) == 0);
    assert(base(new.manifest.service.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.root.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.service.id) == SERVICE_CAPACITY as int);
    assert(new.next_serial != 0);
    assert(same_domain(h.domain, ctx.domain));
    assert(!g.fenced);
    assert(g.rights.may_use);
    assert(g.scope.allows(effect));
    assert(same_domain(g.holder, ctx.domain));
    assert(same_domain(h.domain, g.holder));
    assert((h.local as int) < domain_capacity(h.domain.id));
    slot_index_bounds(h.domain.id, h.local);
    assert(0 <= base(h.domain.id) + (h.local as int) < TOTAL_SLOTS);
    grant_at_slot_grant(old, h.domain.id, h.local);
    assert(slot_grant(old, base(h.domain.id) + (h.local as int)) == Some(g));
    assert(placed_wf(old, base(h.domain.id) + (h.local as int)));
    assert(same_object(g.object, old.manifest.object));
    let k = choose|k: EffectKey| new.retained == Some(k);
    assert(new.retained == Some(k));

    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] placed_wf(new, i) by {
        assert(placed_wf(old, i));
        assert(new.slots@[i] == old.slots@[i]);
        assert(new.slots[i] == old.slots[i]);
        assert(slot_grant(new, i) == slot_grant(old, i));
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(new, i) by {
        assert(reserved_wf(old, i));
        assert(new.slots[i] == old.slots[i]);
        assert(slot_is_reserved(new, i) == slot_is_reserved(old, i));
    }
    assert(manifest_valid(&new.manifest));
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] service_bounded(new, i) by {
        assert(service_bounded(old, i));
        assert(slot_grant(new, i) == slot_grant(old, i));
        assert(new.manifest == old.manifest);
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] link_at(new, i) by {
        assert(link_at(old, i));
        assert(new.slots[i] == old.slots[i]);
        assert(slot_grant(new, i) == slot_grant(old, i));
        match slot_grant(old, i) {
            None => {},
            Some(gi) => match gi.parent {
                None => {},
                Some(p) => match key_resolve(old, p) {
                    Some(pg) => {
                        resolve_cong(old, new, p);
                        assert(key_resolve(new, p) == Some(pg));
                    },
                    None => {},
                },
            },
        }
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] live_at(new, i) by {
        assert(live_at(old, i));
        assert(new.slots[i] == old.slots[i]);
        assert(slot_grant(new, i) == slot_grant(old, i));
        match slot_grant(old, i) {
            None => {},
            Some(gi) => match gi.parent {
                None => {},
                Some(p) => match key_resolve(old, p) {
                    Some(pg) => {
                        resolve_cong(old, new, p);
                        assert(key_resolve(new, p) == Some(pg));
                    },
                    None => {},
                },
            },
        }
    }
    assert forall|i: int, j: int|
        0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j implies
            #[trigger] serials_distinct_at(new, i, j) by {
        assert(serials_distinct_at(old, i, j));
        assert(new.slots[i] == old.slots[i]);
        assert(new.slots[j] == old.slots[j]);
        assert(slot_grant(new, i) == slot_grant(old, i));
        assert(slot_grant(new, j) == slot_grant(old, j));
    }
    assert(root_placed(new)) by {
        assert(root_placed(old));
        assert(grant_at(new, new.manifest.root.id, 0)
            == grant_at(old, old.manifest.root.id, 0));
        match grant_at(old, old.manifest.root.id, 0) {
            None => {
                // Retain consumed a placed, usable grant, so the old table is
                // not empty and its root slot cannot be vacant.
                assert(slot_is_grant(old, base(h.domain.id) + (h.local as int)));
                assert(!slot_is_grant(old, base(h.domain.id) + (h.local as int)));
                assert(false);
            },
            Some(rg) => match rg.parent {
                None => {},
                Some(_) => { assert(false); },
            },
        }
    }

    match new.record {
        None => {
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] unfenced_at(new, i) by {
                assert(unfenced_at(old, i));
                assert(slot_grant(new, i) == slot_grant(old, i));
            }
            retained_key_wf_at(old, new, ctx, h, g, effect, receipt, k);
        },
        Some(r_new) => {
            let r_old = choose|r_old: RetirementRecord| old.record == Some(r_old);
            assert(old.record == Some(r_old));
            assert(same_dependency_option(r_new.dependency, r_old.dependency));
            assert(r_new.affected@ == r_old.affected@);
            assert(same_instance(r_new.instance, new.instance));
            assert(same_object(r_new.object, new.manifest.object));
            assert(r_new.revision != 0);
            assert(r_new.revision <= new.cut_revision);
            assert(same_domain(r_new.observer, new.manifest.root)
                || same_domain(r_new.observer, new.manifest.service));
            assert(same_key(r_new.target, r_old.target));
            assert(in_affected(r_old, r_old.target));
            in_affected_cong(r_old, r_new, r_old.target);
            assert(in_affected(r_new, r_old.target));
            in_affected_same_key(r_new, r_old.target, r_new.target);
            assert(in_affected(r_new, r_new.target));
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] fenced_matches(new, r_new, i) by {
                assert(fenced_matches(old, r_old, i));
                assert(new.slots[i] == old.slots[i]);
                assert(slot_grant(new, i) == slot_grant(old, i));
                match slot_grant(old, i) {
                    None => {},
                    Some(gi) => {
                        assert(grant_key(new, gi) == grant_key(old, gi));
                        in_affected_cong(r_new, r_old, grant_key(old, gi));
                    },
                }
            }
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] affected_wf(new, r_new, i) by {
                match r_new.affected[i] {
                    None => {},
                    Some(kk) => {
                        assert(affected_wf(old, r_old, i));
                        assert(r_old.affected[i] == Some(kk));
                        assert(resolves_fenced(old, kk));
                        resolve_cong(old, new, kk);
                        assert(resolves_fenced(new, kk));
                        assert(descendant_or_self(old, r_old.target, kk));
                        assert(same_key(r_new.target, r_old.target));
                        assert(kk.serial as nat == kk.serial as nat);
                        reach_same_key(old, r_old.target, r_new.target, kk, kk, kk.serial as nat);
                        assert(descendant_or_self(old, r_new.target, kk));
                        reach_same_slots(old, new, r_new.target, kk, kk.serial as nat);
                        assert(descendant_or_self(new, r_new.target, kk));
                    },
                }
            }
            match r_new.dependency {
                None => {
                    retained_key_wf_at(old, new, ctx, h, g, effect, receipt, k);
                    // The retained key names a live grant, so it cannot be one of
                    // the cut's affected keys.
                    assert(key_resolve(new, k.grant) == Some(g));
                    assert(!g.fenced);
                    live_key_not_affected(new, r_new, k.grant, g);
                },
                Some(d) => {
                    match r_old.dependency {
                        None => { assert(false); },
                        Some(d_old) => {
                            assert(same_effect_key(d.key, d_old.key));
                            assert(d.satisfied == d_old.satisfied);
                            if !d.satisfied {
                                assert(dependency_wf(old, r_old));
                                assert(false);
                            }
                            assert(same_instance(d.key.instance, new.instance));
                            assert(same_object(d.key.object, new.manifest.object));
                            assert(d.key.number != 0);
                            assert(d.key.number <= new.admissions);
                            resolve_cong(old, new, d_old.key.grant);
                            resolve_same_key(new, d.key.grant, d_old.key.grant);
                            assert(key_resolve(new, d.key.grant)
                                == key_resolve(old, d_old.key.grant));
                            assert(d.key.kind == d_old.key.kind);
                            assert(match key_resolve(new, d.key.grant) {
                                Some(g) => g.scope.allows(d.key.kind),
                                None => false,
                            }) by {
                                match key_resolve(old, d_old.key.grant) {
                                    Some(g_d) => {
                                        assert(g_d.scope.allows(d_old.key.kind));
                                        assert(g_d.scope.allows(d.key.kind));
                                    },
                                    None => {},
                                }
                            }
                            // The new activity carries this admission's number, which
                            // is strictly above the record's own: the two differ.
                            assert(k.number == new.admissions);
                            assert(d.key.number <= old.admissions);
                            assert(k.number != d.key.number);
                            assert(!same_effect_key(k, d.key));
                            in_affected_cong(r_new, r_old, d.key.grant);
                            in_affected_cong(r_new, r_old, k.grant);
                            assert(in_affected(r_new, d.key.grant));
                            // The retained key names a live grant, so it is
                            // outside the cut's affected set.
                            retained_key_wf_at(old, new, ctx, h, g, effect, receipt, k);
                            assert(key_resolve(new, k.grant) == Some(g));
                            assert(!g.fenced);
                            live_key_not_affected(new, r_new, k.grant, g);
                        },
                    }
                },
            }
        }
    }
    // No slot moves and the record keeps its target and affected set, so the
    // outstanding cut is still exactly the target's lineage.
    same_record_option_keeps_cut(new.record, old.record);
    cut_ledger_kept(old, new);
}

/// A step that leaves the manifest and the table alone keeps the manifest
/// inventory valid and every service grant's permit bound.
proof fn unchanged_keeps_inventory(old: &Core, new: &Core)
    requires
        inv(old),
        new.manifest == old.manifest,
        new.slots@ == old.slots@,
    ensures
        manifest_valid(&new.manifest),
        forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] service_bounded(new, i),
{
    assert(manifest_valid(&old.manifest));
    assert(manifest_valid(&new.manifest));
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] service_bounded(new, i) by {
        assert(service_bounded(old, i));
        assert(slot_grant(new, i) == slot_grant(old, i));
    }
}

/// A step that leaves the tables, the record and the counters alone keeps the
/// invariant, and the one counter it may move is `admissions`, upward: a commit
/// that only spends an admission changes no table entry, no key and no record,
/// and every admission-bounded clause in the invariant is monotone in that
/// counter. `unchanged_preserves_inv` is the equality case; `use_preserves_inv`
/// is the spending case.
/// The rlimit is proof-search budget only: the frame must re-establish every
/// pointwise conjunct plus the snapshot equality of the cut, and the default
/// budget does not reach it.
#[verifier::rlimit(4000000)]
proof fn frame_preserves_inv(old: &Core, new: &Core)
    requires
        inv(old),
        same_instance(new.instance, old.instance),
        new.manifest == old.manifest,
        new.boot_id == old.boot_id,
        new.slots@ == old.slots@,
        new.next_serial == old.next_serial,
        new.admissions >= old.admissions,
        new.delegation_used == old.delegation_used,
        new.cut_revision == old.cut_revision,
        same_record_option(new.record, old.record),
        same_effect_key_option(new.retained, old.retained),
    ensures inv(new)
{
    assert(same_instance(new.instance, old.instance));
    assert(new.manifest == old.manifest);
    assert(new.boot_id == old.boot_id);
    assert(new.slots@ == old.slots@);
    assert(new.next_serial == old.next_serial);
    assert(new.admissions >= old.admissions);
    assert(new.delegation_used == old.delegation_used);
    assert(new.cut_revision == old.cut_revision);
    assert(same_effect_key_option(new.retained, old.retained));
    assert(same_record_option(new.record, old.record));
    unchanged_keeps_inventory(old, new);
    assert(base(new.manifest.root.id) == 0);
    assert(base(new.manifest.service.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.root.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.service.id) == SERVICE_CAPACITY as int);
    assert(new.next_serial != 0);

    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] placed_wf(new, i) by {
        assert(placed_wf(old, i));
        assert(slot_grant(new, i) == slot_grant(old, i));
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(new, i) by {
        assert(reserved_wf(old, i));
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] link_at(new, i) by {
        assert(link_at(old, i));
        match slot_grant(old, i) {
            None => {},
            Some(gi) => match gi.parent {
                None => {},
                Some(p) => match key_resolve(old, p) {
                    Some(pg) => {
                        resolve_cong(old, new, p);
                        assert(key_resolve(new, p) == Some(pg));
                    },
                    None => {},
                },
            },
        }
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] live_at(new, i) by {
        assert(live_at(old, i));
        match slot_grant(old, i) {
            None => {},
            Some(gi) => match gi.parent {
                None => {},
                Some(p) => match key_resolve(old, p) {
                    Some(pg) => {
                        resolve_cong(old, new, p);
                        assert(key_resolve(new, p) == Some(pg));
                    },
                    None => {},
                },
            },
        }
    }
    assert forall|i: int, j: int|
        0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j implies
            #[trigger] serials_distinct_at(new, i, j) by {
        assert(serials_distinct_at(old, i, j));
        assert(slot_grant(new, i) == slot_grant(old, i));
        assert(slot_grant(new, j) == slot_grant(old, j));
    }
    assert(root_placed(new)) by {
        assert(root_placed(old));
        assert(grant_at(new, new.manifest.root.id, 0) == grant_at(old, old.manifest.root.id, 0));
        match grant_at(old, old.manifest.root.id, 0) {
            None => {
                // Nothing moved, so the vacant-root state transfers whole.
                assert forall|i: int| 0 <= i < TOTAL_SLOTS implies !slot_is_grant(new, i) by {
                    assert(!slot_is_grant(old, i));
                    assert(new.slots[i] == old.slots[i]);
                    assert(slot_grant(new, i) == slot_grant(old, i));
                }
                match new.retained {
                    None => { assert(effect_key_is_none(new.retained)); },
                    Some(_) => {
                        assert(effect_key_is_none(old.retained));
                        assert(same_effect_key_option(new.retained, old.retained));
                    },
                }
                match new.record {
                    None => { assert(record_is_none(new.record)); },
                    Some(_) => {
                        assert(record_is_none(old.record));
                        assert(same_record_option(new.record, old.record));
                    },
                }
            },
            Some(rg) => match rg.parent {
                None => {},
                Some(_) => { assert(false); },
            },
        }
    }

    match old.record {
        None => {
            assert(record_is_none(new.record));
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] unfenced_at(new, i) by {
                assert(unfenced_at(old, i));
                assert(slot_grant(new, i) == slot_grant(old, i));
            }
            match old.retained {
                None => { assert(effect_key_is_none(new.retained)); },
                Some(k) => {
                    assert(retained_key_wf(old, k));
                    let k2 = choose|k2: EffectKey| new.retained == Some(k2) && same_effect_key(k2, k);
                    assert(new.retained == Some(k2));
                    assert(retained_key_wf(new, k2)) by {
                        assert(same_instance(k2.instance, new.instance));
                        assert(same_object(k2.object, new.manifest.object));
                        assert(k2.number != 0);
                        assert(k2.number <= new.admissions);
                        resolve_same_key(new, k2.grant, k.grant);
                        resolve_cong(old, new, k.grant);
                        assert(key_resolve(new, k2.grant) == key_resolve(old, k.grant));
                    }
                },
            }
        },
        Some(r_old) => {
            let r_new = choose|r: RetirementRecord|
                new.record == Some(r) && same_record_option(new.record, old.record);
            assert(new.record == Some(r_new));
            assert(same_instance(r_new.instance, new.instance));
            assert(same_object(r_new.object, new.manifest.object));
            assert(r_new.revision != 0);
            assert(r_new.revision <= new.cut_revision);
            assert(same_domain(r_new.observer, new.manifest.root)
                || same_domain(r_new.observer, new.manifest.service));
            assert(r_new.affected@ == r_old.affected@);
            assert(same_key(r_new.target, r_old.target));
            assert(in_affected(r_old, r_old.target));
            in_affected_cong(r_old, r_new, r_old.target);
            in_affected_same_key(r_new, r_old.target, r_new.target);
            assert(in_affected(r_new, r_new.target));
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] fenced_matches(new, r_new, i) by {
                assert(fenced_matches(old, r_old, i));
                match slot_grant(old, i) {
                    None => {},
                    Some(gi) => {
                        assert(grant_key(new, gi) == grant_key(old, gi));
                        in_affected_cong(r_old, r_new, grant_key(old, gi));
                    },
                }
            }
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] affected_wf(new, r_new, i) by {
                match r_old.affected[i] {
                    None => {},
                    Some(kk) => {
                        assert(affected_wf(old, r_old, i));
                        assert(resolves_fenced(old, kk));
                        resolve_cong(old, new, kk);
                        assert(resolves_fenced(new, kk));
                        assert(descendant_or_self(old, r_old.target, kk));
                        reach_same_key(old, r_old.target, r_new.target, kk, kk, kk.serial as nat);
                        assert(descendant_or_self(old, r_new.target, kk));
                        reach_same_slots(old, new, r_new.target, kk, kk.serial as nat);
                        assert(descendant_or_self(new, r_new.target, kk));
                    },
                }
            }
            assert(dependency_wf(new, r_new)) by {
                assert(dependency_wf(old, r_old));
                assert(same_dependency_option(r_new.dependency, r_old.dependency));
                match r_old.dependency {
                    None => {
                        assert(r_new.dependency == None);
                        match old.retained {
                            None => { assert(effect_key_is_none(new.retained)); },
                            Some(k) => {
                                assert(retained_key_wf(old, k));
                                assert(!in_affected(r_old, k.grant));
                                let k2 = choose|k2: EffectKey|
                                    new.retained == Some(k2) && same_effect_key(k2, k);
                                assert(new.retained == Some(k2));
                                assert(retained_key_wf(new, k2)) by {
                                    assert(same_instance(k2.instance, new.instance));
                                    assert(same_object(k2.object, new.manifest.object));
                                    assert(k2.number != 0);
                                    assert(k2.number <= new.admissions);
                                    resolve_same_key(new, k2.grant, k.grant);
                                    resolve_cong(old, new, k.grant);
                                    assert(key_resolve(new, k2.grant) == key_resolve(old, k.grant));
                                }
                                in_affected_same_key(r_new, k2.grant, k.grant);
                                in_affected_cong(r_old, r_new, k.grant);
                                assert(!in_affected(r_new, k2.grant));
                            },
                        }
                    },
                    Some(d_old) => {
                        let d = choose|d: Dependency|
                            r_new.dependency == Some(d) && same_effect_key(d.key, d_old.key)
                                && d.satisfied == d_old.satisfied;
                        assert(r_new.dependency == Some(d));
                        assert(same_instance(d.key.instance, new.instance));
                        assert(same_object(d.key.object, new.manifest.object));
                        assert(d.key.number != 0);
                        assert(d.key.number <= new.admissions);
                        resolve_same_key(new, d.key.grant, d_old.key.grant);
                        resolve_cong(old, new, d_old.key.grant);
                        assert(match key_resolve(new, d.key.grant) {
                            Some(g) => g.scope.allows(d.key.kind),
                            None => false,
                        });
                        in_affected_cong(r_old, r_new, d_old.key.grant);
                        in_affected_same_key(r_new, d.key.grant, d_old.key.grant);
                        assert(in_affected(r_new, d.key.grant));
                        // The slot and the copied obligation move together: an
                        // unchanged frame keeps whichever of the two arms held.
                        match new.retained {
                            None => {},
                            Some(kn) => {
                                match old.retained {
                                    None => { assert(false); },
                                    Some(k_old) => {
                                        assert(same_effect_key(kn, k_old));
                                        if !d.satisfied {
                                            assert(same_effect_key(k_old, d_old.key));
                                            assert(same_effect_key(kn, d.key));
                                        } else {
                                            assert(!same_effect_key(k_old, d_old.key));
                                            assert(!same_effect_key(kn, d.key));
                                            assert(!in_affected(r_old, k_old.grant));
                                            in_affected_cong(r_old, r_new, k_old.grant);
                                            in_affected_same_key(r_new, kn.grant, k_old.grant);
                                            assert(!in_affected(r_new, kn.grant));
                                        }
                                    },
                                }
                            },
                        }
                    },
                }
                // The one retained activity's key survives an unchanged frame.
                match new.retained {
                    None => {},
                    Some(kn) => {
                        match old.retained {
                            None => { assert(false); },
                            Some(k_old) => {
                                assert(same_effect_key(kn, k_old));
                                assert(retained_key_wf(old, k_old));
                                assert(same_instance(kn.instance, new.instance));
                                assert(same_object(kn.object, new.manifest.object));
                                assert(kn.number != 0);
                                assert(kn.number <= new.admissions);
                                resolve_same_key(new, kn.grant, k_old.grant);
                                resolve_cong(old, new, k_old.grant);
                                assert(key_resolve(new, k_old.grant)
                                    == key_resolve(old, k_old.grant));
                                assert(match key_resolve(new, kn.grant) {
                                    Some(g) => g.scope.allows(kn.kind),
                                    None => false,
                                });
                            },
                        }
                    },
                }
            }
        },
    }
    // Nothing moves, so the cut stays exact.
    same_record_option_keeps_cut(new.record, old.record);
    cut_ledger_kept(old, new);
}

/// A step that changes nothing keeps the invariant. `Poll` and the `Pending`
/// exit of the private finalizer have exactly this frame.
broadcast proof fn unchanged_preserves_inv(old: &Core, new: &Core)
    requires
        inv(old),
        #[trigger] unchanged(new, old),
    ensures inv(new)
{
    frame_preserves_inv(old, new);
}

/// A committed admission spends exactly one admission and touches nothing else,
/// so the invariant carries across it.
broadcast proof fn use_preserves_inv(
    old: &Core,
    new: &Core,
    ctx: DomainKey,
    h: Handle,
    effect: Effect,
    receipt: UseReceipt,
)
    requires
        inv(old),
        #[trigger] use_admitted(new, old, ctx, h, effect, receipt),
    ensures inv(new)
{
    frame_preserves_inv(old, new);
}

/// The field-level content of `same_record_option` on two known records.
proof fn same_record_parts(
    a: Option<RetirementRecord>,
    b: Option<RetirementRecord>,
    ra: RetirementRecord,
    rb: RetirementRecord,
)
    requires
        same_record_option(a, b),
        a == Some(ra),
        b == Some(rb),
    ensures
        same_instance(ra.instance, rb.instance),
        same_key(ra.target, rb.target),
        same_object(ra.object, rb.object),
        ra.revision == rb.revision,
        same_domain(ra.observer, rb.observer),
        ra.affected@ == rb.affected@,
        same_dependency_option(ra.dependency, rb.dependency),
{
}

/// The record's identity, target, object, revision, observer and affected set are
/// the same on both sides of any `DeliverDone` step: only the one obligation may
/// move.
proof fn record_fields_after_done(
    old: &Core,
    new: &Core,
    r_old: RetirementRecord,
    r_new: RetirementRecord,
    key: EffectKey,
)
    requires
        activity_ended(new, old, key),
        old.record == Some(r_old),
        new.record == Some(r_new),
    ensures
        same_instance(r_new.instance, r_old.instance),
        same_key(r_new.target, r_old.target),
        same_object(r_new.object, r_old.object),
        r_new.revision == r_old.revision,
        same_domain(r_new.observer, r_old.observer),
        r_new.affected@ == r_old.affected@,
{
    match r_old.dependency {
        None => {
            same_record_parts(old.record, new.record, r_old, r_new);
        },
        Some(d_old) => {
            if same_effect_key(d_old.key, key) && !d_old.satisfied {
                // The marking arm states the field equalities outright; it also
                // states that the new obligation is the satisfied same key.
                match r_new.dependency {
                    None => { assert(false); },
                    Some(nd) => {
                        assert(same_effect_key(nd.key, d_old.key));
                        assert(nd.satisfied);
                    },
                }
            } else {
                same_record_parts(old.record, new.record, r_old, r_new);
            }
        },
    }
}

/// `DeliverDone` always names the single retained activity, so a record it leaves
/// awaiting is a record whose obligation is already satisfied.
proof fn done_key_satisfies(old: &Core, r: RetirementRecord, key: EffectKey)
    requires
        inv(old),
        old.record == Some(r),
        done_matches(old, key),
    ensures
        match r.dependency {
            Some(d) => d.satisfied || same_effect_key(d.key, key),
            None => true,
        },
{
    assert(same_effect_key_option(old.retained, Some(key)));
    match r.dependency {
        None => {},
        Some(d) => {
            if !d.satisfied {
                // An awaiting record owns the retained slot, and that slot is
                // this delivery's own key.
                assert(in_affected(r, d.key.grant));
                match old.retained {
                    None => { assert(false); },
                    Some(k) => {
                        assert(same_effect_key(k, d.key));
                        assert(same_effect_key(k, key));
                        assert(same_effect_key(d.key, key));
                    },
                }
            }
        },
    }
}

/// The "record untouched" arm: the obligation is copied, so a record that was
/// not awaiting keeps its whole dependency contract once the slot clears.
proof fn done_dependency_kept(
    old: &Core,
    new: &Core,
    r_old: RetirementRecord,
    r_new: RetirementRecord,
)
    requires
        inv(old),
        old.record == Some(r_old),
        new.record == Some(r_new),
        !record_awaits(r_old),
        same_dependency_option(r_new.dependency, r_old.dependency),
        same_instance(new.instance, old.instance),
        new.manifest == old.manifest,
        new.slots@ == old.slots@,
        new.admissions == old.admissions,
        effect_key_is_none(new.retained),
        r_new.affected@ == r_old.affected@,
    ensures dependency_wf(new, r_new)
{
    assert(dependency_wf(old, r_old));
    match r_old.dependency {
        None => {
            assert(r_new.dependency == None);
        },
        Some(d_old) => {
            assert(d_old.satisfied);
            match r_new.dependency {
                None => { assert(false); },
                Some(d) => {
                    assert(same_effect_key(d.key, d_old.key));
                    assert(d.satisfied);
                    assert(same_instance(d.key.instance, new.instance));
                    assert(same_object(d.key.object, new.manifest.object));
                    assert(d.key.number != 0);
                    assert(d.key.number <= new.admissions);
                    resolve_same_key(new, d.key.grant, d_old.key.grant);
                    resolve_cong(old, new, d_old.key.grant);
                    assert(match key_resolve(new, d.key.grant) {
                        Some(g) => g.scope.allows(d.key.kind),
                        None => false,
                    });
                    in_affected_cong(r_old, r_new, d_old.key.grant);
                    in_affected_same_key(r_new, d.key.grant, d_old.key.grant);
                    assert(in_affected(r_new, d.key.grant));
                },
            }
        },
    }
}

/// The "obligation satisfied" arm: the same key moves to `Satisfied` and the
/// retained slot clears, which is exactly what `dependency_wf` asks for.
proof fn done_dependency_marked(
    old: &Core,
    new: &Core,
    r_old: RetirementRecord,
    r_new: RetirementRecord,
    d_old: Dependency,
    nd: Dependency,
)
    requires
        inv(old),
        old.record == Some(r_old),
        new.record == Some(r_new),
        r_old.dependency == Some(d_old),
        r_new.dependency == Some(nd),
        same_effect_key(nd.key, d_old.key),
        nd.satisfied,
        same_instance(new.instance, old.instance),
        new.manifest == old.manifest,
        new.slots@ == old.slots@,
        new.admissions == old.admissions,
        effect_key_is_none(new.retained),
        r_new.affected@ == r_old.affected@,
    ensures dependency_wf(new, r_new)
{
    assert(dependency_wf(old, r_old));
    assert(same_instance(nd.key.instance, new.instance));
    assert(same_object(nd.key.object, new.manifest.object));
    assert(nd.key.number != 0);
    assert(nd.key.number <= new.admissions);
    resolve_same_key(new, nd.key.grant, d_old.key.grant);
    resolve_cong(old, new, d_old.key.grant);
    assert(match key_resolve(new, nd.key.grant) {
        Some(g) => g.scope.allows(nd.key.kind),
        None => false,
    });
    in_affected_cong(r_old, r_new, d_old.key.grant);
    in_affected_same_key(r_new, nd.key.grant, d_old.key.grant);
    assert(in_affected(r_new, nd.key.grant));
}

/// Ending the one retained activity keeps the invariant: it changes no slot and
/// no counter, clears the retained key, and can only move the record's own
/// obligation from `Awaiting` to `Satisfied` under the same key.
broadcast proof fn done_preserves_inv(old: &Core, new: &Core, key: EffectKey)
    requires
        inv(old),
        done_matches(old, key),
        #[trigger] activity_ended(new, old, key),
    ensures inv(new)
{
    assert(same_instance(new.instance, old.instance));
    assert(new.manifest == old.manifest);
    assert(new.boot_id == old.boot_id);
    assert(new.slots@ == old.slots@);
    assert(new.next_serial == old.next_serial);
    assert(new.admissions == old.admissions);
    assert(new.delegation_used == old.delegation_used);
    assert(new.cut_revision == old.cut_revision);
    assert(effect_key_is_none(new.retained));
    unchanged_keeps_inventory(old, new);
    assert(base(new.manifest.root.id) == 0);
    assert(base(new.manifest.service.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.root.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.service.id) == SERVICE_CAPACITY as int);
    assert(new.next_serial != 0);

    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] placed_wf(new, i) by {
        assert(placed_wf(old, i));
        assert(slot_grant(new, i) == slot_grant(old, i));
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(new, i) by {
        assert(reserved_wf(old, i));
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] link_at(new, i) by {
        assert(link_at(old, i));
        match slot_grant(old, i) {
            None => {},
            Some(gi) => match gi.parent {
                None => {},
                Some(p) => match key_resolve(old, p) {
                    Some(pg) => {
                        resolve_cong(old, new, p);
                        assert(key_resolve(new, p) == Some(pg));
                    },
                    None => {},
                },
            },
        }
    }
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] live_at(new, i) by {
        assert(live_at(old, i));
        match slot_grant(old, i) {
            None => {},
            Some(gi) => match gi.parent {
                None => {},
                Some(p) => match key_resolve(old, p) {
                    Some(pg) => {
                        resolve_cong(old, new, p);
                        assert(key_resolve(new, p) == Some(pg));
                    },
                    None => {},
                },
            },
        }
    }
    assert forall|i: int, j: int|
        0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j implies
            #[trigger] serials_distinct_at(new, i, j) by {
        assert(serials_distinct_at(old, i, j));
        assert(slot_grant(new, i) == slot_grant(old, i));
        assert(slot_grant(new, j) == slot_grant(old, j));
    }
    assert(root_placed(new)) by {
        assert(root_placed(old));
        assert(grant_at(new, new.manifest.root.id, 0) == grant_at(old, old.manifest.root.id, 0));
    }

    match old.record {
        None => {
            assert(record_is_none(new.record));
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] unfenced_at(new, i) by {
                assert(unfenced_at(old, i));
                assert(slot_grant(new, i) == slot_grant(old, i));
            }
        },
        Some(r_old) => {
            assert(record_is_some(new.record));
            let r_new = choose|r: RetirementRecord| new.record == Some(r);
            assert(new.record == Some(r_new));
            record_fields_after_done(old, new, r_old, r_new, key);
            assert(same_instance(r_new.instance, new.instance));
            assert(same_object(r_new.object, new.manifest.object));
            assert(r_new.revision != 0);
            assert(r_new.revision <= new.cut_revision);
            assert(same_domain(r_new.observer, new.manifest.root)
                || same_domain(r_new.observer, new.manifest.service));
            assert(r_new.affected@ == r_old.affected@);
            assert(same_key(r_new.target, r_old.target));
            assert(in_affected(r_old, r_old.target));
            in_affected_cong(r_old, r_new, r_old.target);
            in_affected_same_key(r_new, r_old.target, r_new.target);
            assert(in_affected(r_new, r_new.target));
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] fenced_matches(new, r_new, i) by {
                assert(fenced_matches(old, r_old, i));
                match slot_grant(old, i) {
                    None => {},
                    Some(gi) => {
                        assert(grant_key(new, gi) == grant_key(old, gi));
                        in_affected_cong(r_old, r_new, grant_key(old, gi));
                    },
                }
            }
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] affected_wf(new, r_new, i) by {
                match r_old.affected[i] {
                    None => {},
                    Some(kk) => {
                        assert(affected_wf(old, r_old, i));
                        assert(resolves_fenced(old, kk));
                        resolve_cong(old, new, kk);
                        assert(resolves_fenced(new, kk));
                        assert(descendant_or_self(old, r_old.target, kk));
                        reach_same_key(old, r_old.target, r_new.target, kk, kk, kk.serial as nat);
                        assert(descendant_or_self(old, r_new.target, kk));
                        reach_same_slots(old, new, r_new.target, kk, kk.serial as nat);
                        assert(descendant_or_self(new, r_new.target, kk));
                    },
                }
            }
            // Which arm of the frame fired decides how the obligation moves.
            match r_old.dependency {
                None => {
                    same_record_parts(old.record, new.record, r_old, r_new);
                    done_dependency_kept(old, new, r_old, r_new);
                },
                Some(d_old) => {
                    if same_effect_key(d_old.key, key) && !d_old.satisfied {
                        match r_new.dependency {
                            None => { assert(false); },
                            Some(nd) => {
                                done_dependency_marked(old, new, r_old, r_new, d_old, nd);
                            },
                        }
                    } else {
                        assert(!record_awaits(r_old));
                        same_record_parts(old.record, new.record, r_old, r_new);
                        done_dependency_kept(old, new, r_old, r_new);
                    }
                },
            }
        },
    }
    // The step keeps the record's target and affected set and changes no slot.
    done_keeps_cut_ledger(old, new, key);
}

/// While a cut is outstanding its affected set is the target's exact lineage
/// snapshot: `BeginRevoke` writes the snapshot, and every later frame keeps the
/// record's own affected set and cannot grow the table below a fenced target (an
/// install needs an unfenced parent, and every lineage grant is fenced). So the
/// entry at a grant's own index decides whether the cut owns that grant.
spec fn cut_ledger(c: &Core) -> bool {
    match c.record {
        None => true,
        Some(r) => r.affected@ == lineage_snapshot(c, r.target),
    }
}

/// The part of a record a later frame must keep for `cut_ledger`: its target key
/// and its own affected set. `DeliverDone` keeps both while flipping its one
/// dependency flag, so this is weaker than `same_record_option`.
spec fn same_record_cut(a: Option<RetirementRecord>, b: Option<RetirementRecord>) -> bool {
    match a {
        None => match b {
            None => true,
            Some(_) => false,
        },
        Some(x) => match b {
            None => false,
            Some(y) => same_key(x.target, y.target) && x.affected@ == y.affected@,
        },
    }
}

/// A frame that leaves the table and the record's own target and affected set
/// unchanged keeps `cut_ledger`.
proof fn cut_ledger_kept(old: &Core, new: &Core)
    requires
        cut_ledger(old),
        same_instance(new.instance, old.instance),
        new.slots@ == old.slots@,
        same_record_cut(new.record, old.record),
    ensures cut_ledger(new)
{
    match new.record {
        None => {},
        Some(r_new) => {
            let r_old = choose|r: RetirementRecord| old.record == Some(r);
            assert(old.record == Some(r_old));
            assert(same_key(r_new.target, r_old.target));
            assert(cut_ledger(old));
            assert(r_old.affected@ == lineage_snapshot(old, r_old.target));
            assert(r_new.affected@ == lineage_snapshot(old, r_old.target));
            assert forall|i: int| 0 <= i < TOTAL_SLOTS implies
                lineage_key(new, r_new.target, i)
                    == lineage_key(old, r_old.target, i) by {
                match slot_grant(old, i) {
                    None => {},
                    Some(g) => {
                        assert(slot_grant(new, i) == Some(g));
                        assert(grant_key(new, g) == grant_key(old, g));
                        reach_same_key(old, r_old.target, r_new.target, grant_key(old, g),
                            grant_key(old, g), grant_key(old, g).serial as nat);
                        reach_slots_eq(old, new, r_new.target, grant_key(old, g),
                            grant_key(old, g).serial as nat);
                        assert(reach_serial(new, r_new.target, grant_key(old, g),
                            grant_key(old, g).serial as nat)
                            == reach_serial(old, r_old.target, grant_key(old, g),
                                grant_key(old, g).serial as nat));
                        assert(descendant_or_self(new, r_new.target, grant_key(old, g))
                            == descendant_or_self(old, r_old.target, grant_key(old, g)));
                    },
                }
            }
            assert(lineage_snapshot(new, r_new.target)
                =~= lineage_snapshot(old, r_old.target));
        },
    }
}

/// A full record equality implies the weaker cut relation: it keeps strictly
/// more of the record.
proof fn same_record_option_keeps_cut(a: Option<RetirementRecord>, b: Option<RetirementRecord>)
    requires same_record_option(a, b)
    ensures same_record_cut(a, b)
{
    match a {
        None => {},
        Some(x) => match b {
            None => { assert(false); },
            Some(y) => {},
        },
    }
}

/// A live grant has no fenced ancestor: `live_wf` makes the parent of an
/// unfenced grant resolve unfenced, so every step up the chain is unfenced and
/// the walk's anchor cannot be a fenced grant. It reads only the invariant's
/// core layer, so it applies to a frame's new state before that state is known
/// to keep the cut exact.
proof fn live_ancestors_live(c: &Core, anc: GrantKey, i: int, g: Grant, fuel: nat)
    requires
        inv_core(c),
        0 <= i < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        !g.fenced,
        reach_serial(c, anc, grant_key(c, g), fuel),
    ensures
        match key_resolve(c, anc) {
            Some(a) => !a.fenced,
            None => true,
        },
    decreases fuel
{
    assert(live_at(c, i));
    if same_key(grant_key(c, g), anc) {
        grant_key_resolves(c, i, g);
        assert(key_resolve(c, anc) == Some(g));
    } else {
        assert(fuel != 0);
        grant_key_resolves(c, i, g);
        assert(key_resolve(c, grant_key(c, g)) == Some(g));
        match g.parent {
            None => {
                // A parentless grant is the only place the walk can stop without
                // finding the anchor, and it is not the anchor here.
                assert(false);
            },
            Some(p) => {
                match key_resolve(c, p) {
                    None => { assert(false); },
                    Some(pg) => {
                        assert(!pg.fenced);
                        assert((p.serial as nat) < fuel);
                        resolved_grant_placed(c, p, pg);
                        resolved_key_is_exact(c, p, pg);
                        assert(same_key(p, grant_key(c, pg)));
                        let j = base(pg.holder.id) + (pg.local as int);
                        assert(slot_grant(c, j) == Some(pg));
                        reach_same_key(c, anc, anc, p, grant_key(c, pg), p.serial as nat);
                        live_ancestors_live(c, anc, j, pg, p.serial as nat);
                    },
                }
            },
        }
    }
}

/// An install adds one grant at an index that held nothing. Every key a lineage
/// walk can visit below the new grant's serial resolves the same way in both
/// states -- the new grant's own key is the only key that names the installed
/// index, and its serial is above every pre-existing one -- so the answer is
/// the same.
proof fn reach_install_agree(
    old: &Core,
    new: &Core,
    idx: int,
    gnew: Grant,
    anc: GrantKey,
    k: GrantKey,
    fuel: nat,
)
    requires
        only_slot_changed(old.slots@, new.slots@, idx),
        same_instance(new.instance, old.instance),
        old.slots[idx] == SlotEntry::Empty,
        new.slots[idx] == SlotEntry::Grant(gnew),
        (fuel as int) <= (k.serial as int),
        (k.serial as int) < (gnew.serial as int),
    ensures reach_serial(old, anc, k, fuel) == reach_serial(new, anc, k, fuel)
    decreases fuel
{
    if same_key(k, anc) {
        assert(reach_serial(old, anc, k, fuel));
        assert(reach_serial(new, anc, k, fuel));
    } else if fuel == 0 {
        assert(!reach_serial(old, anc, k, fuel));
        assert(!reach_serial(new, anc, k, fuel));
    } else {
        let li = base(k.domain.id) + (k.local as int);
        // The one key that can name the installed index is the new grant's own,
        // and no key visited here has its serial.
        assert(key_resolve(old, k) == key_resolve(new, k)) by {
            if 0 <= li < TOTAL_SLOTS {
                if li == idx {
                    assert(old.slots[li] == SlotEntry::Empty);
                    assert(new.slots[li] == SlotEntry::Grant(gnew));
                    assert(grant_at(old, k.domain.id, k.local) == None);
                    assert(match grant_at(new, k.domain.id, k.local) {
                        None => true,
                        Some(g2) => !(g2.serial == k.serial),
                    });
                } else {
                    assert(old.slots@[li] == new.slots@[li]);
                    assert(grant_at(old, k.domain.id, k.local)
                        == grant_at(new, k.domain.id, k.local));
                }
            } else {
                assert(grant_at(old, k.domain.id, k.local) == None);
                assert(grant_at(new, k.domain.id, k.local) == None);
            }
        }
        match key_resolve(old, k) {
            None => {
                assert(!reach_serial(old, anc, k, fuel));
                assert(!reach_serial(new, anc, k, fuel));
            },
            Some(g) => {
                assert(key_resolve(new, k) == Some(g));
                match g.parent {
                    None => {
                        assert(!reach_serial(old, anc, k, fuel));
                        assert(!reach_serial(new, anc, k, fuel));
                    },
                    Some(p) => {
                        if (p.serial as nat) < fuel {
                            assert((p.serial as nat) <= (k.serial as nat));
                            assert((p.serial as int) < (gnew.serial as int));
                            reach_install_agree(old, new, idx, gnew, anc, p, p.serial as nat);
                        } else {
                            assert(!reach_serial(old, anc, k, fuel));
                            assert(!reach_serial(new, anc, k, fuel));
                        }
                    },
                }
            },
        }
    }
}

/// An install beneath an outstanding cut keeps the cut exact. The record's
/// target is a fenced grant at its own index, the new child hangs from a live
/// parent and so cannot descend from that target, and every other grant keeps
/// both its place and its lineage answer: the affected set is still exactly the
/// target's current lineage snapshot.
proof fn install_keeps_cut_ledger(
    old: &Core,
    new: &Core,
    idx: int,
    g: Grant,
    r_old: RetirementRecord,
)
    requires
        inv(old),
        inv_core(new),
        installs_child(old, new, idx, g),
        child_link_ok(old, g),
        !g.fenced,
        old.record == Some(r_old),
    ensures cut_ledger(new)
{
    assert(inv_core(old));
    assert(cut_ledger(old));
    assert(same_instance(new.instance, old.instance));
    assert(old.slots[idx] == SlotEntry::Empty);
    assert(new.slots[idx] == SlotEntry::Grant(g));
    assert(0 <= idx < TOTAL_SLOTS);
    assert(same_record_option(new.record, old.record));
    let r_new = choose|r: RetirementRecord|
        new.record == Some(r) && same_record_option(new.record, old.record);
    assert(new.record == Some(r_new));
    assert(same_key(r_new.target, r_old.target));
    assert(r_new.affected@ == r_old.affected@);

    // The record's target is a fenced grant placed at its own index, and that
    // index is not the installed one.
    assert(ledger_wf(old));
    assert(in_affected(r_old, r_old.target));
    assert forall|j: int| 0 <= j < TOTAL_SLOTS implies #[trigger] affected_wf(old, r_old, j) by {
        assert(ledger_wf(old));
    }
    let j0 = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r_old, j, r_old.target);
    assert(0 <= j0 < TOTAL_SLOTS);
    assert(affected_has(r_old, j0, r_old.target));
    assert(affected_wf(old, r_old, j0));
    match r_old.affected[j0] {
        None => { assert(false); },
        Some(kj) => {
            assert(same_key(kj, r_old.target));
            match key_resolve(old, kj) {
                None => { assert(false); },
                Some(tg) => {
                    assert(tg.fenced);
                    resolve_same_key(old, kj, r_old.target);
                    assert(key_resolve(old, r_old.target) == Some(tg));
                    // The target sits at its own index, which the install left
                    // alone, so it resolves the same way afterwards.
                    resolve_unchanged(old, new, idx, r_old.target);
                    assert(key_resolve(new, r_old.target) == Some(tg));
                    resolve_same_key(new, r_new.target, r_old.target);
                    assert(key_resolve(new, r_new.target) == Some(tg));

                    // The new child is live, so it cannot descend from the
                    // fenced target.
                    if descendant_or_self(new, r_new.target, grant_key(new, g)) {
                        reach_same_key(new, r_new.target, r_old.target, grant_key(new, g),
                            grant_key(new, g), grant_key(new, g).serial as nat);
                        assert(descendant_or_self(new, r_old.target, grant_key(new, g)));
                        live_ancestors_live(new, r_old.target, idx, g,
                            grant_key(new, g).serial as nat);
                        assert(false);
                    }
                    assert(!descendant_or_self(new, r_new.target, grant_key(new, g)));

                    // Every other entry keeps its lineage answer.
                    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies
                        lineage_key(new, r_new.target, i) == lineage_key(old, r_old.target, i) by {
                        if i == idx {
                            assert(slot_grant(old, i) == None);
                            assert(slot_grant(new, i) == Some(g));
                            assert(lineage_key(old, r_old.target, i) == None);
                            assert(lineage_key(new, r_new.target, i) == None);
                        } else {
                            match slot_grant(old, i) {
                                None => {
                                    assert(slot_grant(new, i) == None);
                                    assert(lineage_key(old, r_old.target, i) == None);
                                    assert(lineage_key(new, r_new.target, i) == None);
                                },
                                Some(gi) => {
                                    assert(slot_grant(new, i) == Some(gi));
                                    assert(grant_key(new, gi) == grant_key(old, gi));
                                    assert(placed_wf(old, i));
                                    assert((gi.serial as int) < (g.serial as int));
                                    reach_install_agree(old, new, idx, g, r_old.target,
                                        grant_key(old, gi), gi.serial as nat);
                                    reach_same_key(new, r_new.target, r_old.target,
                                        grant_key(new, gi), grant_key(new, gi),
                                        grant_key(new, gi).serial as nat);
                                    assert(descendant_or_self(new, r_new.target, grant_key(new, gi))
                                        == descendant_or_self(old, r_old.target, grant_key(old, gi)));
                                    assert(lineage_key(new, r_new.target, i)
                                        == lineage_key(old, r_old.target, i));
                                },
                            }
                        }
                    }
                    assert(lineage_snapshot(new, r_new.target)
                        =~= lineage_snapshot(old, r_old.target));
                    assert(cut_ledger(new));
                },
            }
        },
    }
}

/// Ending the one retained activity keeps the cut exact: its frame either keeps
/// the whole record or flips only the dependency flag, leaving the target and
/// the affected set alone.
proof fn done_keeps_cut_ledger(old: &Core, new: &Core, key: EffectKey)
    requires
        cut_ledger(old),
        activity_ended(new, old, key),
    ensures cut_ledger(new)
{
    match new.record {
        None => {},
        Some(r_new) => {
            let r_old = choose|r: RetirementRecord| old.record == Some(r);
            assert(old.record == Some(r_old));
            match r_old.dependency {
                None => {
                    same_record_option_keeps_cut(new.record, old.record);
                    cut_ledger_kept(old, new);
                },
                Some(d) => {
                    if same_effect_key(d.key, key) && !d.satisfied {
                        assert(same_key(r_new.target, r_old.target));
                        assert(r_new.affected@ == r_old.affected@);
                        cut_ledger_kept(old, new);
                    } else {
                        same_record_option_keeps_cut(new.record, old.record);
                        cut_ledger_kept(old, new);
                    }
                },
            }
        },
    }
}

/// A grant the completion leaves in place was not fenced: under `cut_ledger` a
/// fenced grant's own key sits at its own index, so the clear removes it.
proof fn clear_survivor_unfenced(
    old: &Core,
    new: &Core,
    r_old: RetirementRecord,
    i: int,
    g0: Grant,
)
    requires
        inv(old),
        cut_ledger(old),
        old.record == Some(r_old),
        new.slots@ == cleared_table(old, r_old.affected@),
        0 <= i < TOTAL_SLOTS,
        slot_grant(old, i) == Some(g0),
        slot_grant(new, i) == Some(g0),
    ensures !g0.fenced
{
    affected_at_own_index(old, r_old, g0, i);
    assert(!(match r_old.affected[i] {
        Some(k) => same_key(k, grant_key(old, g0)),
        None => false,
    }));
    assert(!in_affected(r_old, grant_key(old, g0)));
    assert(fenced_matches(old, r_old, i));
    assert(g0.fenced == in_affected(r_old, grant_key(old, g0)));
}

/// A key outside the record's affected set keeps its resolution across the
/// completion: the grant it names sits at its own index, which the clear keeps.
proof fn clear_resolve_kept(
    old: &Core,
    new: &Core,
    r_old: RetirementRecord,
    k: GrantKey,
    g: Grant,
)
    requires
        inv(old),
        cut_ledger(old),
        old.record == Some(r_old),
        new.slots@ == cleared_table(old, r_old.affected@),
        same_instance(new.instance, old.instance),
        key_resolve(old, k) == Some(g),
        !in_affected(r_old, k),
    ensures key_resolve(new, k) == Some(g)
{
    resolved_key_is_exact(old, k, g);
    assert(same_key(k, grant_key(old, g)));
    resolved_grant_placed(old, k, g);
    let gi = base(g.holder.id) + (g.local as int);
    assert(slot_grant(old, gi) == Some(g));
    affected_at_own_index(old, r_old, g, gi);
    assert(!(match r_old.affected[gi] {
        Some(kk) => same_key(kk, grant_key(old, g)),
        None => false,
    }));
    clear_entry_facts(old, new, r_old.affected@, gi);
    assert(slot_grant(new, gi) == Some(g));
    assert(same_instance(k.instance, new.instance));
    assert((k.local as int) < domain_capacity(k.domain.id));
    assert(base(k.domain.id) == base(g.holder.id));
    assert(base(k.domain.id) + (k.local as int) == gi);
    slot_index_bounds(k.domain.id, k.local);
    grant_at_slot_grant(new, k.domain.id, k.local);
    assert(grant_at(new, k.domain.id, k.local) == Some(g));
    assert(g.serial == k.serial);
    assert(same_domain(k.domain, g.holder));
    assert(key_resolve(new, k) == Some(g));
}

/// A surviving grant's parent survives too, resolving to the same grant: the
/// survivor is unfenced, so `live_wf` makes its parent live, and a live grant is
/// outside the cut.
proof fn clear_parent_survives(
    old: &Core,
    new: &Core,
    r_old: RetirementRecord,
    i: int,
    g0: Grant,
    p: GrantKey,
    pg: Grant,
)
    requires
        inv(old),
        cut_ledger(old),
        old.record == Some(r_old),
        new.slots@ == cleared_table(old, r_old.affected@),
        same_instance(new.instance, old.instance),
        0 <= i < TOTAL_SLOTS,
        slot_grant(old, i) == Some(g0),
        slot_grant(new, i) == Some(g0),
        g0.parent == Some(p),
        key_resolve(old, p) == Some(pg),
    ensures
        key_resolve(new, p) == Some(pg),
        !pg.fenced,
{
    clear_survivor_unfenced(old, new, r_old, i, g0);
    assert(!g0.fenced);
    // A live grant keeps its whole ancestor chain live: the survivor is
    // unfenced, so `live_wf` makes the grant its parent link names live too.
    assert(live_at(old, i));
    assert(!pg.fenced);
    resolved_key_is_exact(old, p, pg);
    assert(same_key(p, grant_key(old, pg)));
    resolved_grant_placed(old, p, pg);
    let pi = base(pg.holder.id) + (pg.local as int);
    assert(slot_grant(old, pi) == Some(pg));
    assert(fenced_matches(old, r_old, pi));
    assert(pg.fenced == in_affected(r_old, grant_key(old, pg)));
    assert(!in_affected(r_old, grant_key(old, pg)));
    in_affected_same_key(r_old, p, grant_key(old, pg));
    assert(!in_affected(r_old, p));
    clear_resolve_kept(old, new, r_old, p, pg);
}

/// A cut only adds fence bits, so the manifest stays valid and every service
/// grant keeps its permit bound.
proof fn cut_keeps_inventory(old: &Core, new: &Core, affected: Seq<Option<GrantKey>>)
    requires
        same_instance(new.instance, old.instance),
        new.manifest == old.manifest,
        new.slots@ == cut_table(old, affected),
        inv(old),
    ensures
        manifest_valid(&new.manifest),
        forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] service_bounded(new, i),
{
    assert(manifest_valid(&new.manifest));
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] service_bounded(new, i) by {
        assert(service_bounded(old, i));
        cut_entry(old, new, affected, i);
        match slot_grant(old, i) {
            None => {},
            Some(g) => match slot_grant(new, i) {
                None => {},
                Some(g2) => {
                    assert(same_incarnation(g2, g));
                    assert(same_domain(g2.holder, new.manifest.service)
                        == same_domain(g.holder, old.manifest.service));
                    assert(g2.local == g.local);
                    assert(g2.rights == g.rights);
                    assert(g2.scope == g.scope);
                    assert(g2.parent == g.parent);
                },
            },
        }
    }
}

/// A clear only removes entries, so the manifest stays valid and every survivor
/// keeps its service bound.
proof fn clear_keeps_inventory(
    old: &Core,
    new: &Core,
    r_old: RetirementRecord,
)
    requires
        inv(old),
        old.record == Some(r_old),
        new.manifest == old.manifest,
        new.slots@ == cleared_table(old, r_old.affected@),
    ensures
        manifest_valid(&new.manifest),
        forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] service_bounded(new, i),
{
    assert(manifest_valid(&new.manifest));
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] service_bounded(new, i) by {
        assert(service_bounded(old, i));
        clear_entry_facts(old, new, r_old.affected@, i);
        match slot_grant(old, i) {
            None => {},
            Some(g0) => match slot_grant(new, i) {
                None => {},
                Some(g) => {
                    assert(g == g0);
                    assert(same_domain(g.holder, new.manifest.service)
                        == same_domain(g0.holder, old.manifest.service));
                },
            },
        }
    }
}

/// The bootstrap root's exact key: instance, root domain, local `0` and the
/// first serial. Every placed grant descends from it.
spec fn root_key(c: &Core) -> GrantKey {
    GrantKey {
        instance: c.instance,
        domain: c.manifest.root,
        local: 0,
        serial: FIRST_ROOT_SERIAL,
    }
}

/// Every placed grant is the bootstrap root itself or one of its exact
/// descendants: `link_at` makes every parent chain strictly descend in serial,
/// and the only parentless grant is the root in its own slot. So nothing can
/// exist beside the root's lineage, and a cut that owns the root owns the table.
proof fn placed_descends_from_root(c: &Core, i: int, g: Grant, fuel: nat)
    requires
        inv(c),
        0 <= i < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        (g.serial as nat) <= fuel,
    ensures descendant_or_self(c, root_key(c), grant_key(c, g))
    decreases fuel
{
    assert(link_at(c, i));
    match g.parent {
        None => {
            assert(i == base(c.manifest.root.id));
            assert(base(c.manifest.root.id) == 0);
            assert(placed_wf(c, i));
            assert(same_domain(g.holder, c.manifest.root));
            assert(base(g.holder.id) == base(c.manifest.root.id));
            assert(base(g.holder.id) + (g.local as int) == i);
            assert(g.local == 0);
            assert(same_instance(grant_key(c, g).instance, root_key(c).instance));
            assert(same_domain(grant_key(c, g).domain, root_key(c).domain));
            assert(grant_key(c, g).local == root_key(c).local);
            assert(grant_key(c, g).serial == root_key(c).serial);
            assert(same_key(grant_key(c, g), root_key(c)));
            assert(reach_serial(c, root_key(c), grant_key(c, g), g.serial as nat));
        },
        Some(p) => {
            match key_resolve(c, p) {
                None => { assert(false); },
                Some(pg) => {
                    assert(p.serial < g.serial);
                    resolved_grant_placed(c, p, pg);
                    let j = base(pg.holder.id) + (pg.local as int);
                    assert(slot_grant(c, j) == Some(pg));
                    assert((pg.serial as nat) <= (p.serial as nat));
                    assert((p.serial as nat) < (g.serial as nat));
                    assert((p.serial as nat) < fuel);
                    placed_descends_from_root(c, j, pg, p.serial as nat);
                    resolved_key_is_exact(c, p, pg);
                    assert(same_key(p, grant_key(c, pg)));
                    reach_same_key(c, root_key(c), root_key(c), grant_key(c, pg), p, p.serial as nat);
                    assert(reach_serial(c, root_key(c), p, p.serial as nat));
                    assert(placed_wf(c, i));
                    assert(g.serial != 0);
                    assert(p.serial < g.serial);
                    grant_key_resolves(c, i, g);
                    assert(reach_serial(c, root_key(c), grant_key(c, g), g.serial as nat));
                },
            }
        },
    }
}

/// If the cut owns the root's own key, then its target *is* the root -- a
/// parentless key has no proper ancestor -- and every placed grant is in the
/// affected set.
proof fn root_cut_owns_place(old: &Core, r_old: RetirementRecord, g0: Grant, i: int, g: Grant)
    requires
        inv(old),
        cut_ledger(old),
        old.record == Some(r_old),
        slot_grant(old, 0) == Some(g0),
        in_affected(r_old, grant_key(old, g0)),
        0 <= i < TOTAL_SLOTS,
        slot_grant(old, i) == Some(g),
    ensures in_affected(r_old, grant_key(old, g))
{
    assert(ledger_wf(old));
    assert forall|j: int| 0 <= j < TOTAL_SLOTS implies #[trigger] affected_wf(old, r_old, j) by {
        assert(ledger_wf(old));
    }
    assert(root_placed(old));
    assert(grant_key(old, g0) == root_key(old));
    affected_is_lineage(old, r_old, grant_key(old, g0));
    assert(descendant_or_self(old, r_old.target, root_key(old)));
    if !same_key(r_old.target, root_key(old)) {
        // The root is the target's descendant-or-self, and it sits at the very
        // first serial with no parent, so a walk may not climb past it into the
        // target: the only way for the root to be in the target's lineage is for
        // the target to *be* the root.
        assert(descendant_or_self(old, r_old.target, root_key(old)));
        grant_key_resolves(old, 0, g0);
        assert(key_resolve(old, root_key(old)) == Some(g0));
        assert(g0.parent == None);
        assert(root_key(old).serial == FIRST_ROOT_SERIAL);
        assert(FIRST_ROOT_SERIAL == 1);
        assert(reach_serial(old, r_old.target, root_key(old), 1));
        assert(false);
    }
    assert(same_key(r_old.target, root_key(old)));
    placed_descends_from_root(old, i, g, g.serial as nat);
    assert(descendant_or_self(old, root_key(old), grant_key(old, g)));
    reach_same_key(old, r_old.target, root_key(old), grant_key(old, g), grant_key(old, g),
        grant_key(old, g).serial as nat);
    assert(descendant_or_self(old, r_old.target, grant_key(old, g)));
    lineage_is_affected(old, r_old, g, i);
}

/// A completed finalization keeps the invariant: the record is consumed and
/// exactly the fenced grants go, so every surviving entry keeps its grant, its
/// parent link and its place, and the one retained activity's grant survives
/// because the record could not own it.
broadcast proof fn finalize_preserves_inv(
    old: &Core,
    new: &Core,
    ticket: Ticket,
    completion: Completion,
)
    requires
        inv(old),
        cut_ledger(old),
        #[trigger] finalize_observed(new, old, ticket, completion),
    ensures inv(new)
{
    assert(new.boot_id == BOOT_ID);
    let r_old = choose|r: RetirementRecord| old.record == Some(r);
    assert(old.record == Some(r_old));
    assert(same_instance(new.instance, old.instance));
    assert(new.manifest == old.manifest);
    assert(new.next_serial == old.next_serial);
    assert(new.admissions == old.admissions);
    assert(new.delegation_used == old.delegation_used);
    assert(new.cut_revision == old.cut_revision);
    assert(same_effect_key_option(new.retained, old.retained));
    assert(base(new.manifest.root.id) == 0);
    assert(base(new.manifest.service.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.root.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.service.id) == SERVICE_CAPACITY as int);
    assert(new.next_serial != 0);

    if record_awaits(r_old) {
        // Still awaiting: the observation changes nothing.
        assert(unchanged(new, old));
        unchanged_preserves_inv(old, new);
    } else {
        assert(record_is_none(new.record));
        assert(new.slots@ == cleared_table(old, r_old.affected@));
        assert(r_old.affected@ == lineage_snapshot(old, r_old.target));
        clear_keeps_inventory(old, new, r_old);

        assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] placed_wf(new, i) by {
            assert(placed_wf(old, i));
            clear_entry_facts(old, new, r_old.affected@, i);
            match slot_grant(old, i) {
                None => {},
                Some(g0) => match slot_grant(new, i) {
                    None => {},
                    Some(g) => {
                        assert(g == g0);
                        assert(slot_grant(new, i) == Some(g0));
                    },
                },
            }
        }
        assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(new, i) by {
            assert(reserved_wf(old, i));
            clear_entry_facts(old, new, r_old.affected@, i);
            assert(slot_is_reserved(new, i) == slot_is_reserved(old, i));
            if i == base(new.manifest.service.id) + SERVICE_RESERVED_LOCAL {
                assert(i == base(old.manifest.service.id) + SERVICE_RESERVED_LOCAL);
                assert(slot_is_reserved(old, i));
            } else {
                assert(!slot_is_reserved(old, i));
            }
        }
        assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] link_at(new, i) by {
            assert(link_at(old, i));
            clear_entry_facts(old, new, r_old.affected@, i);
            match slot_grant(old, i) {
                None => {},
                Some(g0) => match slot_grant(new, i) {
                    None => {},
                    Some(g) => {
                        assert(g == g0);
                        assert(slot_grant(new, i) == Some(g0));
                        match g0.parent {
                            None => {},
                            Some(p) => match key_resolve(old, p) {
                                None => {},
                                Some(pg) => {
                                    clear_parent_survives(old, new, r_old, i, g0, p, pg);
                                },
                            },
                        }
                    },
                },
            }
        }
        assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] live_at(new, i) by {
            assert(live_at(old, i));
            clear_entry_facts(old, new, r_old.affected@, i);
            match slot_grant(old, i) {
                None => {},
                Some(g0) => match slot_grant(new, i) {
                    None => {},
                    Some(g) => {
                        assert(g == g0);
                        assert(slot_grant(new, i) == Some(g0));
                        if !g0.fenced {
                            match g0.parent {
                                None => {},
                                Some(p) => match key_resolve(old, p) {
                                    None => {},
                                    Some(pg) => {
                                        clear_parent_survives(old, new, r_old, i, g0, p, pg);
                                    },
                                },
                            }
                        }
                    },
                },
            }
        }
        assert forall|i: int, j: int|
            0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j implies
                #[trigger] serials_distinct_at(new, i, j) by {
            assert(serials_distinct_at(old, i, j));
            clear_entry_facts(old, new, r_old.affected@, i);
            clear_entry_facts(old, new, r_old.affected@, j);
            match slot_grant(old, i) {
                None => {},
                Some(g0) => match slot_grant(new, i) {
                    None => {},
                    Some(g) => {
                        assert(g == g0);
                        match slot_grant(old, j) {
                            None => {},
                            Some(h0) => match slot_grant(new, j) {
                                None => {},
                                Some(h) => {
                                    assert(h == h0);
                                    assert(g0.serial != h0.serial);
                                },
                            },
                        }
                    },
                },
            }
        }
        assert(root_placed(new)) by {
            assert(root_placed(old));
            assert(base(new.manifest.root.id) == 0);
            assert(grant_at(new, new.manifest.root.id, 0)
                == slot_grant(new, 0));
            assert(grant_at(old, old.manifest.root.id, 0)
                == slot_grant(old, 0));
            clear_entry_facts(old, new, r_old.affected@, 0);
            match slot_grant(old, 0) {
                None => {
                    // The old state had no grants at all, and a clear only removes.
                    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies !slot_is_grant(new, i) by {
                        assert(root_placed(old));
                        assert(!slot_is_grant(old, i));
                        assert(slot_grant(old, i) == None);
                        clear_entry_facts(old, new, r_old.affected@, i);
                    }
                    assert(effect_key_is_none(new.retained));
                },
                Some(g0) => match slot_grant(new, 0) {
                    None => {
                        // The cut owns the root's slot, hence the root's own key,
                        // so its target is the root and every placed grant is in
                        // the affected set: the table drains completely.
                        assert(affected_has(r_old, 0, grant_key(old, g0)));
                        assert(in_affected(r_old, grant_key(old, g0)));
                        assert forall|i: int| 0 <= i < TOTAL_SLOTS implies !slot_is_grant(new, i) by {
                            clear_entry_facts(old, new, r_old.affected@, i);
                            match slot_grant(old, i) {
                                None => {},
                                Some(g) => {
                                    root_cut_owns_place(old, r_old, g0, i, g);
                                    assert(in_affected(r_old, grant_key(old, g)));
                                    affected_at_own_index(old, r_old, g, i);
                                    match slot_grant(new, i) {
                                        None => {},
                                        Some(g2) => {
                                            assert(g2 == g);
                                            assert(!in_affected(r_old, grant_key(old, g)));
                                            assert(false);
                                        },
                                    }
                                },
                            }
                        }
                        // The one retained activity always names a placed grant,
                        // so the drained cut owns its key too, and no arm of the
                        // dependency relation can hold it open.
                        assert(effect_key_is_none(new.retained)) by {
                            match new.retained {
                                None => {},
                                Some(kn) => {
                                    assert(same_effect_key_option(new.retained, old.retained));
                                    match old.retained {
                                        None => {},
                                        Some(k_old) => {
                                            assert(same_effect_key(kn, k_old));
                                            assert(retained_key_wf(old, k_old));
                                            assert(dependency_wf(old, r_old));
                                            match key_resolve(old, k_old.grant) {
                                                None => { assert(false); },
                                                Some(gk) => {
                                                    resolved_grant_placed(old, k_old.grant, gk);
                                                    let gi = base(gk.holder.id) + (gk.local as int);
                                                    assert(0 <= gi < TOTAL_SLOTS);
                                                    assert(slot_grant(old, gi) == Some(gk));
                                                    root_cut_owns_place(old, r_old, g0, gi, gk);
                                                    resolved_key_is_exact(old, k_old.grant, gk);
                                                    assert(same_key(k_old.grant, grant_key(old, gk)));
                                                    in_affected_same_key(r_old, k_old.grant, grant_key(old, gk));
                                                    assert(in_affected(r_old, k_old.grant));
                                                    match r_old.dependency {
                                                        None => {
                                                            assert(!in_affected(r_old, k_old.grant));
                                                            assert(false);
                                                        },
                                                        Some(d) => {
                                                            if d.satisfied {
                                                                assert(!same_effect_key(k_old, d.key));
                                                                assert(!in_affected(r_old, k_old.grant)
                                                                    || same_effect_key(k_old, d.key));
                                                                assert(same_effect_key(k_old, d.key));
                                                                assert(false);
                                                            } else {
                                                                assert(record_awaits(r_old));
                                                                assert(false);
                                                            }
                                                        },
                                                    }
                                                },
                                            }
                                        },
                                    }
                                },
                            }
                        }
                    },
                    Some(g) => {
                        assert(g == g0);
                    },
                },
            }
        }

        // With no record nothing is fenced and the one retained activity's grant
        // survived the completion.
        assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] unfenced_at(new, i) by {
            clear_entry_facts(old, new, r_old.affected@, i);
            match slot_grant(old, i) {
                None => {},
                Some(g0) => match slot_grant(new, i) {
                    None => {},
                    Some(g) => {
                        assert(g == g0);
                        assert(slot_grant(new, i) == Some(g0));
                        clear_survivor_unfenced(old, new, r_old, i, g0);
                    },
                },
            }
        }
        match new.retained {
            None => {},
            Some(kn) => {
                match old.retained {
                    None => { assert(false); },
                    Some(k_old) => {
                        assert(same_effect_key(kn, k_old));
                        assert(retained_key_wf(old, k_old));
                        // A satisfied record cannot own the retained key, so the
                        // completion keeps that key's grant.
                        assert(dependency_wf(old, r_old));
                        assert(same_instance(kn.instance, new.instance));
                        assert(same_object(kn.object, new.manifest.object));
                        assert(kn.number != 0);
                        assert(kn.number <= new.admissions);
                        assert(kn.kind == k_old.kind);
                        assert(!in_affected(r_old, k_old.grant));
                        assert(same_key(kn.grant, k_old.grant));
                        in_affected_same_key(r_old, kn.grant, k_old.grant);
                        assert(!in_affected(r_old, k_old.grant));
                        match key_resolve(old, k_old.grant) {
                            None => { assert(false); },
                            Some(gk) => {
                                clear_resolve_kept(old, new, r_old, k_old.grant, gk);
                                assert(key_resolve(new, k_old.grant) == Some(gk));
                                resolve_same_key(new, kn.grant, k_old.grant);
                                assert(key_resolve(new, kn.grant) == Some(gk));
                                assert(gk.scope.allows(k_old.kind));
                                assert(gk.scope.allows(kn.kind));
                            },
                        }
                    },
                }
            },
        }
        // The record is consumed and the fenced grants are gone, so no cut is
        // outstanding and the cut invariant is vacuous.
        assert(cut_ledger(new));
    }
}

// ---------------------------------------------------------------------------
// The cut preserves the invariant
// ---------------------------------------------------------------------------

/// The part of `revoke_started` every cut obligation reads: the scalars, the one
/// written record, and the exact snapshot/table pair. `BeginRevoke` commits only
/// from a recordless state, so the cut is the sole ledger writer of the step.
spec fn revoke_frame(new: &Core, old: &Core, r: RetirementRecord) -> bool {
    &&& same_instance(new.instance, old.instance)
    &&& new.manifest == old.manifest
    &&& new.boot_id == old.boot_id
    &&& new.next_serial == old.next_serial
    &&& new.admissions == old.admissions
    &&& new.delegation_used == old.delegation_used
    &&& new.cut_revision == old.cut_revision + 1
    &&& record_is_none(old.record)
    &&& new.record == Some(r)
    // The record's own target still occupies its slot in the state the cut is
    // taken in: `BeginRevoke` admits only a checked, placed target, and no frame
    // can drop an entry while the record exists. A vacant root slot therefore
    // contradicts any live record.
    &&& match grant_at(old, r.target.domain.id, r.target.local) {
        Some(_) => true,
        None => false,
    }
    &&& r.affected@ == lineage_snapshot(old, r.target)
    &&& new.slots@ == cut_table(old, r.affected@)
}

/// A key that resolves after a cut resolved before it, to the same incarnation:
/// a cut only ever adds a fence bit, and no key names a fence.
proof fn reach_cut_rev(
    old: &Core,
    new: &Core,
    affected: Seq<Option<GrantKey>>,
    a1: GrantKey,
    a2: GrantKey,
    k: GrantKey,
    fuel: nat,
)
    requires
        new.slots@ == cut_table(old, affected),
        same_instance(new.instance, old.instance),
        same_key(a1, a2),
        reach_serial(new, a2, k, fuel),
    ensures reach_serial(old, a1, k, fuel)
    decreases fuel
{
    if same_key(k, a2) {
        assert(same_key(k, a1));
        assert(reach_serial(old, a1, k, fuel));
    } else if fuel == 0 {
        assert(false);
    } else {
        assert(!same_key(k, a1));
        match key_resolve(new, k) {
            Some(g2) => {
                cut_resolve(old, new, affected, k);
                match key_resolve(old, k) {
                    Some(g) => {
                        assert(same_incarnation(g2, g));
                        assert(g2.parent == g.parent);
                        match g.parent {
                            Some(p) => {
                                if (p.serial as nat) < fuel {
                                    assert(g2.serial == g.serial);
                                    assert((p.serial as nat) < fuel);
                                    reach_cut_rev(old, new, affected, a1, a2, p, p.serial as nat);
                                    assert(reach_serial(old, a1, k, fuel));
                                } else {
                                    assert(false);
                                }
                            },
                            None => { assert(false); },
                        }
                    },
                    None => { assert(false); },
                }
            },
            None => { assert(false); },
        }
    }
}

/// A cut does not move any key into or out of the lineage: it keeps every entry's
/// identity and the walk follows identity alone, so the snapshot the record holds
/// is still the target's exact lineage in the cut state.
proof fn snapshot_after_cut(old: &Core, new: &Core, r: RetirementRecord)
    requires
        same_instance(new.instance, old.instance),
        new.slots@ == cut_table(old, r.affected@),
        r.affected@ == lineage_snapshot(old, r.target),
    ensures r.affected@ == lineage_snapshot(new, r.target)
{
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies
        lineage_key(new, r.target, i) == lineage_key(old, r.target, i) by {
        match slot_grant(old, i) {
            None => {
                cut_entry(old, new, r.affected@, i);
                assert(slot_grant(new, i) == None);
            },
            Some(g) => {
                cut_entry(old, new, r.affected@, i);
                match slot_grant(new, i) {
                    None => { assert(false); },
                    Some(g2) => {
                        assert(same_incarnation(g2, g));
                        assert(grant_key(new, g2) == grant_key(old, g));
                        if descendant_or_self(old, r.target, grant_key(old, g)) {
                            // The same walk happens in the cut table.
                            reach_cut(old, new, r.affected@, r.target, r.target,
                                grant_key(old, g), grant_key(old, g).serial as nat);
                            assert(descendant_or_self(new, r.target, grant_key(new, g2)));
                            assert(lineage_key(new, r.target, i) == Some(grant_key(new, g2)));
                        } else {
                            // And a walk that only the cut table allowed would have
                            // appeared in the old table too.
                            if descendant_or_self(new, r.target, grant_key(new, g2)) {
                                reach_cut_rev(old, new, r.affected@, r.target, r.target,
                                    grant_key(old, g), grant_key(old, g).serial as nat);
                                assert(descendant_or_self(old, r.target, grant_key(old, g)));
                                assert(false);
                            }
                            assert(!descendant_or_self(new, r.target, grant_key(new, g2)));
                            assert(lineage_key(new, r.target, i) == None);
                        }
                    },
                }
            },
        }
    }
    assert(lineage_snapshot(new, r.target) =~= lineage_snapshot(old, r.target));
}

/// The cut keeps every entry placed, with the same identity and serial bound.
proof fn revoke_placed(old: &Core, new: &Core, r: RetirementRecord)
    requires
        inv(old),
        revoke_frame(new, old, r),
    ensures forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] placed_wf(new, i)
{
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] placed_wf(new, i) by {
        assert(placed_wf(old, i));
        cut_entry(old, new, r.affected@, i);
        match slot_grant(old, i) {
            None => { assert(slot_grant(new, i) == None); },
            Some(g) => match slot_grant(new, i) {
                None => { assert(false); },
                Some(g2) => {
                    assert(same_incarnation(g2, g));
                },
            },
        }
    }
}

/// The cut never turns a grant entry into the reservation, or the reverse.
proof fn revoke_reserved(old: &Core, new: &Core, r: RetirementRecord)
    requires
        inv(old),
        revoke_frame(new, old, r),
    ensures forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] reserved_wf(new, i)
{
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(new, i) by {
        assert(reserved_wf(old, i));
        cut_entry(old, new, r.affected@, i);
        assert(slot_is_reserved(new, i) == slot_is_reserved(old, i));
        assert(base(new.manifest.service.id) == base(old.manifest.service.id));
        if i == base(new.manifest.service.id) + SERVICE_RESERVED_LOCAL {
            assert(i == base(old.manifest.service.id) + SERVICE_RESERVED_LOCAL);
            assert(slot_is_reserved(old, i));
        } else {
            assert(!slot_is_reserved(old, i));
        }
    }
}

/// Every surviving parent link still names the same grant: the cut keeps each
/// entry's incident, so a link resolves exactly as it did.
proof fn revoke_link(old: &Core, new: &Core, r: RetirementRecord)
    requires
        inv(old),
        revoke_frame(new, old, r),
    ensures link_wf(new)
{
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] link_at(new, i) by {
        assert(link_at(old, i));
        cut_entry(old, new, r.affected@, i);
        match slot_grant(old, i) {
            None => {},
            Some(g) => match slot_grant(new, i) {
                None => { assert(false); },
                Some(g2) => {
                    assert(same_incarnation(g2, g));
                    assert(g2.parent == g.parent);
                    match g2.parent {
                        None => {
                            assert(i == base(new.manifest.root.id));
                            assert(same_domain(g2.holder, new.manifest.root));
                            assert(g2.serial == FIRST_ROOT_SERIAL);
                            assert(g2.rights.same(new.manifest.root_rights));
                            assert(g2.scope.same(new.manifest.root_scope));
                        },
                        Some(p) => {
                            assert(p.serial < g2.serial);
                            match key_resolve(old, p) {
                                None => { assert(false); },
                                Some(pg) => {
                                    cut_resolve(old, new, r.affected@, p);
                                    match key_resolve(new, p) {
                                        None => { assert(false); },
                                        Some(pg2) => {
                                            assert(same_incarnation(pg2, pg));
                                            assert(same_object(pg2.object, g2.object));
                                            assert(g2.rights.subset_of(pg2.rights));
                                            assert(g2.scope.subset_of(pg2.scope));
                                        },
                                    }
                                },
                            }
                        },
                    }
                },
            },
        }
    }
}

/// A surviving unfenced grant keeps its whole ancestor chain unfenced: the record
/// owns the target's exact lineage, so a grant whose parent the cut owns is
/// itself owned and would have been fenced.
proof fn revoke_live(old: &Core, new: &Core, r: RetirementRecord)
    requires
        inv(old),
        revoke_frame(new, old, r),
    ensures live_wf(new)
{
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] live_at(new, i) by {
        assert(live_at(old, i));
        assert(unfenced_at(old, i));
        cut_entry(old, new, r.affected@, i);
        match slot_grant(old, i) {
            None => {},
            Some(g) => match slot_grant(new, i) {
                None => { assert(false); },
                Some(g2) => {
                    assert(same_incarnation(g2, g));
                    if !g2.fenced {
                        assert(!g.fenced);
                        assert(g2.fenced == (g.fenced || match r.affected[i] {
                            Some(k) => same_key(k, grant_key(old, g)),
                            None => false,
                        }));
                        match g.parent {
                            None => {
                                assert(live_at(new, i));
                            },
                            Some(p) => {
                                match key_resolve(old, p) {
                                    None => { assert(false); },
                                    Some(pg) => {
                                        assert(!pg.fenced);
                                        resolved_grant_placed(old, p, pg);
                                        let pj = base(pg.holder.id) + (pg.local as int);
                                        assert(slot_grant(old, pj) == Some(pg));
                                        if in_affected(r, grant_key(old, pg)) {
                                            lineage_child_owned(old, r, i, pj, g, pg);
                                            affected_at_own_index(old, r, g, i);
                                            assert(false);
                                        }
                                        assert(!in_affected(r, grant_key(old, pg)));
                                        affected_at_own_index(old, r, pg, pj);
                                        cut_entry(old, new, r.affected@, pj);
                                        match slot_grant(new, pj) {
                                            None => { assert(false); },
                                            Some(pg2) => {
                                                assert(same_incarnation(pg2, pg));
                                                assert(!pg2.fenced);
                                                cut_resolve(old, new, r.affected@, p);
                                                match key_resolve(new, p) {
                                                    None => { assert(false); },
                                                    Some(pg3) => {
                                                        assert(same_incarnation(pg3, pg));
                                                        assert(!pg3.fenced);
                                                        assert(live_at(new, i));
                                                    },
                                                }
                                            },
                                        }
                                    },
                                }
                            },
                        }
                    }
                },
            },
        }
    }
}

/// The cut keeps every grant's serial, so distinctness is untouched.
proof fn revoke_serials(old: &Core, new: &Core, r: RetirementRecord)
    requires
        inv(old),
        revoke_frame(new, old, r),
    ensures serials_distinct(new)
{
    assert forall|i: int, j: int|
        0 <= i < TOTAL_SLOTS && 0 <= j < TOTAL_SLOTS && i != j implies
            #[trigger] serials_distinct_at(new, i, j) by {
        assert(serials_distinct_at(old, i, j));
        cut_entry(old, new, r.affected@, i);
        cut_entry(old, new, r.affected@, j);
        match slot_grant(old, i) {
            None => {},
            Some(a) => match slot_grant(new, i) {
                None => {},
                Some(a2) => match slot_grant(old, j) {
                    None => {},
                    Some(b) => match slot_grant(new, j) {
                        None => {},
                        Some(b2) => {
                            assert(same_incarnation(a2, a));
                            assert(same_incarnation(b2, b));
                        },
                    },
                },
            },
        }
    }
}

/// The bootstrap root's fixed slot keeps the same incarnation, so the cut either
/// fences it (a whole-root cut) or leaves it exactly as `root_placed` described.
proof fn revoke_root(old: &Core, new: &Core, r: RetirementRecord)
    requires
        inv(old),
        revoke_frame(new, old, r),
    ensures root_placed(new)
{
    assert(root_placed(old));
    assert(base(new.manifest.root.id) == 0);
    assert(grant_at(new, new.manifest.root.id, 0) == slot_grant(new, 0));
    assert(grant_at(old, old.manifest.root.id, 0) == slot_grant(old, 0));
    cut_entry(old, new, r.affected@, 0);
    match slot_grant(old, 0) {
        None => {
            // A live record always names a placed target, so the old table is
            // not empty and its root slot cannot be vacant.
            assert(grant_at(old, r.target.domain.id, r.target.local) != None);
            assert((r.target.local as int) < domain_capacity(r.target.domain.id));
            slot_index_bounds(r.target.domain.id, r.target.local);
            assert(0 <= base(r.target.domain.id) + (r.target.local as int) < TOTAL_SLOTS);
            grant_at_slot_grant(old, r.target.domain.id, r.target.local);
            assert(slot_is_grant(old, base(r.target.domain.id) + (r.target.local as int)));
            assert(!slot_is_grant(old, base(r.target.domain.id) + (r.target.local as int)));
            assert(false);
        },
        Some(g0) => match slot_grant(new, 0) {
            None => {
                // A cut only ever adds a fence bit, so the root entry survives.
                assert(false);
            },
            Some(g2) => {
                assert(same_incarnation(g2, g0));
                assert(g2.parent == None);
                assert(same_domain(g2.holder, new.manifest.root));
                assert(g2.local == 0);
                assert(g2.serial == FIRST_ROOT_SERIAL);
                assert(g2.rights.same(new.manifest.root_rights));
                assert(g2.scope.same(new.manifest.root_scope));
            },
        },
    }
}

/// A placed strict child of the record's target is inside the cut's snapshot: its
/// parent resolves to the target, so one link from the target reaches it.
proof fn snapshot_has_placed_child(c: &Core, r: RetirementRecord, i: int, j: int, g: Grant, pg: Grant)
    requires
        inv(c),
        r.affected@ == lineage_snapshot(c, r.target),
        0 <= i < TOTAL_SLOTS,
        0 <= j < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        slot_grant(c, j) == Some(pg),
        match g.parent {
            Some(p) => key_resolve(c, p) == Some(pg),
            None => false,
        },
        same_key(r.target, grant_key(c, pg)),
    ensures snapshot_has(r.affected@, grant_key(c, g))
{
    assert(link_at(c, i));
    let p = choose|p: GrantKey| g.parent == Some(p) && key_resolve(c, p) == Some(pg);
    assert(g.parent == Some(p));
    assert(key_resolve(c, p) == Some(pg));
    resolved_key_is_exact(c, p, pg);
    assert(same_key(p, grant_key(c, pg)));
    assert(same_key(p, r.target));
    assert(p.serial < g.serial);
    grant_key_resolves(c, i, g);
    assert(placed_wf(c, i));
    assert(g.serial != 0);
    assert((p.serial as nat) < (grant_key(c, g).serial as nat));
    assert(reach_serial(c, r.target, p, p.serial as nat));
    assert(reach_serial(c, r.target, grant_key(c, g), grant_key(c, g).serial as nat));
    assert(descendant_or_self(c, r.target, grant_key(c, g)));
    lineage_is_affected(c, r, g, i);
    assert(snapshot_at(r.affected@, i, grant_key(c, g)));
    assert(snapshot_has(r.affected@, grant_key(c, g)));
}

/// The cut's ledger: the one record it writes is the target's exact lineage, the
/// fenced set is that snapshot, and the one dependency is the outstanding
/// activity exactly when the snapshot owns it.
proof fn revoke_ledger(old: &Core, new: &Core, ctx: &AuthCtx, target: Handle, ticket: Ticket)
    requires
        inv(old),
        revoke_started(new, old, ctx, target, ticket),
    ensures
        ledger_wf(new),
        cut_ledger(new),
{
    let r = choose|r: RetirementRecord| new.record == Some(r);
    assert(new.record == Some(r));
    assert(same_instance(r.instance, new.instance));
    assert(same_key(r.target, ticket.target));
    assert(same_object(r.object, ticket.object));
    assert(r.revision == new.cut_revision);
    assert(same_domain(r.observer, ctx.domain));
    assert(r.affected@ == lineage_snapshot(old, r.target));
    assert(new.slots@ == cut_table(old, r.affected@));

    let tg = choose|tg: Grant| grant_at(old, target.domain.id, target.local) == Some(tg);
    assert(grant_at(old, target.domain.id, target.local) == Some(tg));
    assert(same_domain(tg.holder, target.domain));
    assert(same_key(r.target, grant_key(old, tg)));
    assert(same_object(ticket.object, tg.object));

    // The checked target occupies its own slot, so the record's own key is the
    // key of a placed grant and the snapshot taken from it owns that key.
    assert((target.local as int) < domain_capacity(target.domain.id));
    slot_index_bounds(target.domain.id, target.local);
    grant_at_slot_grant(old, target.domain.id, target.local);
    let li = base(target.domain.id) + (target.local as int);
    assert(slot_grant(old, li) == Some(tg));
    assert(placed_wf(old, li));
    assert(same_object(tg.object, old.manifest.object));
    assert(lineage_snapshot(old, r.target)[li] == lineage_key(old, r.target, li));
    assert(descendant_or_self(old, r.target, grant_key(old, tg)));
    assert(lineage_key(old, r.target, li) == Some(grant_key(old, tg)));
    assert(grant_key(old, tg) == r.target);
    assert(r.affected@[li] == Some(r.target));
    assert(affected_has(r, li, r.target));
    assert(in_affected(r, r.target));

    // The record's identity.
    assert(same_object(r.object, new.manifest.object));
    assert(r.revision != 0);
    assert(r.revision <= new.cut_revision);
    assert(same_domain(r.observer, new.manifest.root)
        || same_domain(r.observer, new.manifest.service));

    // The fenced set is exactly the snapshot: no grant in the recordless old state
    // is fenced, so the cut decides each entry by the snapshot alone.
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] fenced_matches(new, r, i) by {
        assert(unfenced_at(old, i));
        cut_entry(old, new, r.affected@, i);
        match slot_grant(old, i) {
            None => { assert(slot_grant(new, i) == None); },
            Some(g) => match slot_grant(new, i) {
                None => { assert(false); },
                Some(g2) => {
                    assert(same_incarnation(g2, g));
                    assert(!g.fenced);
                    assert(grant_key(new, g2) == grant_key(old, g));
                    affected_at_own_index(old, r, g, i);
                    assert(in_affected(r, grant_key(new, g2))
                        == in_affected(r, grant_key(old, g)));
                },
            },
        }
    }

    // Every key the snapshot names resolves to a fenced grant inside the lineage.
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] affected_wf(new, r, i) by {
        match r.affected[i] {
            None => {},
            Some(k) => {
                match slot_grant(old, i) {
                    None => { assert(false); },
                    Some(g) => {
                        assert(grant_key(old, g) == k);
                        assert(descendant_or_self(old, r.target, k));
                        grant_key_resolves(old, i, g);
                        assert(key_resolve(old, k) == Some(g));
                        cut_entry(old, new, r.affected@, i);
                        match slot_grant(new, i) {
                            None => { assert(false); },
                            Some(g2) => {
                                assert(same_incarnation(g2, g));
                                assert(match r.affected[i] {
                                    Some(k2) => same_key(k2, grant_key(old, g)),
                                    None => false,
                                });
                                assert(g2.fenced);
                                cut_resolve(old, new, r.affected@, k);
                                assert(key_resolve(new, k) == Some(g2));
                                reach_cut(old, new, r.affected@, r.target, r.target, k,
                                    k.serial as nat);
                                assert(descendant_or_self(new, r.target, k));
                            },
                        }
                    },
                }
            },
        }
    }

    // The retained activity keeps its shape across the cut.
    match new.retained {
        None => {},
        Some(k) => {
            match old.retained {
                None => { assert(false); },
                Some(k0) => {
                    assert(same_effect_key(k, k0));
                    assert(retained_key_wf(old, k0));
                    assert(same_instance(k.instance, new.instance));
                    assert(same_object(k.object, new.manifest.object));
                    assert(k.number != 0);
                    assert(k.number <= new.admissions);
                    assert(same_key(k.grant, k0.grant));
                    match key_resolve(old, k0.grant) {
                        None => { assert(false); },
                        Some(gk) => {
                            assert(gk.scope.allows(k0.kind));
                            cut_resolve(old, new, r.affected@, k0.grant);
                            match key_resolve(new, k0.grant) {
                                None => { assert(false); },
                                Some(gk2) => {
                                    assert(same_incarnation(gk2, gk));
                                    resolve_same_key(new, k.grant, k0.grant);
                                    assert(key_resolve(new, k.grant) == Some(gk2));
                                    assert(gk2.scope.allows(k0.kind));
                                    assert(gk2.scope.allows(k.kind));
                                    assert(retained_key_wf(new, k));
                                },
                            }
                        },
                    }
                },
            }
        },
    }

    // The one dependency is exactly the outstanding activity when the cut owns it.
    match old.retained {
        None => {
            assert(r.dependency == None);
        },
        Some(k0) => {
            match r.dependency {
                None => {
                    if in_affected(r, k0.grant) {
                        let j = choose|j: int| 0 <= j < TOTAL_SLOTS && affected_has(r, j, k0.grant);
                        assert(affected_has(r, j, k0.grant));
                        assert(snapshot_at(r.affected@, j, k0.grant));
                        assert(snapshot_has(r.affected@, k0.grant));
                        assert(false);
                    }
                    assert(!in_affected(r, k0.grant));
                    assert(dependency_wf(new, r));
                },
                Some(d) => {
                    assert(same_effect_key(d.key, k0));
                    assert(!d.satisfied);
                    assert(snapshot_has(r.affected@, k0.grant));
                    assert(retained_key_wf(old, k0));
                    assert(same_instance(d.key.instance, new.instance));
                    assert(same_object(d.key.object, new.manifest.object));
                    assert(d.key.number != 0);
                    assert(d.key.number <= new.admissions);
                    match key_resolve(old, k0.grant) {
                        None => { assert(false); },
                        Some(gk) => {
                            assert(gk.scope.allows(k0.kind));
                            cut_resolve(old, new, r.affected@, k0.grant);
                            match key_resolve(new, k0.grant) {
                                None => { assert(false); },
                                Some(gk2) => {
                                    assert(same_incarnation(gk2, gk));
                                    resolve_same_key(new, d.key.grant, k0.grant);
                                    assert(key_resolve(new, d.key.grant) == Some(gk2));
                                    assert(gk2.scope.allows(d.key.kind));
                                },
                            }
                        },
                    }
                    let j = choose|j: int| 0 <= j < TOTAL_SLOTS && snapshot_at(r.affected@, j, k0.grant);
                    assert(snapshot_at(r.affected@, j, k0.grant));
                    assert(affected_has(r, j, k0.grant));
                    assert(in_affected(r, k0.grant));
                    in_affected_same_key(r, d.key.grant, k0.grant);
                    assert(in_affected(r, d.key.grant));
                    assert(dependency_wf(new, r));
                },
            }
        },
    }
    assert(ledger_wf(new));

    snapshot_after_cut(old, new, r);
    match new.record {
        None => { assert(false); },
        Some(rn) => {
            assert(rn == r);
            assert(rn.affected@ == lineage_snapshot(new, rn.target));
            assert(cut_ledger(new));
        },
    }
}

/// `BeginRevoke` preserves the invariant: no grant moves, the snapshot is frozen
/// as the record's own affected set, and the cut turns exactly that set into the
/// fenced grants the ledger describes.
broadcast proof fn revoke_preserves_inv(
    old: &Core,
    new: &Core,
    ctx: &AuthCtx,
    target: Handle,
    ticket: Ticket,
)
    requires
        inv(old),
        #[trigger] revoke_started(new, old, ctx, target, ticket),
    ensures
        inv(new),
        cut_ledger(new),
{
    let r = choose|r: RetirementRecord| new.record == Some(r);
    assert(new.record == Some(r));
    assert(revoke_frame(new, old, r)) by {
        // `BeginRevoke` matched the target to its own placement in `old`, and a
        // key's domain and local index are exactly the placement's.
        match grant_at(old, target.domain.id, target.local) {
            None => { assert(false); },
            Some(tg) => {
                assert(same_key(r.target, grant_key(old, tg)));
                assert(same_domain(tg.holder, target.domain));
                assert(same_domain(r.target.domain, tg.holder));
                assert((target.local as int) < domain_capacity(target.domain.id));
                slot_index_bounds(target.domain.id, target.local);
                grant_at_slot_grant(old, target.domain.id, target.local);
                assert(slot_grant(old, base(target.domain.id) + (target.local as int)) == Some(tg));
                assert(placed_wf(old, base(target.domain.id) + (target.local as int)));
                assert(base(tg.holder.id) + (tg.local as int)
                    == base(target.domain.id) + (target.local as int));
                assert(base(tg.holder.id) == base(target.domain.id));
                assert(tg.local == target.local);
                assert(r.target.local == tg.local);
                assert(r.target.local == target.local);
                assert(r.target.domain.id.bits == target.domain.id.bits);
                assert(grant_at(old, r.target.domain.id, r.target.local)
                    == Some(tg));
                assert(same_instance(r.target.instance, old.instance));
            },
        }
    }
    cut_keeps_inventory(old, new, r.affected@);
    assert(new.boot_id == BOOT_ID);
    assert(base(new.manifest.root.id) == 0);
    assert(base(new.manifest.service.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.root.id) == ROOT_CAPACITY as int);
    assert(domain_capacity(new.manifest.service.id) == SERVICE_CAPACITY as int);
    assert(new.next_serial != 0);
    revoke_placed(old, new, r);
    revoke_reserved(old, new, r);
    revoke_link(old, new, r);
    revoke_live(old, new, r);
    revoke_serials(old, new, r);
    revoke_root(old, new, r);
    revoke_ledger(old, new, ctx, target, ticket);
    assert(inv(new));
}
/// A placed grant whose stored parent key is the anchor placement's own key sits
/// one link inside the anchor's lineage.
proof fn child_in_lineage(c: &Core, i: int, ai: int, g: Grant, ag: Grant)
    requires
        inv(c),
        0 <= i < TOTAL_SLOTS,
        0 <= ai < TOTAL_SLOTS,
        slot_grant(c, i) == Some(g),
        slot_grant(c, ai) == Some(ag),
        match g.parent {
            Some(p) => same_key(p, grant_key(c, ag)),
            None => false,
        },
    ensures descendant_or_self(c, grant_key(c, ag), grant_key(c, g))
{
    assert(link_at(c, i));
    let p = choose|p: GrantKey| g.parent == Some(p);
    assert(g.parent == Some(p));
    assert(p.serial < g.serial);
    grant_key_resolves(c, i, g);
    grant_key_resolves(c, ai, ag);
    assert(placed_wf(c, i));
    assert(g.serial != 0);
    assert((p.serial as nat) < (grant_key(c, g).serial as nat));
    assert(reach_serial(c, grant_key(c, ag), p, p.serial as nat));
    assert(reach_serial(c, grant_key(c, ag), grant_key(c, g), grant_key(c, g).serial as nat));
}

/// The executable witness of the blocked drain: the one retained activity runs
/// through a placed grant inside the cut's lineage, so `BeginRevoke` recorded the
/// awaiting dependency on it and the cut is not ready.
proof fn retained_in_cut(
    old: &Core,
    new: &Core,
    ctx: &AuthCtx,
    target: Handle,
    ticket: Ticket,
    k: EffectKey,
    i: int,
    cg: Grant,
    tg: Grant,
)
    requires
        inv(old),
        revoke_started(new, old, ctx, target, ticket),
        0 <= i < TOTAL_SLOTS,
        slot_grant(old, i) == Some(cg),
        grant_at(old, target.domain.id, target.local) == Some(tg),
        old.retained == Some(k),
        same_key(k.grant, grant_key(old, cg)),
        descendant_or_self(old, grant_key(old, tg), grant_key(old, cg)),
    ensures
        match new.record {
            Some(r) => match r.dependency {
                Some(d) => !d.satisfied,
                None => false,
            },
            None => false,
        },
{
    let r = choose|r: RetirementRecord| new.record == Some(r);
    assert(new.record == Some(r));
    assert(r.affected@ == lineage_snapshot(old, r.target));
    // The record's target key is the checked placement's own key.
    assert(same_key(r.target, grant_key(old, tg)));
    // So the child is in the record's target lineage.
    reach_same_key(old, grant_key(old, tg), r.target, grant_key(old, cg), grant_key(old, cg),
        grant_key(old, cg).serial as nat);
    assert(descendant_or_self(old, r.target, grant_key(old, cg)));
    lineage_is_affected(old, r, cg, i);
    assert(snapshot_at(r.affected@, i, grant_key(old, cg)));
    let j = choose|j: int| 0 <= j < TOTAL_SLOTS && snapshot_at(r.affected@, j, grant_key(old, cg));
    assert(0 <= j < TOTAL_SLOTS && snapshot_at(r.affected@, j, grant_key(old, cg)));
    assert(snapshot_at(r.affected@, j, k.grant));
    assert(snapshot_has(r.affected@, k.grant));
    // The cut owns the retained activity, so its one dependency awaits it.
    assert(match r.dependency {
        Some(d) => !d.satisfied,
        None => false,
    });
}
// Executable non-vacuity witness
// ---------------------------------------------------------------------------

/// Run the positive path over the actual executable core transitions. The
/// postcondition is the result, so Verus must prove every one of these calls
/// commits: the fixed manifest is not vacuously reject-everything. This is also
/// the first host smoke test.
pub fn successful_scenario() -> (ok: bool)
    ensures ok
{
    let instance = InstanceId { bits: FIRST_INSTANCE_ID };
    let booted = boot_core(instance);
    assert(booted.is_ok());
    let mut core = match booted {
        Ok(c) => c,
        Err(_) => { return false; }
    };
    assert(is_booted(&core, &fixture_manifest_spec(), instance));
    proof {
        inv_at_boot(&core, &fixture_manifest_spec(), instance);
    }
    assert(inv(&core));
    let root = Handle {
        instance,
        domain: core.manifest.root,
        local: 0,
        serial: FIRST_ROOT_SERIAL,
        object: core.manifest.object,
    };
    let ctx_root = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.root,
        class: ExecClass::CORE,
    };

    assert(use_admissible(&core, &ctx_root, root, Effect::Read));
    match core.use_grant(&ctx_root, root, Effect::Read) {
        Ok(_) => {}
        Err(_) => { return false; }
    }
    assert(use_admissible(&core, &ctx_root, root, Effect::Write));
    match core.use_grant(&ctx_root, root, Effect::Write) {
        Ok(_) => {}
        Err(_) => { return false; }
    }
    assert(attenuate_admissible(&core, &ctx_root, root, Rights::USE_ONLY, Scope::READ_ONLY));
    let old_core = core;
    let child = match core.attenuate(&ctx_root, root, Rights::USE_ONLY, Scope::READ_ONLY) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(ctx_root.domain, core.manifest.root)
                || same_domain(ctx_root.domain, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core, &core, h, root, ctx_root.domain, Rights::USE_ONLY, Scope::READ_ONLY,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    assert(use_admissible(&core, &ctx_root, child, Effect::Read));
    match core.use_grant(&ctx_root, child, Effect::Read) {
        Ok(_) => {}
        Err(_) => { return false; }
    }
    assert(delegate_admissible(
        &core,
        &ctx_root,
        root,
        DomainId::SERVICE,
        DELEGATION_DESTINATION,
        Rights::USE_ONLY,
        Scope::READ_ONLY,
    ));
    let old_core = core;
    let delegated = match core.delegate(
        &ctx_root,
        root,
        DomainId::SERVICE,
        DELEGATION_DESTINATION,
        Rights::USE_ONLY,
        Scope::READ_ONLY,
    ) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(core.manifest.permit.target, core.manifest.root)
                || same_domain(core.manifest.permit.target, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    root,
                    core.manifest.permit.target,
                    Rights::USE_ONLY,
                    Scope::READ_ONLY,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    let ctx_service = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.service,
        class: ExecClass::CORE,
    };
    assert(use_admissible(&core, &ctx_service, delegated, Effect::Read));
    match core.use_grant(&ctx_service, delegated, Effect::Read) {
        Ok(_) => {}
        Err(_) => { return false; }
    }
    true
}

/// Executable witness, reachable from bootstrap: the `R -> P -> S` forest with the
/// same-object sibling `Q`, a retention through `S`, a cut of the non-root `P`
/// that also fences its strict descendant `S`, a blocked drain, exact provider
/// completion, one finalization, and a fresh incarnation in the same Root local
/// whose predecessor's selector is rejected.
///
/// This one function carries the whole twenty-step scenario and its single
/// verification condition must re-discharge the invariant -- which now includes
/// the checked manifest and the service-slot permit bound -- at every step. That
/// needs twice the default search budget; the limit is only a proof-search
/// budget, not an assumption, and every step is still exactly verified.
#[verifier::rlimit(4000000)]
pub fn revoke_witness_blocked_then_ready() -> (ok: bool)
    ensures ok
{
    let instance = InstanceId { bits: FIRST_INSTANCE_ID };
    let booted = boot_core(instance);
    assert(booted.is_ok());
    let mut core = match booted {
        Ok(c) => c,
        Err(_) => { return false; }
    };
    proof {
        inv_at_boot(&core, &fixture_manifest_spec(), instance);
    }
    let root = Handle {
        instance,
        domain: core.manifest.root,
        local: 0,
        serial: FIRST_ROOT_SERIAL,
        object: core.manifest.object,
    };
    let ctx_root = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.root,
        class: ExecClass::CORE,
    };

    // `R -> P`, keeping `Revoke`.
    assert(attenuate_admissible(
        &core, &ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE,
    ));
    let old_core = core;
    let p = match core.attenuate(&ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(ctx_root.domain, core.manifest.root)
                || same_domain(ctx_root.domain, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    root,
                    ctx_root.domain,
                    Rights::USE_DERIVE_AND_REVOKE,
                    Scope::READ_WRITE,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));

    // The same-object sibling `Q`, with no `Revoke`.
    assert(attenuate_admissible(
        &core, &ctx_root, root, Rights::USE_AND_DERIVE, Scope::READ_WRITE,
    ));
    let old_core = core;
    let q = match core.attenuate(&ctx_root, root, Rights::USE_AND_DERIVE, Scope::READ_WRITE) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(ctx_root.domain, core.manifest.root)
                || same_domain(ctx_root.domain, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    root,
                    ctx_root.domain,
                    Rights::USE_AND_DERIVE,
                    Scope::READ_WRITE,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));

    // `P -> S` across the holder boundary, through the one-shot permit.
    assert(delegate_admissible(
        &core,
        &ctx_root,
        p,
        DomainId::SERVICE,
        DELEGATION_DESTINATION,
        Rights::USE_ONLY,
        Scope::READ_ONLY,
    ));
    let old_core = core;
    let s = match core.delegate(
        &ctx_root,
        p,
        DomainId::SERVICE,
        DELEGATION_DESTINATION,
        Rights::USE_ONLY,
        Scope::READ_ONLY,
    ) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(core.manifest.permit.target, core.manifest.root)
                || same_domain(core.manifest.permit.target, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    p,
                    core.manifest.permit.target,
                    Rights::USE_ONLY,
                    Scope::READ_ONLY,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    let ctx_service = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.service,
        class: ExecClass::CORE,
    };

    // The provider captures the key of the retention that commits, in the same
    // serialized step.
    let mut provider = Provider { captured: None };
    assert(retain_admissible(&core, &ctx_service, s, Effect::Read));
    match core.retain(&ctx_service, s, Effect::Read) {
        Ok(_) => {
            assert(effect_key_is_some(core.retained));
            provider.capture_from(&core);
            assert(effect_key_is_some(provider.captured));
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));

    // The cut of the non-root target `P`. `S` is a strict descendant, so the
    // affected set spans both holders; `Q` is a sibling and stays outside it.
    let before_cut = core;
    assert(begin_revoke_admissible(&before_cut, &ctx_root, p, p, Disposition::Proceed));
    let ticket = match core.begin_revoke(&ctx_root, p, p, Disposition::Proceed) {
        Ok(t) => t,
        Err(_) => { return false; }
    };
    proof {
        revoke_preserves_inv(&before_cut, &core, &ctx_root, p, ticket);
        // `S` is one link below `P` and is the grant the retained activity runs
        // through, so the cut's snapshot owns it.
        let tg = choose|tg: Grant| grant_at(&before_cut, p.domain.id, p.local) == Some(tg);
        let cg = choose|cg: Grant| grant_at(&before_cut, s.domain.id, s.local) == Some(cg);
        let k = choose|k: EffectKey| before_cut.retained == Some(k);
        assert(grant_at(&before_cut, p.domain.id, p.local) == Some(tg));
        assert(grant_at(&before_cut, s.domain.id, s.local) == Some(cg));
        assert(before_cut.retained == Some(k));
        slot_index_bounds(p.domain.id, p.local);
        slot_index_bounds(s.domain.id, s.local);
        grant_at_slot_grant(&before_cut, p.domain.id, p.local);
        grant_at_slot_grant(&before_cut, s.domain.id, s.local);
        let pi = base(p.domain.id) + (p.local as int);
        let si = base(s.domain.id) + (s.local as int);
        assert(slot_grant(&before_cut, pi) == Some(tg));
        assert(slot_grant(&before_cut, si) == Some(cg));
        assert(same_key(k.grant, grant_key(&before_cut, cg)));
        child_in_lineage(&before_cut, si, pi, cg, tg);
        retained_in_cut(&before_cut, &core, &ctx_root, p, ticket, k, si, cg, tg);
    }
    assert(inv(&core));
    assert(cut_ledger(&core));

    // A disjoint sibling keeps its authority through the cut: an admission
    // through `Q` commits while the record is outstanding, and it touches no
    // table entry, key or record.
    assert(use_admissible(&core, &ctx_root, q, Effect::Read));
    let before_sibling = core;
    match core.use_grant(&ctx_root, q, Effect::Read) {
        Ok(receipt) => {
            proof {
                use_preserves_inv(
                    &before_sibling, &core, ctx_root.domain, q, Effect::Read, receipt,
                );
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));
    assert(cut_ledger(&core));

    // Blocked drain: the snapshotted activity is still outstanding.
    assert(poll_admissible(&core, &ctx_root, ticket));
    let before_poll = core;
    match core.poll(&ctx_root, ticket) {
        Ok(observed) => {
            assert(observed == Progress::Pending);
            proof {
                unchanged_preserves_inv(&before_poll, &core);
                cut_ledger_kept(&before_poll, &core);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));
    assert(cut_ledger(&core));

    // Exact completion from the provider's captured evidence.
    let before_done = core;
    assert(effect_key_is_some(provider.captured));
    let done = match provider.end() {
        Some(d) => d,
        None => { return false; }
    };
    assert(done_matches(&before_done, done.key));
    match core.deliver_done(done) {
        Ok(_) => {}
        Err(_) => { return false; }
    }
    proof {
        done_preserves_inv(&before_done, &core, done.key);
        cut_ledger_kept(&before_done, &core);
    }
    assert(inv(&core));
    assert(cut_ledger(&core));
    assert(poll_admissible(&core, &ctx_root, ticket));
    let before_poll2 = core;
    match core.poll(&ctx_root, ticket) {
        Ok(observed) => {
            assert(observed == Progress::Ready);
            proof {
                unchanged_preserves_inv(&before_poll2, &core);
                cut_ledger_kept(&before_poll2, &core);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));
    assert(cut_ledger(&core));

    // One finalization consumes the record and removes exactly the cut.
    let before_finalize = core;
    assert(finalize_admissible(&before_finalize, ticket));
    match core.finalize(ticket) {
        Ok(completion) => {
            assert(completion == Completion::Completed);
            proof {
                finalize_preserves_inv(&before_finalize, &core, ticket, completion);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));

    // The freed Root local takes a fresh incarnation: its predecessor's selector
    // is rejected and the replacement works.
    assert(attenuate_admissible(
        &core, &ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE,
    ));
    let replacement = match core.attenuate(
        &ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE,
    ) {
        Ok(h) => h,
        Err(_) => { return false; }
    };
    assert(replacement.local == p.local);
    assert(replacement.serial != p.serial);
    assert(!use_admissible(&core, &ctx_root, p, Effect::Read));
    match core.use_grant(&ctx_root, p, Effect::Read) {
        Ok(_) => { return false; }
        Err(_) => {}
    }
    assert(use_admissible(&core, &ctx_root, replacement, Effect::Read));
    match core.use_grant(&ctx_root, replacement, Effect::Read) {
        Ok(_) => {}
        Err(_) => { return false; }
    }
    true
}

/// Executable witness, reachable from bootstrap: an otherwise admissible cut is
/// cancelled before commit and changes nothing, the still-live target keeps its
/// authority, and a cut taken before any retention is ready at once while a
/// retention through its fenced target is stale -- not a capacity failure --
/// with the ledger slot and the admissions counter both available.
pub fn revoke_witness_cancel_and_cut_before_retain() -> (ok: bool)
    ensures ok
{
    let instance = InstanceId { bits: FIRST_INSTANCE_ID };
    let booted = boot_core(instance);
    assert(booted.is_ok());
    let mut core = match booted {
        Ok(c) => c,
        Err(_) => { return false; }
    };
    proof {
        inv_at_boot(&core, &fixture_manifest_spec(), instance);
    }
    let root = Handle {
        instance,
        domain: core.manifest.root,
        local: 0,
        serial: FIRST_ROOT_SERIAL,
        object: core.manifest.object,
    };
    let ctx_root = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.root,
        class: ExecClass::CORE,
    };

    // `R -> P -> S`, with `S` a real delegated descendant of `P`.
    assert(attenuate_admissible(
        &core, &ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE,
    ));
    let old_core = core;
    let p = match core.attenuate(&ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(ctx_root.domain, core.manifest.root)
                || same_domain(ctx_root.domain, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    root,
                    ctx_root.domain,
                    Rights::USE_DERIVE_AND_REVOKE,
                    Scope::READ_WRITE,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    assert(delegate_admissible(
        &core,
        &ctx_root,
        p,
        DomainId::SERVICE,
        DELEGATION_DESTINATION,
        Rights::USE_ONLY,
        Scope::READ_ONLY,
    ));
    let old_core = core;
    let s = match core.delegate(
        &ctx_root,
        p,
        DomainId::SERVICE,
        DELEGATION_DESTINATION,
        Rights::USE_ONLY,
        Scope::READ_ONLY,
    ) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(core.manifest.permit.target, core.manifest.root)
                || same_domain(core.manifest.permit.target, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    p,
                    core.manifest.permit.target,
                    Rights::USE_ONLY,
                    Scope::READ_ONLY,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    let ctx_service = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.service,
        class: ExecClass::CORE,
    };

    // A reachable pre-commit cancellation: every other check passes, the
    // request-local input decides, and the whole state is unchanged.
    let before_cancel = core;
    assert(begin_revoke_error(&before_cancel, &ctx_root, p, p, Disposition::CancelBeforeCommit)
        == Some(Error::Cancelled));
    match core.begin_revoke(&ctx_root, p, p, Disposition::CancelBeforeCommit) {
        Ok(_) => { return false; }
        Err(e) => {
            assert(e == Error::Cancelled);
        }
    }
    assert(core.slots == before_cancel.slots);
    assert(core.record == before_cancel.record);
    assert(core.retained == before_cancel.retained);
    assert(core.cut_revision == before_cancel.cut_revision);
    assert(core.admissions == before_cancel.admissions);
    assert(inv(&core));

    // The still-live target keeps its authority under fresh checks.
    assert(use_admissible(&core, &ctx_root, p, Effect::Read));
    match core.use_grant(&ctx_root, p, Effect::Read) {
        Ok(_) => {}
        Err(_) => { return false; }
    }

    // Cut before any retention: the ledger slot and the admissions counter are
    // both available, so the cut is ready as soon as it commits.
    let before_cut = core;
    assert(begin_revoke_admissible(&before_cut, &ctx_root, p, p, Disposition::Proceed));
    let ticket = match core.begin_revoke(&ctx_root, p, p, Disposition::Proceed) {
        Ok(t) => t,
        Err(_) => { return false; }
    };
    proof {
        revoke_preserves_inv(&before_cut, &core, &ctx_root, p, ticket);
    }
    assert(inv(&core));
    assert(cut_ledger(&core));
    assert(poll_admissible(&core, &ctx_root, ticket));
    let before_poll = core;
    match core.poll(&ctx_root, ticket) {
        Ok(observed) => {
            assert(observed == Progress::Ready);
            proof {
                unchanged_preserves_inv(&before_poll, &core);
                cut_ledger_kept(&before_poll, &core);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));
    assert(cut_ledger(&core));

    // A retention through the fenced target is stale rather than a capacity
    // failure, and it changes nothing.
    assert(retain_error(&core, &ctx_service, s, Effect::Read) == Some(Error::Stale));
    let before_retain = core;
    match core.retain(&ctx_service, s, Effect::Read) {
        Ok(_) => { return false; }
        Err(e) => {
            assert(e == Error::Stale);
        }
    }
    assert(core.slots == before_retain.slots);
    assert(core.retained == before_retain.retained);
    assert(core.admissions == before_retain.admissions);
    proof {
        unchanged_preserves_inv(&before_retain, &core);
        cut_ledger_kept(&before_retain, &core);
    }
    assert(inv(&core));
    assert(cut_ledger(&core));

    // Nothing was awaiting, so the finalization completes at once.
    let before_finalize = core;
    assert(finalize_admissible(&before_finalize, ticket));
    match core.finalize(ticket) {
        Ok(completion) => {
            assert(completion == Completion::Completed);
            proof {
                finalize_preserves_inv(&before_finalize, &core, ticket, completion);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));
    true
}

/// Executable witness, reachable from bootstrap: an old ticket is refused while
/// a later record occupies the single retirement slot, and so is a ticket whose
/// bound observer matches the caller but not the stored record. `Poll` and the
/// private finalizer both match the whole current record, so neither the cut
/// revision nor the observer can be taken from the caller's side.
pub fn revoke_witness_old_ticket_while_occupied() -> (ok: bool)
    ensures ok
{
    let instance = InstanceId { bits: FIRST_INSTANCE_ID };
    let booted = boot_core(instance);
    assert(booted.is_ok());
    let mut core = match booted {
        Ok(c) => c,
        Err(_) => { return false; }
    };
    proof {
        inv_at_boot(&core, &fixture_manifest_spec(), instance);
    }
    let root = Handle {
        instance,
        domain: core.manifest.root,
        local: 0,
        serial: FIRST_ROOT_SERIAL,
        object: core.manifest.object,
    };
    let ctx_root = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.root,
        class: ExecClass::CORE,
    };
    let ctx_service = AuthCtx {
        instance,
        boot_id: core.boot_id,
        domain: core.manifest.service,
        class: ExecClass::CORE,
    };

    // Two siblings, so the two cuts below name different grants.
    assert(attenuate_admissible(
        &core, &ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE,
    ));
    let old_core = core;
    let p = match core.attenuate(&ctx_root, root, Rights::USE_DERIVE_AND_REVOKE, Scope::READ_WRITE) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(ctx_root.domain, core.manifest.root)
                || same_domain(ctx_root.domain, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    root,
                    ctx_root.domain,
                    Rights::USE_DERIVE_AND_REVOKE,
                    Scope::READ_WRITE,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    assert(attenuate_admissible(
        &core, &ctx_root, root, Rights::USE_AND_DERIVE, Scope::READ_WRITE,
    ));
    let old_core = core;
    let q = match core.attenuate(&ctx_root, root, Rights::USE_AND_DERIVE, Scope::READ_WRITE) {
        Ok(h) => {
            assert((h.local as int) < domain_capacity(h.domain.id));
            assert(same_domain(ctx_root.domain, core.manifest.root)
                || same_domain(ctx_root.domain, core.manifest.service));
            proof {
                exec_install_preserves_inv(
                    &old_core,
                    &core,
                    h,
                    root,
                    ctx_root.domain,
                    Rights::USE_AND_DERIVE,
                    Scope::READ_WRITE,
                );
            }
            h
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));

    // The first cut of `P` has nothing to await, so it finalizes at once and
    // leaves the record empty at revision 1.
    assert(begin_revoke_admissible(&core, &ctx_root, p, p, Disposition::Proceed));
    let before_first_cut = core;
    let ticket1 = match core.begin_revoke(&ctx_root, p, p, Disposition::Proceed) {
        Ok(t) => {
            proof {
                revoke_preserves_inv(&before_first_cut, &core, &ctx_root, p, t);
            }
            t
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    assert(finalize_admissible(&core, ticket1));
    let before_first_finalize = core;
    match core.finalize(ticket1) {
        Ok(completion) => {
            assert(completion == Completion::Completed);
            proof {
                finalize_preserves_inv(&before_first_finalize, &core, ticket1, completion);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));

    // A second cut, of the other sibling, now occupies the slot at revision 2.
    // `Q` has no `Revoke`, so the root is the revoker and `Q` the target.
    assert(begin_revoke_admissible(&core, &ctx_root, root, q, Disposition::Proceed)) by {
        // `Q` hangs from the root, so the root's key is in `Q`'s lineage.
        let rq = choose|g: Grant| grant_at(&core, q.domain.id, q.local) == Some(g);
        let rg = choose|g: Grant| grant_at(&core, root.domain.id, root.local) == Some(g);
        assert(grant_at(&core, q.domain.id, q.local) == Some(rq));
        assert(grant_at(&core, root.domain.id, root.local) == Some(rg));
        slot_index_bounds(q.domain.id, q.local);
        slot_index_bounds(root.domain.id, root.local);
        grant_at_slot_grant(&core, q.domain.id, q.local);
        grant_at_slot_grant(&core, root.domain.id, root.local);
        let qi = base(q.domain.id) + (q.local as int);
        let ri = base(root.domain.id) + (root.local as int);
        assert(slot_grant(&core, qi) == Some(rq));
        assert(slot_grant(&core, ri) == Some(rg));
        assert(match rq.parent {
            Some(pk) => same_key(pk, grant_key(&core, rg)),
            None => false,
        });
        child_in_lineage(&core, qi, ri, rq, rg);
    };
    let before_second_cut = core;
    let ticket2 = match core.begin_revoke(&ctx_root, root, q, Disposition::Proceed) {
        Ok(t) => {
            proof {
                revoke_preserves_inv(&before_second_cut, &core, &ctx_root, q, t);
            }
            t
        }
        Err(_) => { return false; }
    };
    assert(inv(&core));
    assert(cut_ledger(&core));

    // Replaying the first ticket while the new record is occupied is refused
    // and changes nothing.
    assert(poll_error(&core, &ctx_root, ticket1) == Some(Error::Stale));
    let before_replay = core;
    match core.poll(&ctx_root, ticket1) {
        Ok(_) => { return false; }
        Err(_) => {
            proof {
                unchanged_preserves_inv(&before_replay, &core);
            }
        }
    }
    assert(inv(&core));
    assert(finalize_error(&core, ticket1) == Some(Error::Stale));
    let before_replay_finalize = core;
    match core.finalize(ticket1) {
        Ok(_) => { return false; }
        Err(_) => {
            proof {
                unchanged_preserves_inv(&before_replay_finalize, &core);
            }
        }
    }
    assert(inv(&core));

    // A ticket whose observer matches the polling caller but not the stored
    // record is refused as well: the record's own observer is part of the
    // match, not only the caller's binding.
    let foreign_observer = Ticket {
        observer: DomainKey { id: DomainId::SERVICE, inc: 1 },
        ..ticket2
    };
    assert(poll_error(&core, &ctx_service, foreign_observer) == Some(Error::Stale));
    assert(!poll_admissible(&core, &ctx_service, foreign_observer));
    let before_observer_replay = core;
    match core.poll(&ctx_service, foreign_observer) {
        Ok(_) => { return false; }
        Err(_) => {
            proof {
                unchanged_preserves_inv(&before_observer_replay, &core);
            }
        }
    }
    assert(inv(&core));

    // The current ticket still sees and finalizes the second cut.
    assert(poll_admissible(&core, &ctx_root, ticket2));
    let before_poll = core;
    match core.poll(&ctx_root, ticket2) {
        Ok(progress) => {
            assert(progress == Progress::Ready);
            proof {
                unchanged_preserves_inv(&before_poll, &core);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));
    assert(finalize_admissible(&core, ticket2));
    let before_finalize = core;
    match core.finalize(ticket2) {
        Ok(completion) => {
            assert(completion == Completion::Completed);
            proof {
                finalize_preserves_inv(&before_finalize, &core, ticket2, completion);
            }
        }
        Err(_) => { return false; }
    }
    assert(inv(&core));
    true
}

} // verus!

// ---------------------------------------------------------------------------
// Host composition root (outside the verified scope)
// ---------------------------------------------------------------------------

impl Dispatcher {
    /// Boot one dispatcher. This is the public bootstrap entry, and it is the
    /// host-side half of the instance seam: it takes one id from the
    /// process-wide private issuer and hands it to the verified constructor
    /// `boot_with_instance`. It is deliberately outside the `verus!` block --
    /// allocating the id is host plumbing, and the verified step starts at the
    /// constructor, which receives the id as a parameter. The public surface
    /// still takes no caller-supplied manifest, domain, object, rights or id.
    /// Exhaustion of the issuer is the only failure; the fixed manifest itself
    /// is proved to boot.
    pub fn bootstrap() -> Result<Dispatcher, BootError> {
        match host_issuer::allocate() {
            Some(bits) => boot_with_instance(bits),
            None => Err(BootError::Exhausted),
        }
    }
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::*;

    fn boot() -> Dispatcher {
        match Dispatcher::bootstrap() {
            Ok(d) => d,
            Err(_) => panic!("fixed manifest must bootstrap"),
        }
    }

    fn expect_used(r: Result<Response, Error>) {
        match r {
            Ok(Response::Used(_)) => {}
            _ => panic!("expected an admitted use"),
        }
    }

    fn expect_attenuated(r: Result<Response, Error>) -> Handle {
        match r {
            Ok(Response::Attenuated(h)) => h,
            _ => panic!("expected an attenuation"),
        }
    }

    fn expect_delegated(r: Result<Response, Error>) -> Handle {
        match r {
            Ok(Response::Delegated(h)) => h,
            _ => panic!("expected a delegation"),
        }
    }

    #[test]
    fn positive_witness_runs() {
        assert!(successful_scenario());
    }

    #[test]
    fn revoke_witness_blocked_then_ready_runs() {
        assert!(revoke_witness_blocked_then_ready());
    }

    #[test]
    fn revoke_witness_cancel_runs() {
        assert!(revoke_witness_cancel_and_cut_before_retain());
    }

    #[test]
    fn revoke_witness_old_ticket_runs() {
        assert!(revoke_witness_old_ticket_while_occupied());
    }

    /// `Poll` matches the stored record's own observer, not only the caller's
    /// binding: a ticket naming the other fixed domain passes the caller check
    /// and is still refused while the record is occupied.
    #[test]
    fn poll_matches_the_stored_record_observer() {
        let mut d = boot();
        let root = d.root_handle();
        let child = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        let ticket = match d.root(Request::BeginRevoke {
            revoker: child,
            target: child,
            disposition: Disposition::Proceed,
        }) {
            Ok(Response::Started(t)) => t,
            _ => panic!("the cut must be admitted"),
        };
        let foreign_observer = Ticket {
            observer: DomainKey { id: DomainId::SERVICE, inc: 1 },
            ..ticket
        };
        match d.service(Request::Poll { ticket: foreign_observer }) {
            Err(Error::Stale) => {}
            _ => panic!("a ticket naming the wrong observer must be stale"),
        }
        match d.root(Request::Poll { ticket }) {
            Ok(Response::Progress(Progress::Ready)) => {}
            _ => panic!("the stored record's own ticket must poll"),
        }
    }

    #[test]
    fn public_entries_commit_once() {
        let mut d = boot();
        let root = d.root_handle();
        expect_used(d.root(Request::Use { handle: root, effect: Effect::Read }));
        let child = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        expect_used(d.root(Request::Use { handle: child, effect: Effect::Read }));
        let delegated = expect_delegated(d.root(Request::Delegate {
            parent: root,
            target: DomainId::SERVICE,
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        expect_used(d.service(Request::Use { handle: delegated, effect: Effect::Read }));
    }

    #[test]
    fn receipt_names_the_admitted_effect() {
        let mut d = boot();
        let root = d.root_handle();
        match d.root(Request::Use { handle: root, effect: Effect::Write }) {
            Ok(Response::Used(receipt)) => assert_eq!(receipt.effect(), Effect::Write),
            _ => panic!("expected an admitted write"),
        }
    }

    #[test]
    fn cross_domain_replay_is_denied() {
        let mut d = boot();
        let root = d.root_handle();
        assert!(matches!(
            d.service(Request::Use { handle: root, effect: Effect::Read }),
            Err(Error::Denied)
        ));
        let delegated = expect_delegated(d.root(Request::Delegate {
            parent: root,
            target: DomainId::SERVICE,
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        assert!(matches!(
            d.root(Request::Use { handle: delegated, effect: Effect::Read }),
            Err(Error::Denied)
        ));
        // The delegated grant has no Derive right, and the permit source is
        // Root, so a Service entry cannot re-delegate.
        assert!(matches!(
            d.service(Request::Delegate {
                parent: delegated,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn stale_and_invalid_selectors_are_denied() {
        let mut d = boot();
        let root = d.root_handle();
        let mut bad = root;
        bad.serial = 999;
        assert!(matches!(
            d.root(Request::Use { handle: bad, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        let mut bad = root;
        bad.object.inc = 999;
        assert!(matches!(
            d.root(Request::Use { handle: bad, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        let mut empty_slot = root;
        empty_slot.local = 1;
        assert!(matches!(
            d.root(Request::Use { handle: empty_slot, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        let mut out_of_range = root;
        out_of_range.local = 99;
        assert!(matches!(
            d.root(Request::Use { handle: out_of_range, effect: Effect::Read }),
            Err(Error::Invalid)
        ));
        let mut wrong_incarnation = root;
        wrong_incarnation.domain.inc = 999;
        assert!(matches!(
            d.root(Request::Use { handle: wrong_incarnation, effect: Effect::Read }),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn per_domain_geometry_and_revoke_rights() {
        // Root's namespace is exactly locals 0..3: the first two attenuations
        // take locals 1 and 2, and a selector naming local 3 is out of range.
        let mut d = boot();
        let root = d.root_handle();
        let local_one = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        let local_two = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        assert_eq!(local_one.local, 1);
        assert_eq!(local_two.local, 2);
        let mut beyond_root = root;
        beyond_root.local = ROOT_CAPACITY;
        assert!(matches!(
            d.root(Request::Use { handle: beyond_root, effect: Effect::Read }),
            Err(Error::Invalid)
        ));

        // Service's namespace is 0..2. Local 1 is the permanent reservation and
        // local 2 is out of range, rejected before the permit's destination
        // check can say `Denied`.
        let mut d2 = boot();
        let root2 = d2.root_handle();
        assert!(matches!(
            d2.root(Request::Delegate {
                parent: root2,
                target: DomainId::SERVICE,
                destination: SERVICE_CAPACITY,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Invalid)
        ));
        assert!(matches!(
            d2.root(Request::Delegate {
                parent: root2,
                target: DomainId::SERVICE,
                destination: SERVICE_RESERVED_LOCAL,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));

        // Only the bootstrap root carries `Revoke`. Attenuation can keep a right
        // the parent holds and can never add one the parent lacks.
        let mut d3 = boot();
        let root3 = d3.root_handle();
        let keeper = expect_attenuated(d3.root(Request::Attenuate {
            parent: root3,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        assert!(matches!(
            d3.root(Request::Use { handle: keeper, effect: Effect::Write }),
            Ok(Response::Used(_))
        ));
        let no_revoke = expect_attenuated(d3.root(Request::Attenuate {
            parent: root3,
            rights: Rights::USE_AND_DERIVE,
            scope: Scope::READ_WRITE,
        }));
        assert!(matches!(
            d3.root(Request::Attenuate {
                parent: no_revoke,
                rights: Rights::USE_DERIVE_AND_REVOKE,
                scope: Scope::READ_WRITE,
            }),
            Err(Error::Denied)
        ));
        // The Service permit never carries `Revoke`, even if every other right
        // would be admissible.
        assert!(matches!(
            d3.root(Request::Delegate {
                parent: root3,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights { may_use: true, may_derive: false, may_revoke: true },
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn amplification_is_denied() {
        let mut d = boot();
        let root = d.root_handle();
        let child = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        // The child has no Derive right.
        assert!(matches!(
            d.root(Request::Attenuate {
                parent: child,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        // The child's scope is read-only.
        assert!(matches!(
            d.root(Request::Use { handle: child, effect: Effect::Write }),
            Err(Error::Denied)
        ));
        // The root is full after that child.
        // One child remains admissible in the third Root local; the next one
        // finds the namespace full.
        let _second = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        assert!(matches!(
            d.root(Request::Attenuate {
                parent: root,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::NoSpace)
        ));

        // A derive-capable child with a narrower scope cannot be widened.
        let mut scoped = boot();
        let scoped_root = scoped.root_handle();
        let read_only = expect_attenuated(scoped.root(Request::Attenuate {
            parent: scoped_root,
            rights: Rights::USE_AND_DERIVE,
            scope: Scope::READ_ONLY,
        }));
        assert!(matches!(
            scoped.root(Request::Attenuate {
                parent: read_only,
                rights: Rights::USE_AND_DERIVE,
                scope: Scope::READ_WRITE,
            }),
            Err(Error::Denied)
        ));

        // A derive-capable child without Use cannot regain Use.
        let mut unusable = boot();
        let unusable_root = unusable.root_handle();
        let no_use = expect_attenuated(unusable.root(Request::Attenuate {
            parent: unusable_root,
            rights: Rights { may_use: false, may_derive: true, may_revoke: false },
            scope: Scope::READ_WRITE,
        }));
        assert!(matches!(
            unusable.root(Request::Attenuate {
                parent: no_use,
                rights: Rights::USE_AND_DERIVE,
                scope: Scope::READ_WRITE,
            }),
            Err(Error::Denied)
        ));
        // Delegation cannot widen beyond the permit's READ/USE bounds.
        assert!(matches!(
            d.root(Request::Delegate {
                parent: root,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_AND_DERIVE,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        assert!(matches!(
            d.root(Request::Delegate {
                parent: root,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_WRITE,
            }),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn derive_only_parent_cannot_spend_the_delegation_permit() {
        let mut d = boot();
        let root = d.root_handle();
        // A derive-only child is admissible as a child (the root may derive),
        // but it must not be able to mint further children or consume the
        // one-shot delegation permit: admission needs both Use and Derive.
        let derive_only = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights { may_use: false, may_derive: true, may_revoke: false },
            scope: Scope::READ_WRITE,
        }));
        let serial_before = d.core.next_serial;
        let admissions_before = d.core.admissions;
        assert!(matches!(
            d.root(Request::Delegate {
                parent: derive_only,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        // Even a rights-empty request is denied, so the permit cannot be burned
        // by a parent that cannot use the object.
        assert!(matches!(
            d.root(Request::Delegate {
                parent: derive_only,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights { may_use: false, may_derive: false, may_revoke: false },
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        assert!(!d.core.delegation_used);
        assert_eq!(d.core.next_serial, serial_before);
        assert_eq!(d.core.admissions, admissions_before);
        assert!(matches!(d.core.slots[ROOT_CAPACITY + DELEGATION_DESTINATION], SlotEntry::Empty));
        // The authorized root can still spend the permit afterwards.
        let delegated = expect_delegated(d.root(Request::Delegate {
            parent: root,
            target: DomainId::SERVICE,
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        expect_used(d.service(Request::Use { handle: delegated, effect: Effect::Read }));
    }

    #[test]
    fn cross_instance_selectors_are_stale() {
        let mut a = boot();
        let mut b = boot();
        assert!(!is_same_instance(a.core.instance, b.core.instance));
        let a_root = a.root_handle();
        let b_root = b.root_handle();
        assert!(matches!(
            b.root(Request::Use { handle: a_root, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            b.root(Request::Attenuate {
                parent: a_root,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Stale)
        ));
        // Both derive entry points, not just one, refuse a foreign parent.
        assert!(matches!(
            b.root(Request::Delegate {
                parent: a_root,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Stale)
        ));
        // Run the same attenuation on both dispatchers: the two children land in
        // the same slot with the same serial, so a foreign selector collides at a
        // live entry instead of merely dangling.
        let a_child = expect_attenuated(a.root(Request::Attenuate {
            parent: a_root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        let b_child = expect_attenuated(b.root(Request::Attenuate {
            parent: b_root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        assert_eq!(a_child.serial, b_child.serial);
        assert!(matches!(
            b.root(Request::Use { handle: a_child, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            a.root(Request::Use { handle: b_child, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        // The rejected instance did not disturb either dispatcher.
        expect_used(b.root(Request::Use { handle: b_root, effect: Effect::Read }));
        expect_used(a.root(Request::Use { handle: a_root, effect: Effect::Read }));
        assert_eq!(a.core.admissions, 1);
        assert_eq!(b.core.admissions, 1);
    }

    #[test]
    fn issuer_exhaustion_is_fail_closed() {
        use std::sync::atomic::{AtomicU64, Ordering};
        // The production counter is private to the host seam, so the rule is
        // tested against a local counter parked next to the ceiling: the last
        // id is handed out, and after that the issuer reports exhaustion and
        // leaves the counter at `u64::MAX` instead of wrapping.
        let near = AtomicU64::new(u64::MAX - 1);
        assert_eq!(host_issuer::allocate_from(&near), Some(u64::MAX - 1));
        assert_eq!(near.load(Ordering::Relaxed), u64::MAX);
        assert_eq!(host_issuer::allocate_from(&near), None);
        assert_eq!(near.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn delegation_destination_and_one_shot_are_enforced() {
        let mut d = boot();
        let root = d.root_handle();
        // Wrong destination slot.
        assert!(matches!(
            d.root(Request::Delegate {
                parent: root,
                target: DomainId::SERVICE,
                destination: 1,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        // Wrong target domain.
        assert!(matches!(
            d.root(Request::Delegate {
                parent: root,
                target: DomainId::ROOT,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        expect_delegated(d.root(Request::Delegate {
            parent: root,
            target: DomainId::SERVICE,
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        // The one permit is consumed before capacity is examined.
        assert!(matches!(
            d.root(Request::Delegate {
                parent: root,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn full_delegation_destination_reports_no_space() {
        let mut d = boot();
        let root = d.root_handle();
        // Test-only capacity setup: mark the authorized destination as
        // reserved. This is not a verified transition and creates no authority;
        // it exists so the executable NoSpace path is exercised.
        d.core.slots[ROOT_CAPACITY + DELEGATION_DESTINATION] = SlotEntry::Reserved;
        assert!(matches!(
            d.root(Request::Delegate {
                parent: root,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::NoSpace)
        ));
    }

    #[test]
    fn failed_transitions_leave_state_unchanged() {
        let mut d = boot();
        let root = d.root_handle();
        let child = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        let before = d.core.admissions;
        assert!(matches!(
            d.root(Request::Use { handle: child, effect: Effect::Write }),
            Err(Error::Denied)
        ));
        assert_eq!(d.core.admissions, before);
        assert!(matches!(
            d.root(Request::Attenuate {
                parent: child,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        assert_eq!(d.core.next_serial, 3);
    }

    #[test]
    fn manifest_inventory_is_checked() {
        let good = fixture_manifest();
        assert!(matches!(validate_manifest(&good), Ok(())));
        let mut duplicate = good;
        duplicate.service = duplicate.root;
        assert!(matches!(validate_manifest(&duplicate), Err(BootError::InvalidManifest)));
        let mut bad_destination = good;
        bad_destination.permit.destination = SERVICE_RESERVED_LOCAL;
        assert!(matches!(validate_manifest(&bad_destination), Err(BootError::InvalidManifest)));
        // The delegated permit may never exceed the root's own rights/scope.
        let mut widened_scope = good;
        widened_scope.root_scope = Scope::READ_ONLY;
        widened_scope.permit.scope = Scope::READ_WRITE;
        assert!(matches!(validate_manifest(&widened_scope), Err(BootError::InvalidManifest)));
        let mut widened_rights = good;
        widened_rights.root_rights = Rights::USE_ONLY;
        widened_rights.permit.rights = Rights::USE_AND_DERIVE;
        assert!(matches!(validate_manifest(&widened_rights), Err(BootError::InvalidManifest)));
    }

    // -----------------------------------------------------------------------
    // Revoke and retirement traces (docs/authority-revoke.md, "Host traces")
    // -----------------------------------------------------------------------

    /// Every mutable piece of core state a rejection or observation must leave
    /// exactly as it was: the counters, the permit, the whole table and both
    /// ledger slots.
    fn fingerprint(
        d: &Dispatcher,
    ) -> (u64, u64, bool, u64, [SlotEntry; TOTAL_SLOTS], Option<EffectKey>, Option<RetirementRecord>) {
        (
            d.core.next_serial,
            d.core.admissions,
            d.core.delegation_used,
            d.core.cut_revision,
            d.core.slots,
            d.core.retained,
            d.core.record,
        )
    }

    struct Forest {
        root: Handle,
        p: Handle,
        q: Handle,
        s: Handle,
    }

    /// `R -> P -> S` plus the same-object sibling `Q` of `P`: four usable slots,
    /// a common parent, a non-root cut target, its strict descendant and a
    /// sibling that the cut must not absorb. `P` keeps `Revoke`, `Q` carries
    /// `Use + Derive` only, and `S` is the Service grant delegated through the
    /// one-shot permit.
    fn forest(d: &mut Dispatcher) -> Forest {
        let root = d.root_handle();
        let p = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        let q = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_AND_DERIVE,
            scope: Scope::READ_WRITE,
        }));
        let s = expect_delegated(d.root(Request::Delegate {
            parent: p,
            target: DomainId::SERVICE,
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        Forest { root, p, q, s }
    }

    fn expect_retained(r: Result<Response, Error>) -> UseReceipt {
        match r {
            Ok(Response::Retained(receipt)) => receipt,
            _ => panic!("expected a retention"),
        }
    }

    fn expect_started(r: Result<Response, Error>) -> Ticket {
        match r {
            Ok(Response::Started(ticket)) => ticket,
            _ => panic!("expected a cut"),
        }
    }

    fn expect_progress(r: Result<Response, Error>, expected: Progress) {
        match r {
            Ok(Response::Progress(flag)) if flag == expected => {}
            _ => panic!("expected the stated progress"),
        }
    }

    /// Test-only malformed evidence: an end event for a key the provider never
    /// captured. It exists only so rejection is executable; it is not an
    /// authorized completion source and the positive paths never use it.
    fn forced_done(key: EffectKey) -> SyntheticDone {
        SyntheticDone { key }
    }

    fn held_key(d: &Dispatcher) -> EffectKey {
        match d.core.retained {
            Some(k) => k,
            None => panic!("expected a retained effect"),
        }
    }

    #[test]
    fn trace_one_cut_blocked_drain_and_unaffected_sibling() {
        let mut d = boot();
        let f = forest(&mut d);
        expect_retained(d.service(Request::Retain { handle: f.s, effect: Effect::Read }));

        // Outside the subtree: `P` cannot revoke its same-object sibling `Q`, and
        // `Q` has `Derive` but no `Revoke`, so it cannot revoke itself.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.p,
                target: f.q,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Denied)
        ));
        assert!(fingerprint(&d) == before);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.q,
                target: f.q,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Denied)
        ));
        assert!(fingerprint(&d) == before);

        // The cut: `P` revokes `P`. `S` is fenced with it and nothing is removed.
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: f.p,
            target: f.p,
            disposition: Disposition::Proceed,
        }));
        assert_eq!(d.core.cut_revision, 1);
        assert!(matches!(d.core.slots[1], SlotEntry::Grant(Grant { fenced: true, .. })));
        assert!(matches!(d.core.slots[3], SlotEntry::Grant(Grant { fenced: true, .. })));
        assert!(matches!(d.core.slots[2], SlotEntry::Grant(Grant { fenced: false, .. })));
        assert!(matches!(d.core.slots[0], SlotEntry::Grant(Grant { fenced: false, .. })));

        // The Root caller owns the record and observes it; the Service caller is
        // a different observer and is denied before the record is matched.
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);
        assert!(matches!(d.service(Request::Poll { ticket }), Err(Error::Denied)));

        // Every affected operation is stale, including delegation through the
        // fenced parent, which is rejected before the permit is examined.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Use { handle: f.p, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            d.root(Request::Attenuate {
                parent: f.p,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            d.service(Request::Use { handle: f.s, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            d.service(Request::Retain { handle: f.s, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            d.root(Request::Delegate {
                parent: f.p,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Stale)
        ));
        assert!(fingerprint(&d) == before);

        // The sibling still commits; a second retention is a capacity failure
        // while the first effect holds the only ledger slot.
        expect_used(d.root(Request::Use { handle: f.q, effect: Effect::Read }));
        assert!(matches!(
            d.root(Request::Retain { handle: f.q, effect: Effect::Read }),
            Err(Error::NoSpace)
        ));

        // One record at a time: an otherwise valid cut of the live root is busy,
        // and the unrelated live operations still commit.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.root,
                target: f.root,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Busy)
        ));
        assert!(fingerprint(&d) == before);
        expect_used(d.root(Request::Use { handle: f.root, effect: Effect::Read }));

        // A wrong completion event discharges nothing.
        let held = held_key(&d);
        let before = fingerprint(&d);
        let mut wrong_number = held;
        wrong_number.number = held.number + 1;
        assert!(matches!(d.core.deliver_done(forced_done(wrong_number)), Err(Error::Stale)));
        let mut wrong_kind = held;
        wrong_kind.kind = Effect::Write;
        assert!(matches!(d.core.deliver_done(forced_done(wrong_kind)), Err(Error::Stale)));
        assert!(fingerprint(&d) == before);

        // Stopping observation is not completion: the saved ticket still polls
        // and finalization still reports the pending obligation.
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);
        assert_eq!(d.finalize(ticket), Ok(Completion::Pending));
        assert!(fingerprint(&d) == before);

        // The Root namespace is genuinely full: attenuation has nowhere to go
        // while the fenced slot stays occupied.
        assert!(matches!(
            d.root(Request::Attenuate {
                parent: f.root,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::NoSpace)
        ));
        assert!(fingerprint(&d) == before);
    }

    #[test]
    fn install_beneath_an_outstanding_cut_keeps_the_cut_exact() {
        let mut d = boot();
        let root = d.root_handle();
        let p = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        expect_retained(d.root(Request::Retain { handle: p, effect: Effect::Read }));
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: p,
            target: p,
            disposition: Disposition::Proceed,
        }));

        // A live branch outside the cut can still derive. The fresh child lands
        // in the third Root local, outside the cut: it is unfenced and usable,
        // because the record owns exactly `P`'s lineage, not the whole table.
        let sibling = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_AND_DERIVE,
            scope: Scope::READ_WRITE,
        }));
        assert!(matches!(
            d.core.slots[1],
            SlotEntry::Grant(Grant { fenced: true, .. })
        ));
        assert!(matches!(
            d.core.slots[2],
            SlotEntry::Grant(Grant { fenced: false, .. })
        ));
        expect_used(d.root(Request::Use { handle: sibling, effect: Effect::Read }));
        assert!(matches!(
            d.root(Request::Use { handle: p, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);

        // The retained activity through the cut target ends, and only then can
        // the finalization remove exactly the cut and leave the new incarnation.
        assert_eq!(d.deliver_done(), Ok(()));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));
        assert!(matches!(d.core.slots[1], SlotEntry::Empty));
        assert!(matches!(
            d.core.slots[2],
            SlotEntry::Grant(Grant { fenced: false, .. })
        ));
        assert!(d.core.record.is_none());
        expect_used(d.root(Request::Use { handle: sibling, effect: Effect::Read }));
        assert!(matches!(d.root(Request::Poll { ticket }), Err(Error::Stale)));
    }

    #[test]
    fn trace_two_exact_completion_and_same_slot_reuse() {
        let mut d = boot();
        let f = forest(&mut d);
        expect_retained(d.service(Request::Retain { handle: f.s, effect: Effect::Read }));
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: f.p,
            target: f.p,
            disposition: Disposition::Proceed,
        }));
        let cut_state = fingerprint(&d);
        let held = held_key(&d);

        // Nothing but the exact key ends the activity.
        let mut wrong_instance = held;
        wrong_instance.instance = InstanceId { bits: d.core.instance.bits.wrapping_add(997) };
        assert!(matches!(d.core.deliver_done(forced_done(wrong_instance)), Err(Error::Stale)));
        let mut wrong_serial = held;
        wrong_serial.grant.serial = held.grant.serial + 1;
        assert!(matches!(d.core.deliver_done(forced_done(wrong_serial)), Err(Error::Stale)));
        let mut wrong_object = held;
        wrong_object.object.id = held.object.id.wrapping_add(1);
        assert!(matches!(d.core.deliver_done(forced_done(wrong_object)), Err(Error::Stale)));
        let mut wrong_kind = held;
        wrong_kind.kind = Effect::Write;
        assert!(matches!(d.core.deliver_done(forced_done(wrong_kind)), Err(Error::Stale)));
        assert!(fingerprint(&d) == cut_state);
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);

        // The provider's own captured evidence ends exactly that activity.
        assert_eq!(d.deliver_done(), Ok(()));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);
        assert!(d.core.retained.is_none());

        // The freed ledger slot accepts one unrelated effect, and replaying the
        // old event leaves that new effect holding the slot.
        expect_retained(d.root(Request::Retain { handle: f.q, effect: Effect::Read }));
        let q_key = held_key(&d);
        assert!(matches!(d.core.deliver_done(forced_done(held)), Err(Error::Stale)));
        assert!(d.core.retained == Some(q_key));

        // A foreign select is refused before the slot is read: while `S` is live
        // the Root caller is already denied, and the removal below does not
        // change that answer.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Use { handle: f.s, effect: Effect::Read }),
            Err(Error::Denied)
        ));
        assert!(fingerprint(&d) == before);

        // Finalize the original ticket: exactly `P` and `S` are removed, the
        // record is consumed and `Q` with its own effect survives.
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));
        assert!(matches!(d.core.slots[1], SlotEntry::Empty));
        assert!(matches!(d.core.slots[3], SlotEntry::Empty));
        assert!(matches!(d.core.slots[2], SlotEntry::Grant(_)));
        assert!(d.core.record.is_none());
        expect_used(d.root(Request::Use { handle: f.q, effect: Effect::Read }));
        assert!(matches!(d.finalize(ticket), Err(Error::Stale)));

        // After the removal the same foreign select is still denied, so the
        // answer does not depend on occupancy: a removed slot is not an oracle.
        // The Service caller's own selector for the removed grant goes stale.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Use { handle: f.s, effect: Effect::Read }),
            Err(Error::Denied)
        ));
        assert!(matches!(
            d.service(Request::Use { handle: f.s, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(fingerprint(&d) == before);

        // Re-attenuating into the freed Root local mints a fresh incarnation: the
        // old selector is stale and the replacement works with a new serial.
        let p2 = expect_attenuated(d.root(Request::Attenuate {
            parent: f.root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        assert_eq!(p2.local, f.p.local);
        assert!(p2.serial != f.p.serial);
        assert!(matches!(
            d.root(Request::Use { handle: f.p, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        expect_used(d.root(Request::Use { handle: p2, effect: Effect::Read }));

        // The one permit stays spent although the Service destination is empty.
        assert!(matches!(
            d.root(Request::Delegate {
                parent: p2,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));

        // A second cut with only `Q`'s effect outstanding is ready from the
        // start: that effect's dependency is outside the new affected set.
        let ticket2 = expect_started(d.root(Request::BeginRevoke {
            revoker: f.root,
            target: p2,
            disposition: Disposition::Proceed,
        }));
        assert_eq!(d.core.cut_revision, 2);
        expect_progress(d.root(Request::Poll { ticket: ticket2 }), Progress::Ready);

        // The superseded ticket no longer names the current record, while the
        // record is still occupied.
        let before = fingerprint(&d);
        assert!(matches!(d.root(Request::Poll { ticket }), Err(Error::Stale)));
        assert!(matches!(d.finalize(ticket), Err(Error::Stale)));
        let mut wrong_revision = ticket2;
        wrong_revision.revision = ticket2.revision + 1;
        assert!(matches!(d.root(Request::Poll { ticket: wrong_revision }), Err(Error::Stale)));
        assert!(matches!(d.finalize(wrong_revision), Err(Error::Stale)));
        assert!(fingerprint(&d) == before);

        // One finalization; the duplicate is stale and changes nothing.
        assert_eq!(d.finalize(ticket2), Ok(Completion::Completed));
        let done = fingerprint(&d);
        assert!(matches!(d.finalize(ticket2), Err(Error::Stale)));
        assert!(fingerprint(&d) == done);

        // `Q`'s live effect still holds the only ledger slot, and its own exact
        // event releases it for a new retention.
        assert!(matches!(
            d.root(Request::Retain { handle: f.q, effect: Effect::Read }),
            Err(Error::NoSpace)
        ));
        assert_eq!(d.deliver_done(), Ok(()));
        expect_retained(d.root(Request::Retain { handle: f.q, effect: Effect::Read }));
    }

    #[test]
    fn trace_three_cancellation_and_ready_cut() {
        let mut d = boot();
        let root = d.root_handle();
        let p = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        expect_retained(d.root(Request::Retain { handle: p, effect: Effect::Read }));

        // Pre-commit cancellation leaves the whole state as it was.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: p,
                target: p,
                disposition: Disposition::CancelBeforeCommit,
            }),
            Err(Error::Cancelled)
        ));
        assert!(fingerprint(&d) == before);

        // The still-live target keeps its authority under fresh checks.
        expect_used(d.root(Request::Use { handle: p, effect: Effect::Read }));
        let child = expect_attenuated(d.root(Request::Attenuate {
            parent: p,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        expect_used(d.root(Request::Use { handle: child, effect: Effect::Read }));

        // An effect that ends before its cut leaves a cut that is ready at once.
        assert_eq!(d.deliver_done(), Ok(()));
        assert!(d.core.retained.is_none());
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: p,
            target: p,
            disposition: Disposition::Proceed,
        }));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);

        // A fenced target with an empty ledger slot is stale, not out of space.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Retain { handle: p, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(fingerprint(&d) == before);

        // The cut is finalized without delivering anything: no obligation was
        // recorded, so the target and its child are removed and the ticket dies.
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));
        assert!(matches!(d.core.slots[1], SlotEntry::Empty));
        assert!(matches!(d.core.slots[2], SlotEntry::Empty));
        assert!(matches!(
            d.root(Request::Use { handle: p, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            d.root(Request::Use { handle: child, effect: Effect::Read }),
            Err(Error::Stale)
        ));
    }

    #[test]
    fn trace_three_whole_root_cut_and_no_resurrection() {
        let mut d = boot();
        let f = forest(&mut d);
        expect_retained(d.service(Request::Retain { handle: f.s, effect: Effect::Read }));
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: f.root,
            target: f.root,
            disposition: Disposition::Proceed,
        }));

        // Every descendant is fenced with the root, across both holders.
        for i in 0..TOTAL_SLOTS {
            match d.core.slots[i] {
                SlotEntry::Grant(g) => assert!(g.fenced),
                _ => assert_eq!(i, TOTAL_SLOTS - 1),
            }
        }
        assert!(matches!(
            d.root(Request::Use { handle: f.q, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            d.service(Request::Use { handle: f.s, effect: Effect::Read }),
            Err(Error::Stale)
        ));

        // No live revoker is needed to observe, complete or finalize.
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);
        assert_eq!(d.deliver_done(), Ok(()));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));

        // The object keeps no live grant, the original selector stays stale, and
        // a different host instance does not resurrect it.
        for i in 0..TOTAL_SLOTS {
            assert!(matches!(d.core.slots[i], SlotEntry::Empty | SlotEntry::Reserved));
        }
        let root = d.root_handle();
        assert!(matches!(
            d.root(Request::Use { handle: root, effect: Effect::Read }),
            Err(Error::Stale)
        ));
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: root,
                target: root,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Stale)
        ));
        let mut other = boot();
        expect_used(other.root(Request::Use { handle: other.root_handle(), effect: Effect::Read }));
        assert!(matches!(
            other.root(Request::Use { handle: root, effect: Effect::Read }),
            Err(Error::Stale)
        ));
    }

    #[test]
    fn trace_three_named_targets_and_revoker_authority() {
        let mut d = boot();
        let f = forest(&mut d);
        expect_retained(d.service(Request::Retain { handle: f.s, effect: Effect::Read }));

        // `S` is a genuine descendant of the live root, but it is a Service
        // grant: a Root caller naming it as a target is denied before any slot
        // lookup, whatever its local bits or state are.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.root,
                target: f.s,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Denied)
        ));
        let mut wrong_local = f.s;
        wrong_local.local = SERVICE_CAPACITY + 1;
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.root,
                target: wrong_local,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Denied)
        ));
        let mut wrong_serial = f.s;
        wrong_serial.serial = f.s.serial + 7;
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.root,
                target: wrong_serial,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Denied)
        ));
        // A foreign instance is stale before the domain check.
        let mut foreign = f.s;
        foreign.instance = InstanceId { bits: d.core.instance.bits.wrapping_add(7) };
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.root,
                target: foreign,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Stale)
        ));
        assert!(fingerprint(&d) == before);

        // The root targets its proper local descendant `P`: `S` is fenced too,
        // so the subtree closure crosses the holder boundary.
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: f.root,
            target: f.p,
            disposition: Disposition::Proceed,
        }));
        assert!(matches!(d.core.slots[1], SlotEntry::Grant(Grant { fenced: true, .. })));
        assert!(matches!(d.core.slots[3], SlotEntry::Grant(Grant { fenced: true, .. })));
        assert!(matches!(d.core.slots[2], SlotEntry::Grant(Grant { fenced: false, .. })));

        let before = fingerprint(&d);
        // `R` stays live throughout, yet naming the fenced `S` is still denied:
        // the target must resolve in the caller's namespace, not merely exist.
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.root,
                target: f.s,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Denied)
        ));
        assert!(fingerprint(&d) == before);
        assert_eq!(d.finalize(ticket), Ok(Completion::Pending));
        assert_eq!(d.deliver_done(), Ok(()));
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));
        assert!(matches!(d.core.slots[3], SlotEntry::Empty));

        // Even without a live record or a Service occupant, the same foreign
        // target is denied with no change. `R` is still a live revoker.
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: f.root,
                target: f.s,
                disposition: Disposition::Proceed,
            }),
            Err(Error::Denied)
        ));
        assert!(fingerprint(&d) == before);
    }

    #[test]
    fn trace_four_exhausted_counters_keep_accepted_work_alive() {
        // Boundary fixture, not a public trace: the counters are parked at their
        // last issuable value directly, which no host run reaches. The claim is
        // about the state machine, not about 2^64 admissions.
        let mut d = boot();
        let root = d.root_handle();
        let p = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        expect_retained(d.root(Request::Retain { handle: p, effect: Effect::Read }));
        d.core.admissions = u64::MAX;

        // The accepted obligation is still exactly completable.
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: p,
            target: p,
            disposition: Disposition::Proceed,
        }));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);
        assert_eq!(d.deliver_done(), Ok(()));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));

        // Exhaustion refuses every fresh number with no state change, and an
        // exhausted counter strands nothing already accepted.
        let child = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Use { handle: child, effect: Effect::Read }),
            Err(Error::NoSpace)
        ));
        assert!(matches!(
            d.root(Request::Retain { handle: child, effect: Effect::Read }),
            Err(Error::NoSpace)
        ));
        assert!(fingerprint(&d) == before);
        d.core.cut_revision = u64::MAX;
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: root,
                target: child,
                disposition: Disposition::Proceed,
            }),
            Err(Error::NoSpace)
        ));
        assert!(fingerprint(&d) == before);
    }

    /// The last issuable value of each counter is consumed by a real transition,
    /// not planted: the counter is parked one short, the transition takes exactly
    /// that value, and the next request is refused with the whole state unchanged.
    /// Parking is upward only, so every live grant still sits below the next
    /// serial, every receipt below the admissions counter and every record at or
    /// below the revision counter.
    #[test]
    fn trace_four_last_issuable_counter_values_are_exact() {
        // Serials: an attenuation at `u64::MAX - 1` mints the last serial and
        // leaves a free local, so the next attenuation is refused by the counter
        // alone. The last-minted grant is fully usable.
        let mut d = boot();
        let root = d.root_handle();
        d.core.next_serial = u64::MAX - 1;
        let last = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        assert!(last.serial == u64::MAX - 1);
        assert!(d.core.next_serial == u64::MAX);
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Attenuate {
                parent: root,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::NoSpace)
        ));
        assert!(fingerprint(&d) == before);
        expect_used(d.root(Request::Use { handle: last, effect: Effect::Read }));

        // Admissions: the last retained use commits as the final admission, and
        // every fresh admission is refused afterwards. The accepted activity is
        // still exactly completable, because cleanup allocates no admission.
        let mut d = boot();
        let root = d.root_handle();
        let p = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        d.core.admissions = u64::MAX - 1;
        expect_retained(d.root(Request::Retain { handle: p, effect: Effect::Read }));
        assert!(d.core.admissions == u64::MAX);
        assert!(held_key(&d).number == u64::MAX);
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Use { handle: root, effect: Effect::Read }),
            Err(Error::NoSpace)
        ));
        assert!(matches!(
            d.root(Request::Retain { handle: p, effect: Effect::Read }),
            Err(Error::NoSpace)
        ));
        assert!(fingerprint(&d) == before);
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: p,
            target: p,
            disposition: Disposition::Proceed,
        }));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);
        assert_eq!(d.deliver_done(), Ok(()));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));

        // Cut revisions: the last revision is taken by a real cut, which
        // completes with no outstanding activity, and the next cut is refused
        // once the record is gone.
        let mut d = boot();
        let root = d.root_handle();
        let p = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        d.core.cut_revision = u64::MAX - 1;
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: root,
            target: p,
            disposition: Disposition::Proceed,
        }));
        assert!(ticket.revision == u64::MAX);
        assert!(d.core.cut_revision == u64::MAX);
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));
        assert!(matches!(d.core.slots[1], SlotEntry::Empty));
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::BeginRevoke {
                revoker: root,
                target: root,
                disposition: Disposition::Proceed,
            }),
            Err(Error::NoSpace)
        ));
        assert!(fingerprint(&d) == before);
    }

    #[test]
    fn trace_three_blocked_delegation_after_a_cut() {
        let mut d = boot();
        let f = forest(&mut d);
        expect_retained(d.service(Request::Retain { handle: f.s, effect: Effect::Read }));
        expect_started(d.root(Request::BeginRevoke {
            revoker: f.p,
            target: f.p,
            disposition: Disposition::Proceed,
        }));
        // The permit was spent by this forest, so the fenced-parent rejection is
        // the only answer: delegation from a fenced parent is stale and consumes
        // nothing further.
        assert!(d.core.delegation_used);
        assert!(matches!(
            d.root(Request::Delegate {
                parent: f.p,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Stale)
        ));
    }

    /// The same refusal, but from a cut that left the one delegation permit
    /// unspent: a fenced parent cannot consume it, and the live Root still can
    /// while the cut is pending.
    #[test]
    fn trace_three_unspent_permit_survives_a_pending_cut() {
        let mut d = boot();
        let root = d.root_handle();
        let p = expect_attenuated(d.root(Request::Attenuate {
            parent: root,
            rights: Rights::USE_DERIVE_AND_REVOKE,
            scope: Scope::READ_WRITE,
        }));
        expect_retained(d.root(Request::Retain { handle: p, effect: Effect::Read }));
        let ticket = expect_started(d.root(Request::BeginRevoke {
            revoker: p,
            target: p,
            disposition: Disposition::Proceed,
        }));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);

        // This cut needed no delegation, so the permit is still unspent. A
        // fenced parent is stale before the permit is examined and consumes
        // nothing, and the cut state is exactly as the cut left it.
        assert!(!d.core.delegation_used);
        let before = fingerprint(&d);
        assert!(matches!(
            d.root(Request::Delegate {
                parent: p,
                target: DomainId::SERVICE,
                destination: DELEGATION_DESTINATION,
                rights: Rights::USE_ONLY,
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Stale)
        ));
        assert!(fingerprint(&d) == before);

        // The live Root can spend the permit while the cut is pending: the
        // destination lies outside the cut's lineage and the permit is not part
        // of the record, so the install leaves the record, its revision and its
        // fenced target exactly as they were.
        let s = expect_delegated(d.root(Request::Delegate {
            parent: root,
            target: DomainId::SERVICE,
            destination: DELEGATION_DESTINATION,
            rights: Rights::USE_ONLY,
            scope: Scope::READ_ONLY,
        }));
        assert!(d.core.delegation_used);
        assert_eq!(d.core.cut_revision, 1);
        assert!(matches!(
            d.core.slots[1],
            SlotEntry::Grant(Grant { fenced: true, .. })
        ));
        assert!(matches!(
            d.core.slots[3],
            SlotEntry::Grant(Grant { fenced: false, .. })
        ));
        // The cut still blocks on the retained activity through its target.
        expect_progress(d.root(Request::Poll { ticket }), Progress::Pending);
        expect_used(d.service(Request::Use { handle: s, effect: Effect::Read }));

        // The retained activity ends, the pending cut becomes ready and removes
        // exactly its own target. The delegation installed beneath the cut is
        // outside it and survives.
        assert_eq!(d.deliver_done(), Ok(()));
        expect_progress(d.root(Request::Poll { ticket }), Progress::Ready);
        assert_eq!(d.finalize(ticket), Ok(Completion::Completed));
        assert!(matches!(d.core.slots[1], SlotEntry::Empty));
        assert!(matches!(d.core.slots[3], SlotEntry::Grant(_)));
        expect_used(d.service(Request::Use { handle: s, effect: Effect::Read }));
    }
}
