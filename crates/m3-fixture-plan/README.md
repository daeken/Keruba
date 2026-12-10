# `m3-fixture-plan`: host-only plan for the M3 static fixture

Pure, bounded geometry for one slice of [C8](../../docs/contracts.md): inspect the reviewed
400-byte static AArch64 Linux fixture, reject layouts outside the closed profile, and describe the
prospective one-page RX image, one-page stack, fixed initial stack recipe and guard. This is a
host-only slice. It performs no load, copy into guest memory, mapping, ownership transfer or EL0
entry, and it links into no kernel image.

The normative inputs are the approved external design and acceptance addendum:

| Document | SHA-256 |
| --- | --- |
| `/Users/daeken/keruba-oracle/m3-fixture-intake/DESIGN.md` | `44915cf796f573c284e70df83732bab0bbe3cc7a98d163d3bc01846f026326af` |
| `/Users/daeken/keruba-oracle/m3-fixture-intake/IMPLEMENTATION-ACCEPTANCE.md` | review addendum to that design |
| `/Users/daeken/keruba-oracle/m3-fixture-intake/WRITE-EXIT-SKETCH.md` | `71e991ac3b59680b6a3f063a9de4b824755e2c955adc6d9325688db47f57304b` |

The first two documents remain the normative basis for the structural planner. The third is the
approved, shorter basis for the modeled write/exit seam below; the longer `WRITE-EXIT-DESIGN.md` is
archival and is not implemented here.

The frozen artifact is **not** in this repository:
`/Users/daeken/keruba-oracle/runs8/keruba-linux-reference-19vniruj/fixture`, 400 bytes, full-file
SHA-256 `cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34`.

## Status

| Item | State |
| --- | --- |
| Structural rejection/acceptance and plan derivation (`inspect`) | specified, implemented, host-tested; **not proved** |
| Synthetic host tests (no external bytes) | 40 library + 13 witness-bin tests, default `cargo test` |
| Modeled `write`/`exit` seam over the RX page (host data check) | implemented, host-tested; **not proved, no EL0 run** |
| Real-artifact witness (explicit path, pinned digest, same snapshot) | separate mandatory offline command |
| Proof inventory / compatibility matrix | deliberately unchanged; this slice adds no `verified` claim |

This crate is `specified_unverified` in the sense of [verification.md](../../docs/verification.md):
the contract below is authoritative for review, but no Verus proof or proved refinement exists. A
green test run is evidence about the test inputs, not a proof and not fixture admission.

## Two separate results

1. **Structural admissibility is deterministic.** `inspect(&[u8]) -> Result<Plan, Reject>` returns
   `Ok` exactly when the closed profile predicates hold: bounded size, one complete `Elf64_Ehdr`
   with the pinned identity, one 56-byte `PT_LOAD` record, exact `PF_R|PF_X`, `0 < filesz <= memsz`,
   checked file/memory/rounded-page intervals, the gABI 4096-byte offset/VA congruence and the
   separate `p_align` congruence, headers covered by the load and initialized VAs, exactly one page
   inside the private aperture and disjoint from the whole guard and stack pages, and a 4-byte
   entry instruction inside initialized executable bytes and outside both translated headers.
   Rejection is a closed [`Reject`] variant. A multiply malformed candidate may return any
   applicable reason; only unrelated single faults have a stable tested reason, and no caller should
   depend on reason priority for a decision.
2. **The returned `Plan` is the actual prospective geometry and recipe for that input.** Its fields
   are derived with checked arithmetic from the decoded record, not filled from the literal expected
   answers. For the frozen shape it is:

