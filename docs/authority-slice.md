# M2a authority slice (first increment)

This document records what the first host-testable M2a authority slice
implements, what Verus proves about it, and what remains trusted or missing. It
is an increment of [C1-C3](contracts.md), not the [M2a proof gate](contracts.md#evidence-and-minimum-test-matrix):
there is no revocation, so the admission-versus-revoke obligation is absent
rather than discharged, and there is no cancellation, retirement,
outstanding-effect ledger, address space, hardware path, or Linux ABI contact.

**Status:** `verified` for the executable transition contract stated here, and
`conditionally_verified` for instance separation given distinct issuer ids,
under [docs/verification.md](verification.md)'s status
definitions. The transition proofs add no project-local axioms or external
specifications and use no `assume`, `admit` or `external_body`; the instance
provisioning rests on the named obligations in
[Contract status](#contract-status). The trusted caller binding, bootstrap
ingress and host-fixture issuer are named in
[Trust boundaries and gaps](#trust-boundaries-and-gaps), and the gate coverage is
listed in [Contract status](#contract-status). A wider claim, including the rest
of the M2a proof gate, is not made.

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
| Root rights / scope | `USE_AND_DERIVE` / `READ_WRITE` |
| Delegation permit | `Root -> Service`, destination local `0`, `USE_ONLY` / `READ_ONLY` |
| Boot id | `1` |
| Instance id | issued by the private host-fixture issuer, starting at `1` |

Grants live in one four-slot table (`DOMAIN_CAPACITY = 2` per domain):

| Global slot | Owner | Bootstrap content |
| --- | --- | --- |
| 0 | Root local 0 | root grant, serial `1`, no parent |
| 1 | Root local 1 | empty (first attenuation destination) |
| 2 | Service local 0 | empty (the one authorized delegation destination) |
| 3 | Service local 1 | `Reserved`; a bootstrap reservation, never a grant |

Serials start at `2` (`FIRST_FREE_SERIAL`), increase by one per installed child,
never wrap, and are checked against the handle at every use. The root grant is
not reissued by attenuation: a child always allocates a fresh serial.

Serials, domains and the object are identical in every incarnation, so they
alone would let a selector from one dispatcher resolve in another. Each core
therefore also carries an opaque `InstanceId`, stamped into every handle,
context and grant key, and every transition requires it to equal the core's.

## Public surface

- `Dispatcher::bootstrap() -> Result<Dispatcher, BootError>`. It takes the next
  id from the crate's single private monotonic issuer, then installs the fixed
  manifest through a private `BootstrapToken` consumed by value. Manifest
  validation of the fixed fixture is proved to succeed, so the only possible
  failure is issuer exhaustion, and the postcondition says so.
- `InstanceId` is opaque: its field is private and it has no public constructor.
  The only production path for a public dispatcher uses the private host issuer.
  The executable proof witness constructs private synthetic input separately.
  An instance id is an identity, not a credential.
- `Dispatcher::root_handle() -> Handle` re-issues the existing root grant's
  selector. It mints no grant and creates no authority; using it still requires
  the authenticated root context.
- `Dispatcher::root(request)` / `Dispatcher::service(request)` are the fixed
  entries. They build the `AuthCtx` from the instance id, the compiled-in
  manifest and the boot id; the request cannot name or select a principal.
- `Request` = `Use { handle, effect }`, `Attenuate { parent, rights, scope }`,
  `Delegate { parent, target, destination, rights, scope }`. A request carries
  selectors only; every field is rechecked.
- `Response` = `Used(UseReceipt)`, `Attenuated(Handle)`, `Delegated(Handle)`.
- `Effect` = `Read | Write`, a closed enum. There is no bit pattern outside the
  set and no default arm in `Scope::allows`, so an effect cannot be mapped to
  the wrong scope by a value the object does not recognize.

`Handle` is `Copy` but opaque: its fields are private, it has no public
constructor, and the only sources are `root_handle`, attenuation and delegation.
Its bits are untrusted selectors. Every use resolves them in the authenticated
domain's namespace and checks the instance, and the full
domain/local/serial/object identity, plus the grant's holder, rights and scope.
A handle copied between domains is denied; a handle from another dispatcher
instance is `Stale`; copying bits never creates a grant. As C3 states,
same-domain handle discovery is not treated as a protection boundary.

`UseReceipt` records that one effect was admitted. It is evidence, not a
credential: no operation accepts it, and it cannot be used to retry or derive
authority.

## Transitions and exact outcomes

Every transition checks in a fixed order and commits at one point. A pre-commit
error leaves the whole state unchanged (`unchanged` in the spec, which includes
the instance id, manifest, boot id, slots, serial counter, admission counter and
delegation flag). The spec states success exactly, not just soundness:

```text
Core::use_grant   says r.is_ok() == use_admissible(old, ctx, handle, effect)
Core::attenuate   says r.is_ok() == attenuate_admissible(old, ctx, parent, rights, scope)
Core::delegate    says r.is_ok() == delegate_admissible(old, ctx, parent, target, destination, rights, scope)
```

so a request is rejected iff it fails the named predicate. The error variants
below describe the executable check order; the transition postconditions do
not prove the exact `Error` variant.

`use_grant`, in order: context instance equals the core's (`Stale`), boot id
(`Stale`), exec class (`Unsupported`), domain is one of the fixed two (`Denied`),
handle instance equals the core's (`Stale`), handle domain equals caller domain
(`Denied`), local in range (`Invalid`), slot holds a grant (`Stale`), handle
serial/object match (`Stale`), grant holder equals caller (`Denied`), `may_use`
(`Denied`), scope allows the effect (`Denied`), admission counter not exhausted
(`NoSpace`). Commit increments `admissions` and returns the receipt.

`attenuate`, in order: the same context checks, parent instance (`Stale`), the
parent-holder check, the parent holding both `may_use` and `may_derive`
(`Denied`), requested rights/scope within the parent (`Denied`), serial not
exhausted (`NoSpace`), a free local in the caller's domain (`NoSpace`).
Commit installs one new grant at the first free local with the parent's object,
the requested rights/scope, a fresh serial and the parent link, and increments
`next_serial`. Only that one slot changes.

`delegate`, in order: the same context checks, parent instance (`Stale`), the
parent-holder check, the parent holding both `may_use` and `may_derive`,
rights/scope within the parent, permit source equals caller (`Denied`), target
id equals the permitted domain (`Denied`), destination in
range (`Invalid`), destination equals the permitted slot (`Denied`), rights/scope
within the permit (`Denied`), permit not already used (`Denied`), serial not
exhausted (`NoSpace`), destination slot empty (`NoSpace`). Commit installs the
service's grant with the parent link, consumes the permit
(`delegation_used = true`) and increments `next_serial`.

The public entries repeat the instance, boot-id, class and domain checks, then
dispatch.

Derivation is conjunctive: a parent must hold **both** `may_use` and
`may_derive` to attenuate or delegate. A derive-only grant can still exist as a
child, but it can neither mint children nor consume the one-shot delegation
permit. Rights
that are deliberately independent of Use would be a separate reviewed extension
of C3, not a feature of this slice.

## Verification evidence

`scripts/authority-verify.sh` runs, after checking the exact pinned Rust and
Verus release and commit from `verification/toolchain.lock.json` (no fallback):

1. `verus --no-cheating --crate-type=lib crates/authority/src/lib.rs`. Current
   result: **80 verified, 0 errors**. The source contains no `assume`, `admit`,
   `external_body` or `unsafe`.
2. The same source compiled as host tests, then executed: **12 tests pass**.
3. Negative compile probes proving `Handle` fields, `InstanceId`, `AuthCtx`,
   `GrantKey` and `Dispatcher::core` are unreachable outside the crate, plus a
   positive probe that the public API is usable and a bounded external probe of
   the cross-instance case.

Proved postconditions:

- `BootstrapToken::consume`: `Ok` iff `manifest_valid`; on `Ok` the core is in
  `is_booted` state for that manifest and instance id (exact slots, root grant,
  reserved slot, instance id, boot id, serials, counters).
- `boot_core`: succeeds, and yields the booted state for the fixed manifest and
  the given instance id.
- `Dispatcher::bootstrap`: the fixed manifest always validates, so the only
  possible failure is `BootError::Exhausted` from the issuer.
- `Core::use_grant`: exact success characterization; on `Ok`, `use_admitted`
  states that the receipt names the resolved grant and effect and that only
  `admissions` changed; on `Err`, nothing changed.
- `Core::attenuate` / `Core::delegate`: exact success characterization; on `Ok`,
  `child_installed` states holder, object, requested rights/scope equal to the
  checked values, rights/scope within the parent (and, for delegation, within the
  permit), the permanent parent link, the fresh serial, the exposed handle and
  its instance id, the changed slot being the installed one and no other state
  drift; on `Err`, nothing changed.
- `successful_scenario`: proved `true` as an executable function. It is the
  non-vacuity witness: it boots, uses the root for `READ` and `WRITE`,
  attenuates to `USE_ONLY`/`READ_ONLY`, uses the child for `READ`, delegates to
  `Service`, and uses the delegated grant as `Service`, all through the real
  transitions.
  `--no-cheating` plus this witness is what rules out a reject-everything spec.

Host tests cover: the positive witness, the fixed entries committing once,
cross-domain replay and forged/stale/out-of-range selectors, rights and scope
amplification (including a derive-capable child that may not widen), a
derive-only parent being denied a delegation that leaves the permit, the serial
and the admission counter untouched, delegation destination/one-shot/target
checks, cross-instance selectors being `Stale` while each instance's own
selector still works, the full-destination `NoSpace` path, failure atomicity,
the receipt naming the requested effect, and manifest inventory checks.

The probe crate sees `Handle` fields as private (`E0451`), `AuthCtx` and
`GrantKey` as private (`E0603`), `InstanceId`'s field as private (`E0451`), and
`Dispatcher`'s core field as private (`E0451`). Privacy of those types is
therefore checked by the compiler, not only asserted in prose; it is not a Verus
theorem about code outside the crate. The external probe boots two dispatchers
through the public API, confirms an `A` handle is `Stale` at `B` (and the
reverse), and confirms each dispatcher's own selector still works. A host unit
test independently checks that rejected requests leave the admission counter
unchanged.

Tests above are evidence, not proof status; only the Verus postconditions are a
proof, and only for this source under the named toolchain trust.

## Contract status

| Field | Value |
| --- | --- |
| Status | `verified` ([verification.md](verification.md)) |
| Scope | `crates/authority/src/lib.rs`, the executable contract stated above |
| Assumptions | `TOOL-VERUS` for the internal boot and transition contracts. Public routing and the host issuer are separate boundaries below. |
| Not claimed | the rest of the M2a proof gate, M2b/M3, kernel linkage, hardware |

The transition contract above is `verified`: no project-local axioms and no
unpaid external contracts for the checks and frames it states. It is not the
full M2a gate either, because that gate requires admission versus revoke, and
this increment has no revocation.

Instance separation is `conditionally_verified`: the proved admission
predicates reject a foreign instance id. Applying that fact to two host
instances depends on the issuer giving them distinct ids and the host wrappers
routing to their own core. Cross-instance rejection is also tested end to end.
Issuer uniqueness itself is reviewed and tested, **not proved**. Its current
argument relies on Rust atomic semantics and on inspection that no public
bootstrap bypasses the issuer. The Verus run uses vstd's external atomic specs
for the `load` and `compare_exchange` calls. The retry loop's termination under
contention is not proved and is not part of the separation claim.

### M2a proof gate ([contracts.md](contracts.md#evidence-and-minimum-test-matrix))

| Gate item | This slice |
| --- | --- |
| Executable transitions | Internal `BootstrapToken::consume`, `boot_core`, `Core::use_grant`, `Core::attenuate`, and `Core::delegate` contracts are proved. Public request dispatch and role routing are tested and reviewed, not proved against those contracts. |
| Admissible success and defined denial | Each core transition proves `Ok` iff its named admissibility predicate. Exact rejection variants are only inspected and tested. |
| Root provenance | Public host bootstrap installs one root in a new synthetic core via `BootstrapToken::consume` and the fixed checked manifest. No runtime request mints a root in an existing core. |
| Attenuation | Covered: `child_installed` gives bounded rights/scope, same object, parent link, fresh serial, one-slot write frame |
| Admission versus revoke | **Not covered**: there is no revocation, no admission fence, and no cut |
| Stale identities | Covered: instance id, boot id, domain incarnation, slot serial, object incarnation, and grant holder are rechecked on every use |
| Trusted caller binding and bootstrap ingress | Named: `AuthCtx` is constructed only by the fixed `root`/`service` entries; the trusted composition root holds `&mut Dispatcher`; the one-time token is per core instance; instance ids come from one private issuer (uniqueness not proved) |

### M2a host cases ([contracts.md](contracts.md#evidence-and-minimum-test-matrix))

| Required case | This slice |
| --- | --- |
| Valid bootstrap use, attenuation, delegation each commit once | Covered by `successful_scenario` and `positive_witness_runs`/`public_entries_commit_once` |
| Reject invalid caller/holder | Covered: `Denied` on handle-domain, holder, right or scope mismatch |
| Cross-domain replay | Covered: a root handle at the service entry and a delegated handle at the root entry are denied |
| Stale handle/instance | Covered: forged serial, object incarnation, empty slot, out-of-range local, wrong domain incarnation, and a handle from another dispatcher instance (`Stale`) |
| Escalation or narrowed-right use | Covered: rights/scope widening is denied at attenuation and delegation; a write through a read-only child is denied |
| Delegation into a wrong or full slot | Covered: wrong target/destination and one-shot reuse are denied; full destination returns `NoSpace` |
| Revoke a subtree; affected use denied at/after the cut; valid sibling use admitted | **Pending**: no revocation in this increment |
| Pre-commit cancel and full-table failure leave no changes | Full-table failure and all pre-commit errors are covered by the `unchanged` postcondition and failure-atomicity test; cancellation is **pending** (no cancel path) |
| Outstanding synthetic effects block completion | **Pending**: no effect ledger or retirement |
| Duplicate/old ticket cannot finalize reused slots | **Pending**: no ticket or slot reuse |

## Trust boundaries and gaps

- **This is a host-harness API, not authenticated kernel ingress.** Anyone
  holding `&mut Dispatcher` can call either fixture role; public `bootstrap`
  provisions a new independent synthetic root, not authority in any existing
  instance. A trusted harness controls custody. The request does not itself
  select a caller. Kernel caller binding, public-wrapper refinement and a general
  inductive grant-forest invariant are not proved here.
- **One-time is per instance.** `BootstrapToken` is linear and private, and each
  `bootstrap()` call consumes one, so one core is installed per instance id. The
  image must call the C1 entry once; a process-global one-shot is not proved
  here.
- **The host-fixture instance issuer is trusted and unproved.** `bootstrap`
  takes its instance id from one private process-wide `AtomicU64`, which stops
  issuing at `u64::MAX` rather than wrapping. Distinctness of the ids it hands
  out is a runtime property of that atomic, not a theorem; the retry loop's
  termination is not proved; and the code relies on vstd's external specs for
  atomic load/compare-exchange. This is deliberate host provisioning for the
  slice. It is **not** a kernel primitive, and this slice makes no claim about a
  fleet, several boots sharing a process, or two independently created issuers.
  At C1 integration the boot path must supply the boot-unique id and the claim
  must record it.
- **The manifest is fixed.** `validate_manifest` is proved to identify the
  checked inventory, but in this slice it only ever receives the compiled-in
  fixture. Parsing an untrusted manifest and holding it to this contract is not
  in scope.
- **No revocation or liveness.** There is no `Revoke`, no admission fence, no
  parent/ancestor liveness check, no retirement ticket, no outstanding-effect
  ledger and no cancellation. "No use after revoke" is absent rather than
  proved. Parent liveness is trivial only because no grant is ever removed.
- **No retirement or slot reuse.** Slots are never freed; serials never wrap
  (`NoSpace` instead). `Busy` and `Cancelled` are defined but unreachable;
  `Unsupported` is reachable only for a non-`Core` execution class, which has no
  public constructor.
- **Serialized only.** Transitions take `&mut self` and there is no interrupt or
  concurrent entry. The C2 single-owner discipline is a usage assumption, not a
  theorem, and no lock or memory ordering is modeled.
- **No hardware, no isolation, no ABI.** Nothing here is linked into the kernel
  image or claimed for a CPU, MMU, or Linux userspace. The proof trusts Verus,
  vstd, the bundled solver, and Rust lowering and linking, per
  `verification/inventory.json`'s `TOOL-VERUS` limitation.
- **Test-only reach.** One host test writes `SlotEntry::Reserved` into the
  delegation destination directly to exercise `NoSpace`. That is not a verified
  transition and creates no authority; every other test uses public entries.
- **Unlinked evidence only.** `verification/verify.py` runs the host checks and
  `verification/inventory.json` records their scope. Neither puts this crate
  into the kernel image.

## Next increment

Revocation with an admission fence, retirement tickets, an outstanding-effect
ledger with drain and finalize, and removal/reuse of grant records, including
ancestor liveness and the concurrency cut. Then: wire `boot_core` and the fixed
entries into the C1 image path with a boot-unique instance id from the boot path
(replacing the host-fixture issuer as the kernel's source) with separately
reviewed linkage and caller binding. Only then consider additional domains,
objects and an untrusted manifest source.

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
