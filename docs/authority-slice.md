# M2a host authority slice

This document records what the host-testable M2a authority fixture implements,
what Verus proves about it, and what remains trusted or missing. It began as the
first increment of [C1-C3](contracts.md) -- bootstrap, authenticated entry, use,
attenuation and one-shot delegation -- and now also carries the executable
increment that implements the reviewed [revoke and retire
contract](authority-revoke.md): a serialized admission cut, one synthetic
retained effect and exact retirement of fenced grant storage.

It is still an increment, not the [M2a proof
gate](contracts.md#evidence-and-minimum-test-matrix), C6, or a public ABI: there
is no address space, frame, translation, device effect, scheduler, general grant
forest or kernel linkage, and nothing here is claimed for a CPU, MMU or Linux
userspace. What is not proved is listed under [Contract
status](#contract-status) and [Trust boundaries and
gaps](#trust-boundaries-and-gaps).

**Status:** each transition contract stated here is proved exactly
(`--no-cheating`, no `assume`, `admit`, `external_body` or project-local
axioms), and so are the three executable whole-run witnesses. So is the
composition over reachable states, at both layers. Per frame: the inductive
invariant holds at the checked boot state and every enabled frame is proved to
preserve it, including the auxiliary `cut_ledger` invariant across an install
(attenuation or delegation) beneath an outstanding cut. Per entry: the verified
constructor returns a dispatcher already inside the invariant, and `root`,
`service`, the shared routing step, `deliver_done` and `finalize` each carry
`inv(old.core) ==> inv(final.core)` and the whole-dispatcher statement published
as the closed predicate `dispatcher_inv` (the core invariant plus the
provider-captured/retained correspondence) -- so no sequence of requests a client
holding a `Dispatcher` can issue leaves the invariant, and no entry gained a
precondition. The increment is therefore graded `verified`
against this stated scope. Instance-id allocation remains the one seam
deliberately *outside* the verified scope: it is plain host Rust that never
appears inside the `verus!` block, no verified statement refers to it, and no
proof obligation is discharged by assuming anything about it. The trusted
provider evidence, dispatcher custody and bootstrap ingress are named in
[Trust boundaries and gaps](#trust-boundaries-and-gaps).

The implementation is [`crates/authority/src/lib.rs`](../crates/authority/src/lib.rs).
It is a single `no_std` Verus source: the same functions verified by Verus are
compiled and run by the host tests, so there is no second model to drift. It uses
fixed arrays and no allocation so the same file can be compiled into the kernel
when C1 wires the entry path.

## Fixed inventory

One compiled-in synthetic manifest, checked by `validate_manifest` before use:

| Item | Value |
| --- | --- |
| Root domain | id `0`, incarnation `1` |
| Service domain | id `1`, incarnation `1` |
| Synthetic object | id `1`, incarnation `1` |
| Root rights / scope | `Use + Derive + Revoke` / `READ_WRITE` |
| Delegation permit | `Root -> Service`, destination local `0`, `USE_ONLY` / `READ_ONLY` |
| Boot id | `1` |
| Instance id | issued by the private process-wide host issuer (unverified host code), starting at `1` |

Grants live in one five-slot table (`ROOT_CAPACITY = 3`, `SERVICE_CAPACITY = 2`,
four usable):

| Global slot | Owner | Bootstrap content |
| --- | --- | --- |
| 0 | Root local 0 | root grant, serial `1`, no parent |
| 1 | Root local 1 | empty (first attenuation destination) |
| 2 | Root local 2 | empty (second attenuation destination) |
| 3 | Service local 0 | empty (the one authorized delegation destination) |
| 4 | Service local 1 | `Reserved`; a bootstrap reservation, never a grant |

Per-domain bounds are exclusive (`Root` locals `0..3`, `Service` locals `0..2`),
first-free selection stays in local order, and the service namespace was not
widened for the revoke increment. The remainder of the per-core state:

| Item | Bootstrap value |
| --- | --- |
| Grant serial frontier (`next_serial`) | `2` (`FIRST_FREE_SERIAL`) |
| Admissions counter | `0` |
| Delegation permit | unused |
| Cut revision | `0` (the first accepted cut issues `1`) |
| Retirement record | empty (capacity one) |
| Retained effect slot | empty (capacity one) |

Serials start at `2`, increase by one per installed child, never wrap, and are
checked against the handle at every use. The root grant is not reissued by
attenuation: a child always allocates a fresh serial. `Use` and `Retain` share
the admissions counter; `BeginRevoke` draws the separate cut revision, which can
issue `u64::MAX` once and then reports `NoSpace`. Finalization and completion
reset no counter. Revocation never restores the delegation permit.

Serials, domains and the object are identical in every incarnation, so they
alone would let a selector from one dispatcher resolve in another. Each core
therefore also carries an opaque `InstanceId`, stamped into every handle,
context, grant key, effect key, ticket and retirement record. The internal
contracts prove that differing ids block admission and that rejection leaves
the core unchanged. The precise `Stale` result and pre-lookup ordering are
inspected and tested, not proved; the context checks run before the handle-id
check. The grant key records the admitted grant's provenance for the receipt;
it is not another lookup or an additional authorization check.

## Public surface

- `Dispatcher::bootstrap() -> Result<Dispatcher, BootError>`. It is the host
  half of the instance seam, defined outside the `verus!` block: it takes one id
  from the private process-wide issuer and passes it to the verified constructor
  `boot_with_instance`, which installs the fixed manifest through a private
  `BootstrapToken` consumed by value. The constructor proves success with the
  exact fixed boot state for the supplied id; issuer exhaustion is a separate
  failure at the host boundary. The public
  entry takes no caller-supplied manifest, domain, object, rights or id.
- `InstanceId` is opaque: its field is private and it has no public constructor.
  The only production path for a public dispatcher goes through the verified
  constructor `boot_with_instance`, whose only caller is the host `bootstrap`;
  the executable proof witnesses construct private synthetic input separately.
  An instance id is an identity, not a credential.
- `Dispatcher::root_handle() -> Handle` re-issues the existing root grant's
  selector. It mints no grant and creates no authority; using it still requires
  the authenticated root context, and after whole-root retirement it is stale.
- `Dispatcher::root(request)` / `Dispatcher::service(request)` are the fixed
  entries. They build the `AuthCtx` from the instance id, the compiled-in
  manifest and the boot id; the request cannot name or select a principal.
- `Request` = `Use { handle, effect }`, `Retain { handle, effect }`,
  `Attenuate { parent, rights, scope }`, `Delegate { parent, target,
  destination, rights, scope }`, `BeginRevoke { revoker, target, disposition }`,
  `Poll { ticket }`. A request carries selectors and request-local input only;
  every field is rechecked. No request can carry completion evidence or a
  finalization directive.
- `Response` = `Used(UseReceipt)`, `Retained(UseReceipt)`, `Attenuated(Handle)`,
  `Delegated(Handle)`, `Started(Ticket)`, `Progress(Progress)`.
- `Rights` = `{ may_use, may_derive, may_revoke }`; `USE_ONLY` and
  `USE_AND_DERIVE` contain no `Revoke`, and only the fixed manifest installs
  `USE_DERIVE_AND_REVOKE`.
- `Effect` = `Read | Write`, a closed enum. There is no bit pattern outside the
  set and no default arm in `Scope::allows`, so an effect cannot be mapped to
  the wrong scope by a value the object does not recognize.
- `Ticket` is copyable and opaque: it selects the instance, exact target grant
  key, object incarnation, cut revision and the original authenticated observer.
  It is not a credential; matching it is necessary but never sufficient to
  authorize a cut, and it grants no data access.
- `Disposition` = `Proceed | CancelBeforeCommit`, a request-local
  `BeginRevoke` input sampled after every other check. `Progress` =
  `Pending | Ready`. `Completion` = `Pending | Completed`. All three are closed
  enums.

Two **private** composition entries exist on `Dispatcher` under the same
serialized owner, and no fixture request routes to them:

- `deliver_done()` takes no key at all: it asks the one fixture provider for
  the evidence it captured at a committed retention, and delivers that. The
  provider's captured key, not a caller-supplied or slot-derived key, is what
  the core checks.
- `finalize(ticket)` forwards the exact current ticket. It has no
  grant-minting, admit or arbitrary-free operation: it can only remove the
  stored affected set of the current record.

`Handle` is `Copy` but opaque: its fields are private, it has no public
constructor, and the only sources are `root_handle`, attenuation and delegation.
Its bits are untrusted selectors. Every use resolves them in the authenticated
domain's namespace and checks the instance, and the full
domain/local/serial/object identity, plus the grant's holder, liveness, rights and
scope. A handle copied between domains is denied; a handle from another
dispatcher instance is `Stale`; copying bits never creates a grant. As C3
states, same-domain handle discovery is not treated as a protection boundary.

`UseReceipt` records that one effect was admitted. It is evidence, not a
credential: no operation accepts it, and it cannot be used to retry or derive
authority, or to complete an effect.

## Transitions and exact outcomes

Every transition checks in a fixed order and commits at one point. A pre-commit
error leaves the whole state unchanged (`unchanged` in the spec, which includes
the instance id, manifest, boot id, slots, serial frontier, admission counter,
delegation flag, cut revision, retirement record and retained slot). The spec
states success exactly, not just soundness:

```text
Core::use_grant    says r.is_ok() == use_admissible(old, ctx, handle, effect)
Core::retain       says r.is_ok() == retain_admissible(old, ctx, handle, effect)
Core::attenuate    says r.is_ok() == attenuate_admissible(old, ctx, parent, rights, scope)
Core::delegate     says r.is_ok() == delegate_admissible(old, ctx, parent, target, destination, rights, scope)
Core::begin_revoke says r.is_ok() == begin_revoke_admissible(old, ctx, revoker, target, disposition)
Core::poll         says r.is_ok() == poll_admissible(old, ctx, ticket)
Core::deliver_done says r == Ok(()) iff the key is the current retained key
Core::finalize     says r.is_ok() == finalize_admissible(old, ticket)
```

so a request is rejected iff it fails the named predicate. The error variants
below describe the executable check order; the transitions postconditions do
not prove the exact `Error` variant.

`use_grant`, in order: context instance equals the core's (`Stale`), boot id
(`Stale`), exec class (`Unsupported`), domain is one of the fixed two (`Denied`),
handle instance equals the core's (`Stale`), handle domain equals caller domain
(`Denied`), local in range (`Invalid`), slot holds a grant (`Stale`), handle
serial/object match (`Stale`), grant holder equals caller (`Denied`), grant not
fenced (`Stale`), `may_use` (`Denied`), scope allows the effect (`Denied`),
admission counter not exhausted (`NoSpace`). Commit increments `admissions` and
returns the receipt.

`attenuate`, in order: the same context checks, parent instance (`Stale`), the
parent-holder check, the parent not fenced (`Stale`), the parent holding both
`may_use` and `may_derive` (`Denied`), requested rights/scope within the parent
(`Denied`), serial not exhausted (`NoSpace`), a free local in the caller's domain
(`NoSpace`). Commit installs one new grant at the first free local with the
parent's object, the requested rights/scope, a fresh serial and the parent link,
and increments `next_serial`. Only that one slot changes.

`delegate`, in order: the same context checks, parent instance (`Stale`), the
parent-holder check, the parent not fenced (`Stale`), the parent holding both
`may_use` and `may_derive`, rights/scope within the parent, permit source equals
caller (`Denied`), target id equals the permitted domain (`Denied`), destination
in range (`Invalid`), destination equals the permitted slot (`Denied`),
rights/scope within the permit (`Denied`), permit not already used (`Denied`),
serial not exhausted (`NoSpace`), destination slot empty (`NoSpace`). Commit
installs the service's grant with the parent link, consumes the permit
(`delegation_used = true`) and increments `next_serial`.

The public entries repeat the instance, boot-id, class and domain checks, then
dispatch. The live-ancestry rule is not a separate walk in any transition: the
inductive invariant states that every unfenced grant has an unfenced ancestor
chain ending at the checked bootstrap root, so the single `fenced` test on the
resolved selector covers the whole chain.

Derivation is conjunctive: a parent must hold **both** `may_use` and
`may_derive` to attenuate or delegate, and the rights subset check carries
`Revoke` the same way, so an attenuation can keep it only if its live parent
already had it. A derive-only grant can still exist as a child, but it can
neither mint children, consume the one-shot delegation permit, nor start a cut.
Rights that are deliberately independent of Use would be a separate reviewed
extension of C3, not a feature of this slice.

## Revoke and retirement

This is the executable form of the [revoke and retire
contract](authority-revoke.md). The contract remains the specification; this
section records what the code and proofs actually cover.

### State

Grants are `Live` (unfenced) or `Fenced` while occupied; fencing keeps the
occupant, its identity and its parent link, and removes its authority. The core
holds at most one `RetirementRecord` and at most one retained effect key:

- A record stores the instance, exact target grant key, object incarnation, cut
  revision, the original authenticated observer domain, the exact affected grant
  keys (one optional key per table slot) and either no dependency or the exact
  retained effect key with an `Awaiting`/`Satisfied` flag.
- An effect key is `(instance, object incarnation, exact grant key, kind,
  admission number)`. The one fixture provider captures it from the retention
  that committed, in the same serialized step, so it never stamps a key from the
  slot when the activity ends.
- An occupied grant is fenced **iff** the current record owns its exact key. That
  is the `fenced_matches` conjunct of the ledger invariant, not a convention.

### Cut

`BeginRevoke`, in order: context checks; the revoker's ordered live-selector
resolution (instance `Stale`, caller domain `Denied`, bounds `Invalid`, occupancy
`Stale`, serial/object `Stale`, holder `Denied`, fenced `Stale`); `may_revoke`
(`Denied`); the target's ordered live-selector resolution with the same codes;
the exact target being in the revoker's inclusive subtree (`Denied`); an
occupied record (`Busy`); cut-revision exhaustion (`NoSpace`); and the
request-local disposition (`Cancelled`). A same-instance target in the other
domain fails the caller-domain check before its bounds, occupancy or ancestry are
examined: `Denied`, no target slot lookup, no state change.

Commit is one step: compute the target's exact inclusive lineage snapshot
(`lineage_snapshot`, one optional key per slot, derived from the exact parent
links across holders), fence exactly those entries (`cut_table`), install the
record, advance the cut revision and return `Started(ticket)`. No grant is
removed. If a retained activity's exact grant is inside the snapshot, the record
stores it as an `Awaiting` dependency; otherwise it stores no dependency. The cut
needs no later allocation: the record's capacity is the table size.

### Drain and finalize

- `Poll { ticket }`, in order: context checks, ticket instance (`Stale`),
  ticket observer equals the authenticated caller (`Denied`), then the whole
  current record -- instance, target key, object incarnation, revision and the
  stored observer domain -- with `Stale` on any mismatch or an empty record. The
  stored observer is part of the match, so a ticket replayed by a different
  domain is rejected before the record is read even when the caller is one of
  the two fixed entries. It is read-only and reports exactly `Pending` while the one
  obligation is awaiting, otherwise `Ready`. `Ready` frees nothing.
- `deliver_done` (private, provider-only, no key from the caller) accepts
  exactly the current retained key (`Stale` otherwise). It clears the retained
  slot, and it flips the record's obligation to `Satisfied` -- keeping the
  original key -- only when that obligation was awaiting the same key. A
  completion that arrives before its cut, or that is disjoint from the current
  cut, leaves the record untouched. A replay is `Stale` and changes nothing.
- `finalize(ticket)` (private) matches the entire current ticket (`Stale` on any
  mismatch or an empty record) before looking at readiness. While the obligation
  is `Awaiting` it reports `Pending` and changes nothing. Otherwise it removes
  exactly the record's affected fenced records (their parent links go with
  them), returns those slots to `Empty`, consumes the record and reports
  `Completed`. It resets no counter, mints no grant and has no arbitrary free.
  The "no retained effect still depends on the affected set" condition is not
  rechecked at finalization because the invariant already states it: a retained
  key whose grant is in the affected set is exactly the record's dependency,
  and once satisfied that key must be absent.

"Unaffected" means exactly this: outside the affected set the slots, fenced bits,
rights, scope and parent links are untouched, their selectors keep resolving,
and an unrelated retained activity keeps its own ledger dependency. It does not
mean admission cannot see the cut -- a fresh admission still needs the one
ledger slot, an unexhausted admissions counter and, for a child, a free local
and a serial, so a second retention is `NoSpace` and a second cut is `Busy`
while one is outstanding. A second, disjoint effect can occupy the retained slot
while a cut is outstanding; a second admissible cut against an occupied record is
`Busy`; and a revoker naming an already fenced local target gets `Stale` before
`Busy`. An
install beneath an outstanding cut can still succeed outside the fenced lineage
(proved by `install_keeps_cut_ledger` and tested directly); nothing normal
admission does is blocked by an outstanding record.

### Specification choices made by the implementation

The frozen contract left these to the implementation; each is stated in the
source:

- `revoke_started` records that the cut was taken below the revision ceiling
  (`old.cut_revision != u64::MAX`, so the increment is exact and the new revision
  is never the reserved zero), and that the observer domain is one of the two
  fixed domains, which `BeginRevoke` checked before anything else.
- The record's object is pinned to the checked placement's object
  (`same_object(ticket.object, tg.object)`), so the recorded identity cannot
  drift from the target it fenced.
- `Provider::end`'s contract says its `None` result means exactly "nothing was
  captured", so a provider cannot present an end for an activity it never saw.
- The ledger invariant's record arm keeps the retained-key clause: `Satisfied`
  keeps the original key but requires the activity to be absent, and any other
  retained activity must sit outside the affected set.
- `same_record_cut` is the weaker record relation used only for
  `cut_ledger`: it keeps the target key and the affected set, while `deliver_done`
  legitimately flips only the dependency flag. It is not a proxy for the
  whole-record equalities used by the transition frames.
- `clear_parent_survives` and the finalize lemmas take the surviving grant's
  parent link as an explicit hypothesis where they need `live_at`; nothing was
  assumed silently.
- The lineage walk that decides membership is exact, and its termination
  measure is the parent serial, not a fixed step bound: every link names a
  strictly older grant, so `reach_serial` starts with exactly `k.serial` fuel
  and the exec loop `descends_from` decreases on `cur.serial`. A link that does
  not name an older grant is a definite "no", so no honest chain is truncated
  and no broken one is followed. The contract's "bounded traversal terminates
  and the computed set is exactly the transitive lineage" is met by that
  argument and the `revoke_started` affected-set equation.
- `root_placed` now says: whatever sits at the root's fixed slot is the exact
  root incarnation with no parent and the manifest's rights, and the slot may be
  empty after a completed whole-root cut (the contract admits that cut, and
  nothing resolves from an empty slot). The earlier version required the root to
  be placed at all times, which a whole-root finalization would contradict. The
  `fenced` bit is still the only part a cut may change, and no other conjunct of
  the invariant was weakened.

## Verification evidence

`scripts/authority-verify.sh` runs, after checking the exact pinned Rust and
Verus release and commit from `verification/toolchain.lock.json` (no fallback):

1. `verus --no-cheating --crate-type=lib crates/authority/src/lib.rs`. Current
   result: **217 verified, 0 errors** inside the `verus!` block. The verified
   source contains no `assume`, `admit`, `external_body` or `unsafe`.
2. The same source compiled as host tests, then executed: **28 tests pass**.
3. Thirteen negative compile probes with their expected codes, plus a positive
   probe that the public API is usable and a bounded external probe of the
   cross-instance and cross-observer cases.

Baseline postconditions (still proved):

- `BootstrapToken::consume`: `Ok` iff `manifest_valid`; on `Ok` the core is in
  `is_booted` state for that manifest and instance id (exact slots, root grant,
  reserved slot, instance id, boot id, serials, counters, empty record and empty
  retained slot).
- `boot_core` / `boot_with_instance`: the fixed manifest validates, the booted
  core records exactly the id it was handed, and the only declared failure is
  `BootError::Exhausted` (unreachable inside the constructor).
- `Core::use_grant`: exact success characterization; on `Ok`, `use_admitted`
  states that the receipt names the resolved grant and effect and that only
  `admissions` changed; on `Err`, nothing changed.
- `Core::attenuate` / `Core::delegate`: exact success characterization; on `Ok`,
  `child_installed` states holder, object, requested rights/scope equal to the
  checked values, rights/scope within the parent (and, for delegation, within the
  permit), the permanent parent link, the fresh serial, the exposed handle and
  its instance id, the changed slot being the installed one and no other state
  drift; on `Err`, nothing changed.
- `successful_scenario`: proved `true` as an executable function over the real
  transitions (boot, root `READ` and `WRITE`, attenuation, child `READ`,
  delegation, service `READ`), which with `--no-cheating` rules out a
  reject-everything spec.

Revoke-increment postconditions:

- `Core::retain`: exact success characterization; on `Ok`, `retention_recorded`
  gives the shared admission frame plus the one retained slot holding this
  effect's full key with its new admission number; on `Err`, nothing changed.
- `Core::begin_revoke`: exact success characterization; on `Ok`,
  `revoke_started` gives the exact frame -- one record with the exact ticket
  identity and observer, the affected set equal to the target's inclusive
  lineage snapshot, the table equal to `cut_table` of that set, the revision
  advanced by one, and every other field unchanged; on `Err`, nothing changed.
- `Core::poll`: `poll_observed` -- the whole state unchanged and exactly
  `Pending` while the one obligation is awaiting, otherwise `Ready`. It accepts
  the ticket only if it matches the current record in every field: instance,
  target key, object incarnation, revision, and the stored observer domain.
- The fixed entries carry the composition. `boot_with_instance` returns a
  dispatcher satisfying `dispatcher_inv`: `inv_at_boot` for the core, and the
  boot state retains and captures nothing, so the provider relation holds there
  as well. `Core::dispatch`, `Core::deliver_done`, `Core::finalize` and
  `Dispatcher::entry`, `deliver_done` and `finalize` each ensure
  `inv(&old(self).core) ==> inv(&final(self).core)`; `Dispatcher::entry`,
  `deliver_done` and `finalize` additionally ensure
  `dispatcher_inv(old(self)) ==> dispatcher_inv(final(self))`, and the two public
  entries `root` and `service` publish the same statement.
  `pub closed spec fn dispatcher_inv(d)` is the core invariant together with the
  one relation the routing step owns: `same_effect_key_option(d.provider.captured,
  d.core.retained)` -- the key the provider captured names exactly the key the
  core still retains, so the evidence the provider will hand back is the evidence
  the core still owns. A closed predicate is what the public surface needs: a
  caller never holds a `Core`, so it can carry the fact without unfolding the
  placement, ledger and cut structure underneath. Each postcondition is
  discharged by the frame lemmas in broadcast form (see below), so the invariant
  is carried by the transitions the code actually runs rather than by a
  hypothesis, and no entry gained a precondition.
- The provider relation is carried by proof as well, and the one routing fact it
  needs is proved rather than inspected. `Core::dispatch` proves that exactly one
  outcome moves the retained key -- `committed_retention(r) == match request {
  Request::Retain { .. } => r.is_ok(), _ => false }` -- and that every other
  outcome, refusal included, leaves the whole core where it was
  (`r.is_err() ==> unchanged`, which also covers the pre-lookup context checks).
  `Dispatcher::entry`'s non-`Retain`-success branch therefore pins both
  `provider.captured` and `core.retained`, and its `Retain`-success branch
  installs the relation through `Provider::capture_from`; the chain across a step
  is a broadcast lemma (`capture_unchanged_carries_relation`) whose triggers are
  the two frame equalities. `Dispatcher::finalize` proves it never touches the
  capture, `Dispatcher::deliver_done` proves that on a reachable state a refusal
  is the "nothing was captured" case and so leaves the capture alone, and
  `root`/`service` publish the whole statement. This added proof-only
  postconditions and one snapshot local; no check, check order or committed state
  changed.
- `Core::deliver_done`: `activity_ended` -- exactly the named activity ends: the
  retained slot clears, the record keeps its identity and affected set, and its
  obligation becomes `Satisfied` only when it awaited the same key.
- `Core::finalize`: `finalize_observed` -- `Pending` with the whole state
  unchanged while awaiting, otherwise `Completed` with the table equal to
  `cleared_table` of the affected set, the record consumed and every counter
  unchanged.
- `Provider::capture_from` captures exactly the retained key;
  `Provider::end` yields a sealed event for exactly the captured key, at most
  once, and `None` exactly when nothing was captured.
- Invariant `inv`: the frame-preserved core `inv_core` -- exact fixed geometry,
  link/parent well-formedness, live ancestor chains rooted at the checked
  bootstrap root, distinct serials, the root placed, and `ledger_wf` -- conjoined
  with `cut_ledger`, the exactness of an outstanding cut's affected set. It holds
  at boot (`inv_at_boot`) and is proved preserved by every enabled frame:
  `install_preserves_inv` (with the exec wrapper `exec_install_preserves_inv`),
  `retain_preserves_inv`, `unchanged_preserves_inv`, `done_preserves_inv`,
  `revoke_preserves_inv` and `finalize_preserves_inv`, with the helper lemmas
  `reach_*`, `cut_*`, `clear_*`, `revoke_*`, `child_in_lineage`,
  `retained_in_cut`, `install_keeps_cut_ledger` and `done_keeps_cut_ledger`.
  The split is what discharges the install frame: the resolution helpers
  `resolved_grant_placed`, `resolved_key_is_exact` and `grant_key_resolves` take
  `inv_core` alone, so the new state's keys can be resolved before that state is
  known to keep the cut; `live_ancestors_live` (also `inv_core` only) shows the
  new child cannot descend from the fenced target, and `reach_install_agree`
  shows every other grant keeps its lineage answer because the installed index
  held nothing and the only key naming it is the new child's own, above every
  pre-existing serial.
- Those lemmas are declared `broadcast` with the frame predicate itself as the
  trigger (`use_admitted`, `retention_recorded`, `revoke_started`,
  `finalize_observed`, `activity_ended`, `unchanged`, `installs_child`,
  `child_installed` with `old_parent_ok`, and `attenuate_admissible` for the
  service-domain lemma below), and only the functions that consume
  them bring them into scope (`broadcast use ...` inside `Core::dispatch`,
  `Core::deliver_done` and `Core::finalize`). That is how the conditional
  postcondition `inv(old) ==> inv(new)` is discharged without a new precondition
  and without `assume`: the caller's own frame fact is the instantiation. The
  same idiom carries the provider relation across `Dispatcher::entry`:
  `capture_unchanged_carries_relation` is broadcast with the two frame equalities
  (`captured` and `retained` unchanged) as separate triggers, because each step
  supplies them in one fixed orientation, and `same_effect_key_option`'s symmetry
  and transitivity are proved lemmas rather than assumed.
- `attenuate_has_no_service_local` is the one new input the install frame needed:
  a caller holding a grant in the service domain has no local to install into
  (local 0 holds its parent, local 1 is the permanent reservation), so an
  admissible attenuation never targets the service domain and every install but
  the checked delegation leaves the permit's service clause intact. The manifest
  permit grants the service domain `USE_ONLY` rights, which cannot derive, so
  that state is unreachable through the entries as well; the lemma covers the
  general case.
- The invariant's conjuncts are each stated exactly and each is a real check,
  not a shorthand: `manifest_valid` on the checked compiled-in manifest and the
  exact per-domain base and capacity; `service_bounded`, pinning every grant in
  the service domain to the manifest's one preauthorized delegation (its
  destination local, rights and scope within the permit, parent in the permit's
  source domain); `placed_wf`, the exact grant at its own holder-local index;
  `reserved_wf` as a biconditional (the bootstrap reservation at exactly its one
  index and nothing else ever reserved, with `unchanged_keeps_inventory`,
  `cut_keeps_inventory` and `clear_keeps_inventory` carrying the manifest and
  the service bound across each table write); `link_wf` and `live_wf`, the
  permanent parent link and the live ancestor chain rooted at the checked
  bootstrap root; `serials_distinct`; `root_placed`, which now also says what an
  absent root slot means (no grant anywhere, no retained key and no record --
  exactly a completed whole-root cut, refuted by `live_has_root` on any live
  child); `ledger_wf`, whose `fenced_matches` is a biconditional and whose
  `affected_wf` pins each affected key to the physical grant's exact key at its
  own index and `retained_key_wf` (`effect_key_wf`) requires the retained key's
  grant to hold the recorded object incarnation, still carry `may_use` and admit
  the recorded effect scope. `revoke_frame` gives that a live record names a
  placed target, which is what refutes a vacant root while a record exists.
- Three whole-run witnesses are proved `true` as executable functions over the
  real transitions: `revoke_witness_blocked_then_ready`,
  `revoke_witness_cancel_and_cut_before_retain` and
  `revoke_witness_old_ticket_while_occupied`. The first builds `R -> P -> S` and
  `R -> Q`, retains through `S`, cuts `P` (so the affected set spans both
  holders and `Q` is outside it), shows `Pending`, ends the activity with the
  provider's captured evidence, shows `Ready`, finalizes once, and reuses the
  freed Root local with a fresh serial while the old selector stays stale. The
  second is reachable from bootstrap: an otherwise admissible cut is cancelled
  before commit with the whole state unchanged, the still-live target keeps its
  authority, and a cut taken before any retention is `Ready` at once while a
  retention through its fenced target is `Stale`, not a capacity failure, with
  both the ledger slot and the admissions counter available. The third is
  reachable from bootstrap as well: while a record for `Q` is outstanding, a
  finished ticket from an earlier cut is replayed at `poll` and then at
  `finalize` (both `Stale`, both leaving the whole state unchanged), a ticket
  whose observer names the service incarnation is `Stale` even though the service
  is a fixed entry -- the stored record observer is part of the whole-record
  match, and the caller-domain check alone would admit it -- a sibling use still
  commits during the cut, and only the current ticket reports `Ready` and
  finalizes.

Host tests cover the four contracts' proposed traces, each against the real
public entries:

| Contract trace | Host test |
| --- | --- |
| 1. Cut, blocked drain, unaffected sibling | `trace_one_cut_blocked_drain_and_unaffected_sibling`: subtree and `Revoke`-right denials; cut fences `P` and `S` but not `Q` or the root; `Pending` for the Root observer and `Denied` for Service; every affected use/attenuate/retain/delegate is `Stale` before permit checks; the sibling still commits; a second retention is `NoSpace`; a cut of the live root is `Busy`; wrong completion events discharge nothing; a saved ticket still polls and finalizes `Pending`; full Root attenuation is `NoSpace` |
| 2. Exact completion and same-slot reuse | `trace_two_exact_completion_and_same_slot_reuse`: wrong-key events do nothing; the exact captured event makes the cut `Ready`; a new retention through `Q` survives a replay; a foreign select of `S` by the Root caller is `Denied` both while `S` is live and after its removal, while the Service caller's own selector for the removed grant is `Stale` (no occupancy oracle); finalization removes exactly `P` and `S`; re-attenuation into the same local mints a fresh serial and the old selector is `Stale`; the spent permit still denies; a second cut with only `Q`'s effect outstanding is `Ready`; old and wrong-revision tickets are `Stale` while the record is occupied; one finalization, duplicate `Stale`; `Q`'s effect releases its slot only on its own event |
| 3. Other order, whole-root cut, unused slot | `trace_three_cancellation_and_ready_cut`, `trace_three_whole_root_cut_and_no_resurrection`, `trace_three_named_targets_and_revoker_authority`, `trace_three_blocked_delegation_after_a_cut`: pre-commit cancellation with full-state equality then live use/derive through the target; an effect that ends before its cut; a fenced target is `Stale` rather than `NoSpace` with an empty ledger; whole-root cut fences every descendant across both holders and still completes/finalizes with no live revoker; reissued `root_handle()` stays stale and a different host instance does not resurrect it; a live-but-foreign target (Service grant named by a Root caller) is `Denied` independently of its local bits, tested at the correct local, an out-of-range local and a wrong serial (the exact check order is inspected, not proved), and a foreign instance is `Stale`; delegation from a fenced parent is `Stale` and consumes nothing; `trace_three_unspent_permit_survives_a_pending_cut`: with the one delegation permit unspent, a fenced parent's `Delegate` is `Stale` with full-state equality, the live Root then spends the permit while the cut is `Pending` without disturbing the record, and the delegated Service grant (outside the cut) survives finalization |
| 4. Boundaries and visibility | `trace_four_exhausted_counters_keep_accepted_work_alive`: the admission and cut counters are parked at `u64::MAX` directly (a private boundary fixture no host run reaches), refuse every fresh number with full-state equality, and strand nothing -- the already accepted obligation still completes and finalizes. `trace_four_last_issuable_counter_values_are_exact` covers the other side of each ceiling with real transitions: the serial counter parked one short mints the last serial through an attenuation (leaving a free local, so only the counter can refuse the next one) and the last child is fully usable; the admissions counter parked one short commits the final retained use, refuses every fresh admission afterwards with full-state equality, and still completes and finalizes the accepted obligation; the cut counter parked one short takes the last revision through a real cut and refuses the next cut once the record is gone. Plus the install-beneath-an-outstanding-cut test and every earlier baseline test |
| (extra) Install beneath an outstanding cut | `install_beneath_an_outstanding_cut_keeps_the_cut_exact`: a live branch derives into a free Root local while a cut is outstanding; the child lands unfenced and usable, the fenced target stays `Stale`, the cut stays `Pending` until its own activity ends, and finalization removes only the cut |
| (baseline) Bootstrap and derivation | `positive_witness_runs`, `public_entries_commit_once`, `receipt_names_the_admitted_effect`, `cross_domain_replay_is_denied`, `stale_and_invalid_selectors_are_denied`, `per_domain_geometry_and_revoke_rights`, `amplification_is_denied`, `derive_only_parent_cannot_spend_the_delegation_permit`, `cross_instance_selectors_are_stale`, `issuer_exhaustion_is_fail_closed`, `delegation_destination_and_one_shot_are_enforced`, `full_delegation_destination_reports_no_space`, `failed_transitions_leave_state_unchanged`, `manifest_inventory_is_checked` |

The proof witnesses are also run by the host
(`revoke_witness_blocked_then_ready_runs`, `revoke_witness_cancel_runs`,
`revoke_witness_old_ticket_runs`), as is the Poll record match
(`poll_matches_the_stored_record_observer`), so a change that makes a witness
unprovable fails the gate instead of silently disappearing.

The probe crate sees `Handle` fields, `InstanceId`'s field, `Ticket`'s fields and
`Dispatcher`'s core field as private (`E0451`), `AuthCtx`, `GrantKey`,
`SyntheticDone` and the host issuer module as private types (`E0603`),
`Dispatcher::deliver_done` and `Dispatcher::finalize` as private methods
(`E0624`), and `Request` as having no completion or finalization variant
(`E0599`). An outside crate can therefore neither forge an instance identity,
allocate an id, construct provider evidence, construct a ticket, reach the
private driver, nor add a completion arm to public dispatch. Privacy of those
items is checked by the compiler, not only asserted in prose; it is not a Verus
theorem about code outside the crate. The external probe boots three dispatchers
through the public API in one process, runs the same attenuation and delegation
on each so the selectors collide on live slots, and confirms every foreign root,
child and delegated handle is `Stale` at every entry point -- including as the
parent of both derive entries -- while each dispatcher's own selectors still
work. It also cuts the same target at the same revision in two dispatchers and
confirms each one's live ticket is `Stale` at the other -- `poll` reports
`Progress::Ready` only for the owning dispatcher -- so a ticket is bound to its
instance and not just to selector bits the two cores happen to share.

Tests above are evidence, not proof status; only the Verus postconditions are a
proof, and only for this source under the named toolchain trust.

## Contract status

| Field | Value |
| --- | --- |
| Status | `verified` for the increment as a whole. Each transition contract, witness and invariant frame in this document is proved exactly and unconditionally ([verification.md](verification.md)); the gaps in [Trust boundaries and gaps](#trust-boundaries-and-gaps) are named trusted assumptions or out-of-scope work, not conditions on these proofs |
| Scope | `crates/authority/src/lib.rs`, the executable contract stated above |
| Assumptions | `TOOL-VERUS`; the trusted composition root and fixed entries; fixed manifest; the named fixture provider's evidence and dispatcher custody. Instance-id allocation is outside the verified scope and is not an assumption of any proof |
| Not claimed | the rest of the M2a proof gate, C6 reuse, M2b/M3, kernel linkage, hardware, Linux ABI |

The transition contract above is `verified`: no project-local axioms and no
unpaid external contracts for the checks, frames and invariant preservation it
states. It is not the full M2a gate, because that gate requires kernel caller
binding, a general forest, and the parts listed as open below.

Instance identity is split at a named seam, and the split is honest about which
side is proved:

- **Proved, inside the `verus!` block:** the private constructor succeeds with
  the exact fixed boot state for the supplied id. The internal grant transitions
  cannot admit a handle, context, effect key or ticket with a different id, and
  rejected requests leave the core unchanged. This does not require the
  allocator to give distinct ids. Body inspection and tests establish that the
  checks run before slot lookup and return `Stale` for an instance mismatch when
  earlier checks have passed.
- **Not proved, outside the `verus!` block:** that the process-wide atomic hands
  out distinct, never-reused ids, and that its update loop terminates. That code
  is plain safe host Rust in a private module; Verus never sees it, no verified
  function calls it, and no postcondition mentions it. Distinctness of two
  dispatchers booted in one process is therefore a *runtime property
  demonstrated by the host tests and the external probe*, not a theorem.
  Cross-instance rejection itself is proved by the admission predicates and also
  tested end to end.

The host-side separation property is graded `specified_unverified`
(`M2A-HOST-INSTANCE-SEPARATION`, `M2A-HOST-ISSUER` in
[`verification/inventory.json`](../verification/inventory.json)): it has a stated
contract, and its implementation -- the local atomic issuer boundary and the
fixed-role wrapper routing -- is reviewed and tested, not proved.

### Open obligations

The increment's one former proof obligation -- `cut_ledger` across an install
beneath an outstanding cut -- is closed by `install_keeps_cut_ledger`, so
`finalize_preserves_inv` no longer takes `cut_ledger(old)` as a hypothesis and
no invariant frame of an enabled transition is unpaid. What remains open is not
a condition on the proved transition contracts:

- **Exact error variants.** Each transition proves success iff its named
  admissibility predicate. The `Error` returned on failure is body-inspected and
  tested, not proved to be the specific variant named in this document: that
  holds for the baseline context/`Use`/`Attenuate`/`Delegate` codes above and
  equally for the ordered lists of `Retain`, `BeginRevoke`, `Poll`,
  `deliver_done` and `finalize`. What is proved is the commit/refuse split --
  `r.is_ok() == <name>_admissible(...)` for every transition -- and, since those
  predicates are defined from the same ordered check functions, that a request
  committing means every listed check passed; it does not say which `Error` a
  refusal carries. The prose order and the executable order agree by inspection.
- **Public dispatch routing.** The invariant carries across the wrappers by
  proof (see the entry postconditions above), and so does the one routing fact
  the provider relation needs: `retain && r.is_ok()` is exactly
  `committed_retention(r)`. A full refinement statement is still not claimed:
  that `root`/`service` build exactly the authenticated context they intend,
  that `entry` routes each `Request` variant to exactly the internal transition
  the contract names, and that the returned `Response` carries the internal
  outcome unchanged are body-inspected and tested. The gap is the rest of the
  routing equality, not the invariant and not this gate.
- **Provider evidence and custody.** The core proves exact matching and
  accounting against the sealed evidence. That the fixture provider really
  observed the activity end, that its custody is exclusive, and that the
  malformed-evidence constructor is test-only are trusted, named assumptions.
- **Cancellation scope.** Pre-commit cancellation exists only on `BeginRevoke`;
  there is no cancellation of an in-flight admission, no worker, no wake/resume
  race and no timeout.

### M2a proof gate ([contracts.md](contracts.md#evidence-and-minimum-test-matrix))

| Gate item | This slice |
| --- | --- |
| Executable transitions | Internal `BootstrapToken::consume`, `boot_core`, `Core::use_grant`, `Core::retain`, `Core::attenuate`, `Core::delegate`, `Core::begin_revoke`, `Core::poll`, `Core::deliver_done` and `Core::finalize` contracts are proved. Public request dispatch and role routing are tested and reviewed, not proved against those contracts. |
| Admissible success and defined denial | Each core transition proves `Ok` iff its named admissibility predicate. Exact rejection variants are only inspected and tested. |
| Root provenance | Public host bootstrap installs one root in a new synthetic core via `BootstrapToken::consume` and the fixed checked manifest. No runtime request mints a root in an existing core, and `root_handle()` never recreates a retired one. |
| Attenuation | Covered: `child_installed` gives bounded rights/scope, same object, parent link, fresh serial, one-slot write frame |
| Admission versus revoke | Covered for this fixture: exact success frames for `Retain` and `BeginRevoke`, the inductive live-ancestor and ledger invariants, the admitted-dependent-before-cut and no-live-from-fenced result, the three executable witnesses, and `install_keeps_cut_ledger`, which proves an install beneath an outstanding cut keeps the cut exact. The reachable-state composition is proved at the entry layer too: `boot_with_instance` returns a dispatcher satisfying the whole-dispatcher invariant (core invariant plus provider-captured/retained correspondence), every internal step carries `inv(old.core) ==> inv(final.core)`, and the public entries publish `dispatcher_inv(old) ==> dispatcher_inv(final)` |
| Stale identities | Covered: instance id, boot id, domain incarnation, slot serial, object incarnation, grant holder, fence state, cut revision, and ticket observer are rechecked on every use |
| Retirement and replay | Covered: one record and one retained slot with exact dependency accounting; `deliver_done` accepts only the current key; `Poll` and `finalize` are exact and read-only or state-exact; `Completed` removes exactly the affected set and resets no counter; old and duplicate tickets are `Stale` |
| Trusted caller binding and bootstrap ingress | Named: `AuthCtx` is constructed only by the fixed `root`/`service` entries; the trusted composition root holds `&mut Dispatcher`; the one-time token is per core instance; instance ids are allocated outside the verified scope (uniqueness not proved, and not needed by any proof); the fixture provider and the private driver entries are trusted glue |

### M2a host cases ([contracts.md](contracts.md#evidence-and-minimum-test-matrix))

| Required case | This slice |
| --- | --- |
| Valid bootstrap use, attenuation, delegation each commit once | Covered by `successful_scenario` and `positive_witness_runs`/`public_entries_commit_once` |
| Reject invalid caller/holder | Covered: `Denied` on handle-domain, holder, right or scope mismatch |
| Cross-domain replay | Covered: a root handle at the service entry, a delegated handle at the root entry, and a Root caller naming a Service target |
| Stale handle/instance | Covered: forged serial, object incarnation, empty slot, out-of-range local, wrong domain incarnation, a fenced incarnation, and a handle from another dispatcher instance (`Stale`) |
| Escalation or narrowed-right use | Covered: rights/scope widening is denied at attenuation and delegation, including keeping `Revoke`; a write through a read-only child is denied |
| Delegation into a wrong or full slot | Covered: wrong target/destination and one-shot reuse are denied; full destination returns `NoSpace` |
| Revoke a subtree; affected use denied at/after the cut; valid sibling use admitted | Covered: `P` fences `P` and `S`; `Q`, the root and an unrelated install outside the lineage stay live and usable; the affected effect keeps its slot until exact completion |
| Pre-commit cancel and full-table failure leave no changes | Covered: `CancelBeforeCommit` on an otherwise admissible cut with full-state equality; full-table failures and every pre-commit error leave the state unchanged |
| Outstanding synthetic effects block completion | Covered: `Pending` while awaiting, `Ready` only after the exact captured event, finalization blocked until then |
| Duplicate/old ticket cannot finalize reused slots | Covered: superseded, wrong-revision and duplicate tickets are `Stale`; the freed slot is reused only by a fresh child with a new serial and the old selector stays stale |

`verification/inventory.json` still records `M2A-HOST-REVOKE-CONTRACT` as
`specified_unverified` (the contract document) and has no claim for the
executable increment yet. The proposed claim, to be recorded with independent
review, is
`M2A-HOST-REVOKE` (`verified`, check
`bash scripts/authority-verify.sh`, scope `crates/authority/src/lib.rs: bounded
host cut, synthetic retained effect and exact retirement, not linked into the
kernel`, depending on `TOOL-VERUS`), with no attached condition. Each transition
contract, all three witnesses, the invariant's preservation by every frame --
including an install beneath an outstanding cut -- and the whole-dispatcher
invariant's preservation across every entry from the verified constructor onward
(core invariant plus the provider-captured/retained correspondence, seeded at
boot, carried by `root`, `service`, `entry`, `deliver_done` and `finalize`) are
proved unconditionally for that scope, as is the one routing fact that
correspondence needs (`retain && r.is_ok()` iff the core retained). The trust
boundaries above and the unproved items in this section are outside it, not
conditions on it. No inventory file is edited by this increment.

## Trust boundaries and gaps

- **This is a host-harness API, not authenticated kernel ingress.** Anyone
  holding `&mut Dispatcher` can call either fixture role; public `bootstrap`
  provisions a new independent synthetic root, not authority in any existing
  instance. A trusted harness controls custody. The request does not itself
  select a caller. The whole-dispatcher invariant does carry across every
  wrapper by proof (the entry postconditions above); what is not proved is
  kernel caller binding, the rest of the routing refinement (that the wrappers
  reach exactly the named internal predicates and return their outcomes
  unchanged), and a general inductive grant-forest invariant.
- **Provider evidence is trusted evidence.** The core proves that a sealed event
  is matched exactly against the captured key and that only the matching event
  can satisfy the obligation. It does not prove that the named fixture provider
  observed the end of the work, that its custody is exclusive, or that the
  test-only malformed-event constructor is never reachable in a composition.
  `SyntheticDone`, `Ready` and `Completed` establish nothing about real
  completion or frame reuse.
- **The private driver is trusted glue.** `Dispatcher::deliver_done` and
  `Dispatcher::finalize` are private methods with no request arm; an outside
  crate cannot call them (compile probes), but the crate's own composition is
  trusted to expose them only where the contract allows.
- **One-time is per instance.** `BootstrapToken` is linear and private, and each
  `bootstrap()` call consumes one, so one core is installed per instance id. The
  image must call the C1 entry once; a process-global one-shot is not proved
  here.
- **Instance-id allocation is host code outside the verified scope.**
  `Dispatcher::bootstrap` is defined outside the `verus!` block: it takes one id
  from a private process-wide `AtomicU64` (relaxed, `try_update`) and passes it
  to the verified constructor. The counter stops at `u64::MAX` and reports
  exhaustion instead of wrapping, so the host bootstrap fails closed with
  `BootError::Exhausted`; a unit test checks that rule against a local counter
  near the ceiling. Verus proves nothing about it and no proof assumes anything
  from it. At C1 integration the boot path must supply the boot-unique id
  directly to the verified constructor, and the inventory must record that the
  allocator is no longer in the picture.
- **The manifest is fixed.** `validate_manifest` is proved to identify the
  checked inventory, but in this slice it only ever receives the compiled-in
  fixture. Parsing an untrusted manifest and holding it to this contract is not
  in scope.
- **One cut at a time, one activity per core.** There is one retirement record
  and one retained effect slot. A second cut is `Busy`; a second retention is
  `NoSpace`; there is no queue, timeout, retry scan or second effect pool. Only
  `Read`/`Write` on one synthetic object exists.
- **No storage reuse beyond the tables.** Finalization frees the fenced slots,
  which a later child may reuse with a fresh serial; there is no tombstone pool,
  no independently reusable object storage, and serials never wrap (`NoSpace`
  instead). `Unsupported` is reachable only for a non-`Core` execution class,
  which has no public constructor.
- **Serialized only.** Transitions take `&mut self` and there is no interrupt or
  concurrent entry. The C2 single-owner discipline is a usage assumption, not a
  theorem, and no lock or memory ordering is modeled.
- **No hardware, no isolation, no ABI.** Nothing here is linked into the kernel
  image or claimed for a CPU, MMU, device or Linux userspace. The proof trusts
  Verus, vstd, the bundled solver, and Rust lowering and linking, per
  `verification/inventory.json`'s `TOOL-VERUS` limitation.
- **Test-only reach.** Tests write `SlotEntry::Reserved` directly (to exercise
  `NoSpace`) and mint `SyntheticDone` for a key the provider never captured (to
  exercise rejection). Neither is a verified transition and neither creates
  authority; every positive path uses the provider.
- **Unlinked evidence only.** `verification/verify.py` runs the host checks and
  `verification/inventory.json` records their scope. Neither puts this crate
  into the kernel image.

## Next increment

Wire `boot_core` and the fixed entries into the C1 image path, passing the boot
path's boot-unique instance id directly to the verified constructor so the
process-wide host allocator is not used in the image at all, with separately
reviewed linkage and caller binding, and record in
`verification/inventory.json` that the host allocator stays outside the verified
scope. Then close the open obligations that make the composition narrower than
C3: a refinement proof for the public wrappers, and only then additional
domains, objects, an untrusted manifest source and
more than one record or retained effect. C6 frame reuse, M2b and any hardware
path come after that.

## Running it

```sh
VERUS=/path/to/verus scripts/authority-verify.sh
```

The script requires the exact pinned toolchain from
`verification/toolchain.lock.json`: it sets `RUSTUP_TOOLCHAIN` from the lock, and
fails, with no fallback default, if the lock is unreadable, if
`verus --version --output-json` does not report the locked release and commit, or
if `rustc --version` is not the locked Rust. It clears `VERUS_Z3_PATH` so the
solver bundled with that Verus is used, and it uses no cargo and no network. It
then verifies the crate, compiles and runs the host tests, and runs the compile
probes.

`AUTHORITY_OUT` names a scratch parent directory (default
`target/authority-slice`). Each run creates its own `run.XXXXXX` subdirectory
under it and removes only that directory when it exits; the script never deletes
the parent or anything else the caller points it at.