| Plan part | Frozen-shape value |
| --- | --- |
| Entry | `0x400078`; instruction span `[0x400078,0x40007c)` |
| RX page | `[0x400000,0x401000)` |
| Copy | file `[0,0xbb)` to page offset `0` |
| Initialized | `[0x400000,0x4000bb)` |
| Declared load / declared zero fill | `[0x400000,0x4000bb)`; zero-fill tail empty |
| RX zero remainder | `[0x4000bb,0x401000)`, 3909 bytes |
| EHDR / PHDR | VA `[0x400000,0x400040)` / `[0x400040,0x400078)`; entry size 56, count 1 |
| Guard | `[0x401000,0x402000)`, unmapped, no frame |
| Stack page | `[0x402000,0x403000)`, user RW/NX |
| Stack pointer / suffix / prefix | `0x402f70`; suffix `[0x402f70,0x403000)` (144 bytes); zero prefix `[0x402000,0x402f70)` |
| `argv[0]` | `[0x402ff0,0x402ff9)`, `/fixture\0` including the NUL |
| Stack words | `1, 0x402ff0, 0, 0, 3, 0x400040, 4, 0x38, 5, 1, 6, 0x1000, 9, 0x400078, 0, 0` |

The population recipe is: zero each whole owned page, copy exactly `copy_file` to
`copy_page_offset`, then write the fixed stack suffix. That covers declared zero fill and page
slack, and copies no non-loaded file suffix byte. It deliberately says nothing about real RAM being
zero or about any destination being owned.

The recipe itself is pinned independently of the fixture, so its bytes can be compared without
re-deriving them:

| Generated value | SHA-256 |
| --- | --- |
| 144-byte stack suffix at `0x402f70` (`[0x402f70,0x403000)`) | `43312bb9a6a449c4ff21c132b0c467f11b516e368127deb4ca23cddcbe035e4e` |
| Whole stack page: zero prefix plus that suffix | `e3277935d1c3b2dd0dedc430f2f78a6f43a722122268c60f4af24359e36bb046` |

These are digests of *our planned recipe*, not observations of Linux initial-stack behaviour.

These two results are not interchangeable. Structural success over unaudited bytes gives geometry
only; fixture admission separately requires the pinned full-file digest on the same immutable
snapshot that was inspected. A caller-provided digest or plan is never evidence.

## Closed profile details

* The candidate is at most `0x1000` bytes, and an entire 64-byte EHDR plus the one PHDR record must
  be present. `e_phentsize` must be 56 and `e_phnum` must be 1 before any record is visited;
  `e_phoff >= 64` prevents the table from reusing EHDR bytes. Extended numbering (`PN_XNUM`), zero
  records, a second record and every non-`PT_LOAD` type are rejected, with no ignore path.
* Fields decode bytewise as little-endian. No struct cast, native alignment assumption, pointer,
  callback or architecture operation is used. `p_paddr`, section headers, symbols, `EI_PAD`,
  relocations, dynamic data and notes are not load inputs.
* File offsets and VAs are `u64`; narrowing to `usize` happens only after a fallible range check
  against the bounded host slice. Every addition, subtraction, multiplication, page rounding and
  stack size is checked. Nothing is clipped, wrapped or saturated.
* The EHDR file span `[0,64)` and PHDR file span must be contained in the load's *file* interval,
  not merely in the input or in `p_memsz`. Their translated VAs must be inside initialized bytes.
  The PHDR table VA is the `AT_PHDR` value; it is not derived from `e_entry` or a section address.
* Because the EHDR is covered from file offset 0, every admissible `p_offset` is 0, so the 4 KiB
  congruence pins `p_vaddr` to a page multiple; with one page inside the aperture and disjoint from
  guard and stack, `p_vaddr` is exactly `0x400000` and the headers are never relocated. `p_align` is
  read as the gABI does: 0 and 1 mean no alignment requirement, and otherwise it must be a power of
  two whose own modulus both file offsets and VAs satisfy. So `p_align = 1` cannot mask a shifted VA,
  `p_align = 0x200000` is admissible at this base, and `p_align = 0x800000` is not.
* The rounded load extent is `page_floor(p_vaddr)` through `page_floor(p_vaddr+p_memsz-1)+0x1000`,
  and must be exactly one page inside `[0x400000,0x403000)`, disjoint from the guard and stack
  pages. Colliding code is never relocated or merged with the stack; it is rejected.
* The entry is 4-byte aligned and its four-byte instruction span must lie in initialized
  executable bytes and outside both translated headers. An entry in page slack, declared zero fill
  or the stack is rejected; adjacency to the PHDR end is allowed.
