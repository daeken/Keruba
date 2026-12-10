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
//!   selectors, rights/scope amplification and missing capacity.
//!
//! Not in this slice: revocation, admission fencing, retirement tickets,
//! outstanding-effect ledgers, cancellation, address spaces, or any hardware
//! claim. See `docs/authority-slice.md` for the evidence and trust inventory.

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

/// C1-C3 outcomes used by this slice. `Busy`, `Cancelled` and `Unsupported` are
/// defined for the contract but unreachable here: there is no concurrent
/// operation, no cancellation path, and the only entry class is `Core`.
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

#[derive(Clone, Copy)]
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

/// The one bootstrap reservation keeps its exact place.
spec fn reserved_wf(c: &Core, i: int) -> bool {
    slot_is_reserved(c, i) ==> i == base(c.manifest.service.id) + SERVICE_RESERVED_LOCAL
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

/// The bootstrap root is always placed, at its fixed slot, with the manifest's
/// root rights. Its `fenced` bit is the only part a cut may change.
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
        None => false,
    }
}

/// Bounded traversal of the exact parent chain. `fuel` is the table size, which
/// bounds every chain because serials strictly decrease along it.
spec fn reaches(c: &Core, anc: GrantKey, k: GrantKey, fuel: nat) -> bool
    decreases fuel
{
    if fuel == 0 {
        false
    } else if same_key(k, anc) {
        true
    } else {
        match key_resolve(c, k) {
            Some(g) => match g.parent {
                Some(p) => reaches(c, anc, p, (fuel - 1) as nat),
                None => false,
            },
            None => false,
        }
    }
}

