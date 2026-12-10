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

/// Grant slots per fixture domain. The table is a single four-entry array:
/// `Root` owns locals `0..2`, `Service` owns locals `2..4` (global indices).
pub const DOMAIN_CAPACITY: usize = 2;
pub const TOTAL_SLOTS: usize = 2 * DOMAIN_CAPACITY;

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

/// Explicit use/derive rights. `Revoke` is intentionally absent in this
/// increment; revocation is the next slice and must add its own right and
/// admission-fence checks rather than reusing `Derive`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Rights {
    pub may_use: bool,
    pub may_derive: bool,
}

impl Rights {
    pub const USE_ONLY: Rights = Rights { may_use: true, may_derive: false };
    pub const USE_AND_DERIVE: Rights = Rights { may_use: true, may_derive: true };

    pub open spec fn subset_of(self, other: Rights) -> bool {
        (!self.may_use || other.may_use) && (!self.may_derive || other.may_derive)
    }

    pub open spec fn same(self, other: Rights) -> bool {
        self.may_use == other.may_use && self.may_derive == other.may_derive
    }

    fn is_subset_of(self, other: Rights) -> (r: bool)
        ensures r == self.subset_of(other)
    {
        (!self.may_use || other.may_use) && (!self.may_derive || other.may_derive)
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
    object: ObjectKey,
    parent: Option<GrantKey>,
    rights: Rights,
    scope: Scope,
    serial: u64,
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
    &&& m.permit.destination < DOMAIN_CAPACITY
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
    if m.permit.destination != DELEGATION_DESTINATION || m.permit.destination >= DOMAIN_CAPACITY {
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
        root_rights: Rights::USE_AND_DERIVE,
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
        root_rights: Rights::USE_AND_DERIVE,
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
        assert(service_base == 2);
        assert(root_base < TOTAL_SLOTS);
        assert(service_base + SERVICE_RESERVED_LOCAL < TOTAL_SLOTS);

        let mut slots: [SlotEntry; TOTAL_SLOTS] = [
            SlotEntry::Empty,
            SlotEntry::Empty,
            SlotEntry::Empty,
            SlotEntry::Empty,
        ];
        slots[root_base] = SlotEntry::Grant(Grant {
            holder: m.root,
            object: m.object,
            parent: None,
            rights: m.root_rights,
            scope: m.root_scope,
            serial: FIRST_ROOT_SERIAL,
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

struct Core {
    instance: InstanceId,
    manifest: Manifest,
    boot_id: u64,
    slots: [SlotEntry; TOTAL_SLOTS],
    next_serial: u64,
    admissions: u64,
    delegation_used: bool,
}

spec fn base(d: DomainId) -> int {
    if d.bits == DomainId::ROOT.bits { 0 } else { 2 }
}

fn base_exec(d: DomainId) -> (r: usize)
    ensures r as int == base(d)
{
    if d.bits == DomainId::ROOT.bits { 0 } else { 2 }
}

spec fn grant_at(c: &Core, d: DomainId, local: usize) -> Option<Grant> {
    if local < DOMAIN_CAPACITY {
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
                &&& g.rights.same(rights)
                &&& g.scope.same(scope)
                &&& g.rights.subset_of(pg.rights)
                &&& g.scope.subset_of(pg.scope)
                &&& same_object(g.object, pg.object)
                &&& parent_is(g, GrantKey {
                    instance: parent.instance,
                    domain: parent.domain,
                    local: parent.local,
                    serial: parent.serial,
                })
                &&& g.serial == h.serial
            },
            None => false,
        },
        None => false,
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

spec fn has_free_local(c: &Core, d: DomainId) -> bool {
    slot_empty(c, base(d)) || slot_empty(c, base(d) + 1)
}

spec fn root_grant(m: &Manifest) -> Grant {
    Grant {
        holder: m.root,
        object: m.object,
        parent: None,
        rights: m.root_rights,
        scope: m.root_scope,
        serial: FIRST_ROOT_SERIAL,
    }
}

/// The exact checked initial state. The non-vacuity witness uses this to show
/// the fixed manifest's first use, attenuation and delegation are admissible.
spec fn is_booted(c: &Core, m: &Manifest, instance: InstanceId) -> bool {
    &&& same_instance(c.instance, instance)
    &&& c.manifest == *m
    &&& c.boot_id == BOOT_ID
    &&& base(m.root.id) == 0
    &&& base(m.service.id) == 2
    &&& grant_at(c, m.root.id, 0) == Some(root_grant(m))
    &&& c.slots[1] == SlotEntry::Empty
    &&& c.slots[2] == SlotEntry::Empty
    &&& c.slots[2 + SERVICE_RESERVED_LOCAL] == SlotEntry::Reserved
    &&& c.next_serial == FIRST_FREE_SERIAL
    &&& c.admissions == 0
    &&& !c.delegation_used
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
    &&& h.local < DOMAIN_CAPACITY
    &&& match grant_at(c, h.domain.id, h.local) {
        Some(g) => {
            &&& h.serial == g.serial
            &&& same_object(h.object, g.object)
            &&& same_domain(g.holder, ctx.domain)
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
    &&& parent.local < DOMAIN_CAPACITY
    &&& match grant_at(c, parent.domain.id, parent.local) {
        Some(pg) => {
            &&& parent.serial == pg.serial
            &&& same_object(parent.object, pg.object)
            &&& same_domain(pg.holder, ctx.domain)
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
    &&& parent.local < DOMAIN_CAPACITY
    &&& match grant_at(c, parent.domain.id, parent.local) {
        Some(pg) => {
            &&& parent.serial == pg.serial
            &&& same_object(parent.object, pg.object)
            &&& same_domain(pg.holder, ctx.domain)
            &&& pg.rights.may_use
            &&& pg.rights.may_derive
            &&& rights.subset_of(pg.rights)
            &&& scope.subset_of(pg.scope)
            &&& same_domain(c.manifest.permit.source, ctx.domain)
            &&& target.bits == c.manifest.permit.target.id.bits
            &&& destination < DOMAIN_CAPACITY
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
        },
        None => false,
    }
}

impl Core {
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
        if h.local >= DOMAIN_CAPACITY {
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
                    &&& same_instance(final(self).instance, old(self).instance)
                    &&& final(self).manifest == old(self).manifest
                    &&& final(self).boot_id == old(self).boot_id
                    &&& h.serial == old(self).next_serial
                    &&& final(self).next_serial == old(self).next_serial + 1
                    &&& final(self).admissions == old(self).admissions
                    &&& final(self).delegation_used == old(self).delegation_used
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
        if parent.local >= DOMAIN_CAPACITY {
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
        assert(base + 1 < TOTAL_SLOTS);
        let local = match self.slots[base] {
            SlotEntry::Empty => 0,
            _ => match self.slots[base + 1] {
                SlotEntry::Empty => 1,
                _ => { return Err(Error::NoSpace); }
            },
        };
        let idx = base + local;
        assert(idx < TOTAL_SLOTS);
        let serial = self.next_serial;
        let child = Grant {
            holder: ctx.domain,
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
        if parent.local >= DOMAIN_CAPACITY {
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
        if destination >= DOMAIN_CAPACITY {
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
    let child = match core.attenuate(&ctx_root, root, Rights::USE_ONLY, Scope::READ_ONLY) {
        Ok(h) => h,
        Err(_) => { return false; }
    };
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
    let delegated = match core.delegate(
        &ctx_root,
        root,
        DomainId::SERVICE,
        DELEGATION_DESTINATION,
        Rights::USE_ONLY,
        Scope::READ_ONLY,
    ) {
        Ok(h) => h,
        Err(_) => { return false; }
    };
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
            rights: Rights { may_use: false, may_derive: true },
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
            rights: Rights { may_use: false, may_derive: true },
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
                rights: Rights { may_use: false, may_derive: false },
                scope: Scope::READ_ONLY,
            }),
            Err(Error::Denied)
        ));
        assert!(!d.core.delegation_used);
        assert_eq!(d.core.next_serial, serial_before);
        assert_eq!(d.core.admissions, admissions_before);
        assert!(matches!(d.core.slots[2 + DELEGATION_DESTINATION], SlotEntry::Empty));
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
        d.core.slots[2 + DELEGATION_DESTINATION] = SlotEntry::Reserved;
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