* `rx_zero` deliberately runs from the *initialized* end to the page end, so it covers the declared
  zero fill and the undeclared page slack together; the two remain distinct fields and an accepted
  `memsz > filesz` candidate distinguishes them.
* Stack placement is a private pure helper: checked `16*8 + 9`, checked padding to 16, descending
  placement from the aligned page top, `lo <= SP < hi`, and the whole word vector, string and
  padding within the page. Production uses only the fixed page-aligned stack extent; there is no
  caller-supplied stack pointer, size, argv or auxv.
* `Extent` is a half-open interval. An empty or reversed extent designates no byte: it overlaps
  nothing and `contains` treats a reversed `other` as containing nothing, while an empty `other` is
  contained at any point inside `self`.
* The three pointer referents use checked span containment and are not interchangeable:
  `argv[0]` is the whole `/fixture\0` in the initialized stack suffix, `AT_PHDR` is the whole
  56-byte table in initialized ELF bytes, and `AT_ENTRY` is the full four-byte instruction in
  initialized ELF bytes.

## Explicit real-artifact witness

Default tests are synthetic and relocatable; they never read the replay directory. Passing them is
not completion evidence. The separate witness takes an explicit path and must be run for this
slice:

```sh
bash crates/m3-fixture-plan/witness.sh /Users/daeken/keruba-oracle/runs8/keruba-linux-reference-19vniruj/fixture
```

`witness.py` opens that path once with `O_RDONLY | O_NONBLOCK | O_CLOEXEC`, rejects it unless
`fstat` on that same descriptor says it is a regular file, and only then reads unbuffered, never
more than 401 bytes in total, requiring exactly 400 followed by an observed EOF. A buffered `open`
would be wrong here: it can park on a FIFO with no writer before any bound applies and can prefetch
past the window. It then checks the pinned full-file and copied-prefix SHA-256 values on that same
in-memory snapshot and pipes those exact bytes to the small Rust harness. The harness receives no
path and no digest, reads at most 401 stdin bytes, re-inspects the same bytes, and compares the
plan, raw ELF fields, a two-page model and the three referents against independent literal values.
The harness builds the stack page from the *plan's own* recipe fields and emits it, and the wrapper
hashes the 144-byte suffix and the whole page against the two pinned recipe digests above, so a
changed recipe cannot pass unnoticed. The same run also requires refusal of an absent path, a
trailing byte, a short read, a wrong full-file digest, an unwritten FIFO, a directory and a forged
stack page, and separately shows that flipping byte `0xbb` in the non-loaded suffix is denied by
digest admission while leaving the structural plan unchanged, and that rewriting the actual
fixture's BSS header (`p_memsz`, grown into the same-page zero fill) stays structurally admissible
but is still denied by digest. The mutations are temporary test
copies, never replacements of the artifact. A missing or mismatching real artifact fails the
witness; it is never skipped or substituted.

The witness is deliberately not configurable: there is no option to substitute another executable.
`witness.sh` builds the in-tree harness with the pinned local toolchain and `witness.py` derives that
same path itself, so the run means "this snapshot, this reviewed harness". The wrapper prints
`host snapshot identity matched` after custody and admission, and a neutral completion line only
after every self-test. Both wrappers resolve a caller-relative fixture path before they `chdir`, and both
build with `--locked`.

No QEMU, kernel, guest or network access is involved. The witness admits nothing at runtime: it
only binds one inspected snapshot to the reviewed constants.

## Modeled `write`/`exit` seam (host model, no execution)

One private module of the same witness binary implements only the approved short sketch above. A
session owns the 4 KiB RX page built from the admitted snapshot, an 11-byte stdout record and
`Live | Stopped`; it takes raw `x8, x0, x1, x2` values as plain test inputs and returns
`Returned(value)`, `Exited(low_byte)` (a stop, not a return), or `NotLive` for any call after a stop.
The stopped state retains that masked exit byte: a later write or a later exit with a different
status returns `NotLive` and leaves the reason and the record unchanged.