spec fn descendant_or_self(c: &Core, anc: GrantKey, k: GrantKey) -> bool {
    reaches(c, anc, k, TOTAL_SLOTS as nat)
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

/// Every affected key resolves to a fenced grant and lies in the target's
/// lineage; no sibling is absorbed.
spec fn affected_wf(c: &Core, r: RetirementRecord, i: int) -> bool {
    match r.affected[i] {
        None => true,
        Some(k) => {
            &&& match key_resolve(c, k) {
                Some(g) => g.fenced,
                None => false,
            }
            &&& descendant_or_self(c, r.target, k)
        },
    }
}

/// A retained activity always names an exact grant that still exists and whose
/// scope admitted the effect.
spec fn retained_key_wf(c: &Core, k: EffectKey) -> bool {
    &&& same_instance(k.instance, c.instance)
    &&& same_object(k.object, c.manifest.object)
    &&& k.number != 0
    &&& k.number <= c.admissions
    &&& match key_resolve(c, k.grant) {
        Some(g) => g.scope.allows(k.kind),
        None => false,
    }
}

/// The record and the retained slot agree about the one retired activity.
spec fn dependency_wf(c: &Core, r: RetirementRecord) -> bool {
    match r.dependency {
        None => match c.retained {
            None => true,
            Some(k) => retained_key_wf(c, k) && !in_affected(r, k.grant),
        },
        Some(d) => {
            &&& same_instance(d.key.instance, c.instance)
            &&& same_object(d.key.object, c.manifest.object)
            &&& d.key.number != 0
            &&& d.key.number <= c.admissions
            &&& match key_resolve(c, d.key.grant) {
                Some(g) => g.scope.allows(d.key.kind),
                None => false,
            }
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

/// The inductive invariant preserved by every enabled transition from the
/// checked initial state.
spec fn inv(c: &Core) -> bool {
    &&& c.boot_id == BOOT_ID
    &&& base(c.manifest.root.id) == 0
    &&& base(c.manifest.service.id) == ROOT_CAPACITY as int
    &&& domain_capacity(c.manifest.root.id) == ROOT_CAPACITY as int
    &&& domain_capacity(c.manifest.service.id) == SERVICE_CAPACITY as int
    &&& c.next_serial != 0
    &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] placed_wf(c, i))
    &&& (forall|i: int| 0 <= i < TOTAL_SLOTS ==> #[trigger] reserved_wf(c, i))
    &&& link_wf(c)
    &&& live_wf(c)
    &&& serials_distinct(c)
    &&& root_placed(c)
    &&& ledger_wf(c)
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

spec fn use_admitted(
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
            &&& same_effect_key_option(new.retained, old.retained)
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

    fn dispatch(&mut self, ctx: &AuthCtx, request: Request) -> (r: Result<Response, Error>) {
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

pub enum Request {
    Use { handle: Handle, effect: Effect },
    Attenuate { parent: Handle, rights: Rights, scope: Scope },
    Delegate { parent: Handle, target: DomainId, destination: usize, rights: Rights, scope: Scope },
}

pub enum Response {
    Used(UseReceipt),
    Attenuated(Handle),
    Delegated(Handle),
}

/// The host model's composition-root entry. It installs the fixed synthetic
/// manifest through the private one-time token; it takes no caller-supplied
/// manifest, domain, object or rights. In an image the C1 entry calls this once.
pub struct Dispatcher {
    core: Core,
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
    pub fn root(&mut self, request: Request) -> (r: Result<Response, Error>) {
        let ctx = AuthCtx {
            instance: self.core.instance,
            boot_id: self.core.boot_id,
            domain: self.core.manifest.root,
            class: ExecClass::CORE,
        };
        self.core.dispatch(&ctx, request)
    }

    /// The fixed `Service` entry. No initial service grant exists; the service
    /// can act only through a handle explicitly delegated to it.
    pub fn service(&mut self, request: Request) -> (r: Result<Response, Error>) {
        let ctx = AuthCtx {
            instance: self.core.instance,
            boot_id: self.core.boot_id,
            domain: self.core.manifest.service,
            class: ExecClass::CORE,
        };
        self.core.dispatch(&ctx, request)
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
            Ok(d) => is_booted(&d.core, &fixture_manifest_spec(), InstanceId { bits }),
            Err(_) => true,
        },
{
    let instance = InstanceId { bits };
    match boot_core(instance) {
        Ok(core) => Ok(Dispatcher { core }),
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Invariant proofs: boot establishes it, enabled transitions preserve it
// ---------------------------------------------------------------------------

/// The checked initial state satisfies the invariant.
proof fn inv_at_boot(c: &Core, m: &Manifest, instance: InstanceId)
    requires is_booted(c, m, instance)
    ensures inv(c)
{
    assert(c.boot_id == BOOT_ID);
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
proof fn reaches_unchanged(old: &Core, new: &Core, idx: int, anc: GrantKey, k: GrantKey, fuel: nat)
    requires
        only_slot_changed(old.slots@, new.slots@, idx),
        same_instance(new.instance, old.instance),
        old.slots[idx] == SlotEntry::Empty,
        reaches(old, anc, k, fuel),
    ensures reaches(new, anc, k, fuel)
    decreases fuel
{
    if fuel == 0 {
    } else if same_key(k, anc) {
    } else {
        match key_resolve(old, k) {
            Some(g) => {
                assert(same_instance(k.instance, old.instance));
                assert(grant_at_is_some(old, k.domain.id, k.local));
                resolve_unchanged(old, new, idx, k);
                assert(key_resolve(new, k) == Some(g));
                match g.parent {
                    Some(p) => {
                        reaches_unchanged(old, new, idx, anc, p, (fuel - 1) as nat);
                    },
                    None => {},
                }
            },
            None => {},
        }
    }
}

/// Traversal only compares the ancestor key by `same_key`, so equal ancestors
/// give equal traversal.
proof fn reaches_anc_same_key(c: &Core, a1: GrantKey, a2: GrantKey, k: GrantKey, fuel: nat)
    requires same_key(a1, a2)
    ensures reaches(c, a1, k, fuel) == reaches(c, a2, k, fuel)
    decreases fuel
{
    if fuel == 0 {
    } else if same_key(k, a1) {
        assert(same_key(k, a2));
    } else {
        assert(!same_key(k, a2));
        match key_resolve(c, k) {
            Some(g) => match g.parent {
                Some(p) => {
                    reaches_anc_same_key(c, a1, a2, p, (fuel - 1) as nat);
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
                            reaches_anc_same_key(old, r_old.target, r_new.target, k, TOTAL_SLOTS as nat);
                            assert(descendant_or_self(old, r_new.target, k));
                            reaches_unchanged(old, new, idx, r_new.target, k, TOTAL_SLOTS as nat);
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
proof fn install_preserves_inv(old: &Core, new: &Core, idx: int, g: Grant)
    requires
        inv(old),
        installs_child(old, new, idx, g),
        child_link_ok(old, g),
        !g.fenced,
        same_domain(g.holder, old.manifest.root) || same_domain(g.holder, old.manifest.service),
        base(g.holder.id) + (g.local as int) == idx,
        (g.local as int) < domain_capacity(g.holder.id),
        same_object(g.object, old.manifest.object),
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

    // The one bootstrap reservation keeps its exact place.
    assert forall|i: int| 0 <= i < TOTAL_SLOTS implies #[trigger] reserved_wf(new, i) by {
        if i == idx {
            assert(!slot_is_reserved(new, i));
        } else {
            assert(new.slots[i] == old.slots[i]);
            assert(slot_is_reserved(new, i) == slot_is_reserved(old, i));
            assert(reserved_wf(old, i));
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
        assert(grant_at(old, old.manifest.root.id, 0) == grant_at(new, old.manifest.root.id, 0)) by {
            slot_grant_untouched(old, new, idx, 0);
        }
        assert(idx != 0) by {
            if idx == 0 {
                assert(old.slots[0] == SlotEntry::Empty);
                match grant_at(old, old.manifest.root.id, 0) {
                    Some(_) => {},
                    None => {},
                }
                assert(false);
            }
        }
    }

    // The retirement ledger.
    if record_is_none(old.record) {
        install_ledger_empty(old, new, idx, g);
    } else {
        assert(record_is_some(old.record));
        install_ledger_record(old, new, idx, g);
    }
}

// ---------------------------------------------------------------------------
/// Bridge from a real install to the invariant lemma: the proved success frame
/// of `attenuate`/`delegate` supplies every input `install_preserves_inv`
/// needs. Nothing here is assumed -- each fact is read off the transition's own
/// postcondition, so the invariant is exercised by the executable transitions
/// rather than only by a hand-written `installs_child` hypothesis.
proof fn exec_install_preserves_inv(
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
        child_installed(new, h, parent, holder, rights, scope),
        old_parent_ok(old, parent, rights, scope),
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
            install_preserves_inv(old, new, idx, g);
        },
        None => { assert(false); }
    }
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
}
