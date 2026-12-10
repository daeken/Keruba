# `memory-plan`: the M2b pure physical interval planner

Host-testable geometry for one slice of [`docs/m2b-platform.md` §2](../../docs/m2b-platform.md):
the pure planner that turns the declared M2b extents into validated extents, or a closed rejection
reason. This is a host-only slice. It links into no kernel image, runs no guest, and is not
admission.

## Status

| Item | State |
| --- | --- |
| Geometry contract (`plan`, `plan_ok`, `plan_geometry`, `non_ram_ok`) | verified, `--no-cheating`, 0 errors |
| Admission is exact (`r.is_ok() == admissible(d)`) | verified, no preconditions, no vacuous success |
| Nonvacuity (the reviewed values plan to the exact pinned geometry) | verified witness over literal input and literal output; 24 host tests |
| Admission, launcher, QEMU, MMU, backend | not in this crate |

`bash crates/memory-plan/check.sh` is the only runner. It pins Rust and Verus from
`verification/toolchain.lock.json`, verifies with `--no-cheating`, compiles the same source as host
tests, runs them, and structurally confirms the source has no unchecked memory access, trusted
escape hatch (`trusted`, `external_body`, `uninterp`, `admit`, `assume`) or dependency other than
`vstd` (and `std` in the test module). The run also fails unless the witness test
`positive_witness_is_the_exact_literal_plan` printed `ok`, so deleting or filtering that test cannot
leave a green run. The toolchain pin checks the release and commit the Verus binary reports, so it
establishes the identity of a trusted installation, not its provenance by digest.

## What the planner takes and returns

Input is one `Descriptor`: five plain half-open `u64` spans (`ram`, `boot_prefix`, raw `image`,
`tables`, `candidate`) plus `[Extent; 10]` and a count of declared `non_ram` spans. `image.hi` is
the observed image end and may be unaligned; the other four spans and `image.lo` must arrive
page-aligned. Every span, including the raw image, must be nonempty as declared (`lo < hi`), and a
zero-length raw image is explicitly invalid: the clause is on the declared span, not on its padded
envelope, so it holds even at the pinned aligned base where rounding would add nothing. Nothing else
enters: no profile ID, no ELF
children, no linker symbols, no address dereference, no handle, no authority.

Output is `Result<Plan, PlanError>`. `Plan` holds exactly the validated `ram`, `boot_prefix`,
rounded `image`, `tables` and `pool` spans and nothing else; success is pinned to the fixed extents,
with only the image end variable:

| Extent | Value |
| --- | --- |
| `ram` | `[0x4000_0000, 0x4800_0000)` |
| `boot_prefix` | `[0x4000_0000, 0x4008_0000)` |
| `image` | `[0x4008_0000, align_up(observed_end, 4096))`, end at or below `0x4020_0000` |
| `tables` | `[0x4020_0000, 0x4021_0000)` |
| `pool` | `[0x4400_0000, 0x4400_2000)` |

`PlanError` is closed: `BadCount`, `Empty`, `Reversed`, `Overflow`, `Unaligned`, `BadRam`,
`BadPrefix`, `BadImage`, `BadTables`, `BadCandidate`, `Duplicate`, `Overlap`, `NonRamInBank`. A
rejection returns no partial extent and there is deliberately no priority promise when several
inputs are malformed at once. The set is closed and every variant is exercised by host tests, but
only *acceptance* is proved exact: that a particular defect produces a particular reason is
implemented and tested, not formally characterized. The complement of the returned extents inside the bank stays
withheld and unavailable; it is not materialized, and neither the descriptor nor the plan carries
free space.

## What is checked

* The non-RAM count is bounded (at most ten) before the list is indexed; no entry beyond the bound
  is ever read.
* Every declared span has nonempty, ordered endpoints; the image end is rounded outward with
  checked arithmetic, so rounding past `u64::MAX` is `Overflow` rather than a wrapped address.
* The four fixed spans and `image.lo` are page-aligned, and the four fixed spans equal their pinned
  values. Because those extents are pinned by equality, their sizes (128 MiB bank, 512 KiB prefix,
  16 table pages, two pool pages), containment in the bank and mutual disjointness are constant
  facts restated in `plan_ok`; a changed constant fails verification.