Policy (Keruba choices, not Linux observations): only the full-width fd 1 is stdout, anything else
is `-EBADF`; raw `count > 11` is `-EINVAL`; `count == 0` returns 0 without inspecting the pointer;
`src + count` is checked and the whole interval must lie in `[0x400000,0x401000)` or it is `-EFAULT`;
a full record is `-ENOSPC` without changing its bytes; any other syscall number is `-ENOSYS`. A
successful call stages the copy in a fixed owned buffer, commits it to the record in one step and
returns the count. Every rejected call preserves the record and length.

The witness itself runs `write(1,0x4000b0,11)` then `exit(42)` over that same plan-built page and
asserts, with Rust values only, that the committed record is the fixture's `KERUBA M3\0\n` including
NUL and LF, the return is 11, the stop is `Exited(42)`, and a later call is `NotLive`. It prints
nothing new: this is a host data check over one page, not an execution, and no Python or shell
custody changed. Unit tests cover an alternate payload, split appends and capacity, an inclusive
last page byte, source mutation after commit, non-stdout and high-bit fds, raw syscall numbers
outside 64/93, oversized and high-bit counts, zero length with an invalid pointer, low/guard/crossing
and wrapping ranges, exit-status masking, and calls after the stop.

## Proof statement (unverified)

The intended executable contract is: with no precondition, `inspect` returns `Ok(plan)` iff the
profile predicate above holds, and then `plan` equals the checked derived geometry and recipe;
rejection returns no partial plan. A companion obligation is that no input can cause an
out-of-bounds access, panic, wrapped address or truncated interval. An executable Verus source and
proof are **not** present. These obligations remain stated, not discharged; host tests do not
change that status, and this crate edits neither `verification/inventory.json` nor the compatibility
matrix.

## Not this crate

There is no runtime ELF-file service, no load/copy/map/populate API, no destination-address
parameter, no owned frame, no user address-space or context operation, no `unsafe`, no kernel
linkage, no heap or dependency in the library, no digest-as-authority, and no arbitrary-ELF or
general multi-`LOAD` support. The modeled session adds no trap or SVC decode, origin, identity,
epoch, grant, revocation, mapping, receipt or retirement state, and no user context; its record is
a private array, not a console or fd. The fixed VAs are proposed private identifiers, not pointers and not
evidence that they are free in Keruba. The byte plan does not establish page-table permissions,
ASID/root availability, M2b pool reuse, copy/zero effects or instruction visibility. Those, plus
trap dispatch, output authority and any paired Linux comparison, remain later C8 gates.

## Commands

```sh
cd crates/m3-fixture-plan
cargo test                 # 40 library + 13 witness-bin synthetic tests, no external bytes
bash check.sh /path/to/frozen/fixture   # tests, clippy, fmt, structural probe, real witness
```

The repository root `.cargo/config.toml` selects the bare-metal M1 target; this host-only package
overrides it in `.cargo/config.toml`. On a different host set `CARGO_BUILD_TARGET` to that host
triple (the committed default names the macOS arm64 development host). `witness.sh` derives the
host triple from `rustc -vV` explicitly instead of relying on the override.

## Limitations

* Only the closed one-record `ET_EXEC`/`EM_AARCH64` profile is supported. Other valid ELF layouts
  are rejected, not generalized.
* The synthetic tests share the frozen *geometry* with deliberately different payload and
  non-loaded bytes. They exercise the real code path but are not evidence about the artifact.
* The real witness covers exactly one artifact digest and one proposed geometry. It is Linux-side
  replay provenance for that file, not a Keruba run and not C8 compatibility evidence. The two
  pinned recipe digests describe our planned pages only; they say nothing about what Linux produced.
* Structural inspection ignores the non-loaded suffix; only digest admission distinguishes a
  suffix mutation. That separation is intentional and is exercised by the witness self-test.
* The modeled `write`/`exit` seam is a host data check: no EL0 execution, no trap or SVC, no real
  stdout, no console, no fd, no authority, no ownership or retirement, and no proof. Its policy
  values are Keruba choices, not observations that Linux rejects the same calls. The one successful
  sequence asserts the payload bytes already checked in the admitted snapshot; it is not a second
  artifact observation and not a paired Linux result.
* No claim is made about Linux initial-stack layout generally, vDSO, `AT_RANDOM`, credentials,
  environment strings, dynamic linking or interpreter support.