* The candidate pool is the pinned two pages and is never clipped or relocated, so a pool that
  overlaps a reservation, crosses the bank boundary (straddling inside and outside) or lands in
  non-RAM/unknown space is rejected. These last three are the §2 host-test list's candidate cases;
  the crossing one has its own test and the other two sit in the pinned-deviation test.
* The image envelope starts at the pinned base, is page-aligned and ends at or below the first
  table page, so an observed end one byte past the last image page is rejected instead of clipped.
* Declared non-RAM spans are pairwise disjoint as declared (identical is `Duplicate`, partial
  intersection is `Overlap`; sharing only after rounding is fine) and, rounded outward to whole
  pages, never intersect the bank. A declaration that ends one byte inside the bank excludes the
  first bank page and is rejected; one that ends exactly at the bank start is accepted.

* The pinned extents and their cardinalities are restated a second time as bare numeric literals
  (`0x4400_0000`/`0x4400_2000`, `134_217_728`/`524_288`/`65_536`/`8_192`, ...) independently of the
  constants the implementation compares against, so growing the pool or moving the tables fails
  verification instead of silently redefining what success means.

The success condition is stated as `r.is_ok() == admissible(d)` with no precondition, where
`admissible` is spelled from the descriptor alone (pins, alignment, raw image nonemptiness and
rounding window, and every non-RAM clause). Rejection reasons remain informative only: which variant
comes back for a multiply malformed input carries no priority promise, and no caller may rely on it
for a decision.

There is no length-to-endpoint conversion, no byte multiplication and no narrowing to a smaller
address type, so the arithmetic hazards that apply to length inputs do not arise here.

## Why verification is not vacuous

Two failure modes would still verify under a weaker contract, and both are closed:

* A planner that always returns `Err` satisfies any Ok-only postcondition. The biconditional rejects
  it, because an admissible input must produce a plan.
* A contract that restates the same constants the implementation uses can be satisfied by editing a
  constant (for example a three-page pool). The witness is independent of the constants: it applies
  the real `plan` to `witness_input()`, spelled with literals including the ten reviewed non-RAM
  spans, and requires the result to equal `witness_plan()`, also spelled with literals.

A third failure mode is specific to the runtime evidence. The proof that `plan` cannot reject the
witness input rests on `assert(false)` in the rejection arm, and Verus erases that assertion, so a
compiled fallback that merely looked like the expected plan would let the named host test pass on a
real rejection. `positive_scenario` therefore returns `Option<Plan>` and returns `None` from that arm:
the postcondition still forces `Some(witness_plan())`, while the host test compares against
`Some(literal plan)` and fails if the runtime call rejected.

Both mutations were applied to this exact source out of tree and rejected by the verifier; the
rejection text is recorded with the owner's report. They are evidence about this file, not a general
mutation framework.

The witness image end (`0x400B_A123`) is synthetic: no M2b image, linker script or ELF exists yet,
so it exercises rounding rather than reporting a measurement. It is plain test data and admits
nothing.

## Trust boundary

A `Plan` is plain numbers. Reading its fields, copying it or assembling one by hand confers no
authority, no `CheckedRam`, no capability, no receipt, no mapping and no dereference, and `Plan`
fields are public only because a Verus public `ensures` cannot mention a private field. Only a
value returned by `plan` carries the geometry contract. A hand-written `Plan` equal to the pinned
geometry is still just numbers; nothing about the witness confers authority either.

Passing these values admits nothing about a machine. The planner cannot tell whether the declared
bank is RAM, whether the declared exclusions are complete, whether a DMA initiator exists, or
whether the image actually occupies the envelope it was told about.

## Not this crate

The admission adapter (a separate owner) checks the exact profile ID and non-RAM inventory against
the reviewed allowlist, the raw linker and `PT_LOAD` child observations against the image envelope,
and the paused-machine facts from `docs/m2b-platform.md` §1. Geometry that passes here with an
empty or altered non-RAM list is still unadmitted — `the_planner_does_not_check_the_device_inventory`
is a test asserting exactly that. Nothing in this crate reserves, scrubs, maps or publishes a page.
