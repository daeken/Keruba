# `frame-pool`: the M2b scratch frame lifecycle core

Host-tested lifecycle for one slice of [`docs/m2b-platform.md` §3 and §4](../../docs/m2b-platform.md):
two pool frames behind one scratch window, from the initial scrub through reserve/publish/report,
withdrawal and receipt acknowledgement, the private scrub, and the single finalization that hands a
frame out again with a fresh identity. This is a host-only model. It links into no kernel, performs
no store and claims no hardware behaviour.

## Status

| Item | State |
| --- | --- |
| Two-frame lifecycle, closed refusal set, witness | host tests, 43 passing |
| A/B discriminator model walk (`the_ab_discriminator_produces_b_and_refuses_a`) | host test witness |
| Composed probe image (`kernel/m2b-frame-probe`) | one pinned QEMU boot, exactly 17 complete serial lines once each (15 A/B, then the recoverable-fault pair carrying the observed `elr=`/`spsr=`); image sha256 `976abc677613628bbd27319f6eb4dd95233757b1a622513e9f57d96c3c82543d`, checked before boot |
| Terminal-slot panic image (`--features panic-image`, bin `m2b-frame-panic-probe`) | its own linker script (three PT_LOADs, no tables arena, MMU off) and its own enforced sha256; one pinned QEMU boot, exactly 4 complete serial lines once each (boot, `SP_EL0` switch, banner with `kind=0 esr=0x56000000 elr=__m2bf_sp0_svc+4 spsr=0x3c4`, location line), clean PSCI off; of the fifteen terminal vector slots it executes `+0x000` only |
| Executable-section scan | every 4-byte unit of each image's pinned executable section (`.m2bf_rx` / `.m2bfp_rx` at `0x4008_0000`, `0x8000` bytes: 8192 units, 7188 instructions and 1004 `.word` literal-pool words), each `.word` decoded back to an instruction; no atomic RMW from the three closed families in any unit, no `.word` in the vector table, every undecodable word named by an instruction of the section, and every direct branch landing on an instruction |
| Executable-section rejections (`frame_smoke.py --mutations`, and the same rows inside `terminal_smoke.py --mutations`) | 5 planted per image (LSE `ldadd`, exclusive-monitor `ldxr`, FEAT_LS64 `ld64b`, an undecodable word nothing names, and a branch into the pool), each refused for the stated reason; the `ldadd` row was accepted before the scan decoded `.word` units |
| Terminal-slot rejections (`terminal_smoke.py --mutations`) | 6 oracle and 10 artifact defects, each refused for the stated reason |
| Vector-gate image (`--features vector-gate,<row>`, bin `m2b-vector-gate-probe`) | fourteen builds, each with its own enforced sha256, three PT_LOADs and no tables arena (MMU off); one pinned QEMU boot each, exactly 4 complete serial lines once each (boot, GIC readback, `ok` or self-test `FAIL` banner with `kind`/`spsr`/`elr`/`intid`, location line), clean PSCI off; executes ten slots, one per build - the current-EL IRQ/FIQ slots `+0x080`, `+0x100`, `+0x280` and `+0x300`, and the six lower-EL slots `+0x400` (sync `svc`), `+0x480` (IRQ) and `+0x500` (FIQ) in AArch64 and `+0x600` (sync `svc`), `+0x680` (IRQ) and `+0x700` (FIQ) in AArch32, all six entered by an `eret` whose `SPSR_EL1` and `ELR_EL1` the row writes itself - with four builds keeping one deliberately wrong expectation each (kind, SPSR, ELR, INTID) to show the gate printing `FAIL` |
| Vector-gate rejections (`vector_gate_smoke.py --mutations`) | 8 oracle, 6 artifact and 5 word defects per scenario, each refused for the stated reason, plus 1 declaration defect on every build and 3 more on each of the six lower-EL builds |
| Recoverable vector audit (`handler_check.py --mutations`) | `vectors.s` as a scratch `ET_REL` object, 12 planted mutations, each rejected for the stated reason; a check no mutation reaches stays defensive |
| Executable window decisions | [Verus with shared sources](../../verification/frame-window/README.md) |
| Entire pool, linked composition and hardware | inventory `specified_unverified` |

`bash crates/frame-pool/check.sh` is the only runner. It pins Rust from
`verification/toolchain.lock.json` - through `RUSTUP_TOOLCHAIN`, so the pin binds
the `rustc` `PATH` resolves; an exported `RUSTC` is not checked by that guard and
only cargo's `rust-version` rejection (exit 101) stops a compiler outside the pin
- runs the host tests with the witness line required, runs clippy
and rustfmt, structurally confirms the source has no `unsafe`, no `std`/`alloc`, no includes and no
dependencies, builds the library `no_std` for `aarch64-unknown-none-softfloat`, checks that only
`image.rs`, `panic_image.rs` and `vector_image.rs` of the probe contain unsafe code, audits
`kernel/m2b-frame-probe/src/vectors.s` as a scratch `ET_REL` object with
[`handler_check.py --mutations`](handler_check.py) (sixteen slots, the exact handler sequence, 12
rejected source mutations), boots the probe through [`frame_smoke.py`](frame_smoke.py), which
enforces the reviewed image SHA-256, checks the linked slots and handler, decodes every 4-byte unit of
the pinned executable section (including the 1004 `.word` literal-pool words), plants three atomic,
one undecodable and one branch defect in those words and shows them refused, and compares the settled
serial log with exactly the seventeen expected lines once each, and then builds and boots the
second, separately linked terminal-slot panic image through [`terminal_smoke.py`](terminal_smoke.py),
which pins its digest, its three-LOAD layout, its probe instructions, its four serial lines and its
ten rejected artifact defects (plus six oracle defects), and finally builds and boots the third,
separately linked vector-gate image fourteen times - one row per build, ten of them entering a slot
and four keeping one deliberately wrong expectation each - through [`vector_gate_smoke.py`](vector_gate_smoke.py), which pins each
digest and layout, the row's prologue, the ten-instruction gate capture, the single `DAIFClr` and the
entry `DAIFSet` (or their absence on a lower-EL row, whose `eret` loads the `PSTATE` it wrote), the
row's own `SPSR_EL1`/`ELR_EL1` declaration derived from its `mov` and `adr`, arms one GICv3 group
and compares its four serial lines and an acknowledged INTID.

## What it models

`Pool::new` leaves both frames `Fresh` with no grants. The lifecycle is
`Fresh -> FreeClean -> Reserved -> Mapped | Uncertain -> Withdrawn -> Scrubbed -> FreeClean`, plus a
terminal `Quarantined`. The shared window holds at most one reservation, live leaf,
scrub pass or unresolved effect. A possibly published install retains its exact
request through `ClearAfterUnknown`. Either withdrawal retains the exact receipt
until acknowledgement. While unresolved, neither frame can start a reservation,
initialization or scrub. Quarantining the subject leaves this obligation in
place permanently. This is an invariant of the whole pool, even when the
other frame is independently eligible.

Every handle — `Grant`, `Mapping`, `Receipt`, `ScrubPass`, `Scrub` — is plain data that confers
nothing; whoever holds the `Pool` decides. The crate's job is to refuse the sequences the contract
must refuse: a reservation on a frame whose previous withdrawal is unacknowledged, a revoked grant
anywhere, a duplicate or forged receipt, a scrub without its matching acknowledged withdrawal, an
allocation before the scrub or without the latest completion, an allocation while another clean
frame is still unleased, an access through a dead mapping or outside one aligned word, and
anything at all that would leave `Quarantined` (including an outstanding receipt).

`read_word`/`write_word`/`fill_page`/`page` operate on modelled bytes; the probe performs the real
stores under the same decisions.

## What it does not claim

The atomic-RMW evidence is a text scan by the pinned LLVM disassembler over every unit of the pinned
executable section, with the data words decoded back to instructions. A word that decodes as
`<unknown>` is not thereby data: it passes only when an instruction in the section names it, and even
then what was checked is the closed family list over that disassembler's text, so an encoding newer
than the pinned toolchain, placed in a word an instruction names, decodes as `<unknown>` and passes -
the same limit the list states for instructions, FEAT_LS64 being the newest entry. The panic image, which runs with the MMU off,
is a second, larger boundary: the scan covers its executable section while every loaded byte is
executable, so an atomic RMW encoding outside the section - from the enumerated families or a
later one - would pass there (section 10 of the contract states it).

Verus checks window admission, the transitions including uncertainty and exact
receipts, and the counter successor. It does not cover the whole pool, the
sequence of image calls, the hardware steps, C6 cut, DMA or concurrency.
The probe's one recoverable exception covers exactly one pinned translation fault and resumes one
instruction; it is not a dispatcher, a task-return path, or exception handling in general, and a
fault raised by its own capture has no bootstrap. The second image executes one of the fifteen
terminal vector slots (`+0x000`, an `svc` from EL1t) and stops at the banner. The third executes
ten more: the four current-EL IRQ/FIQ slots (`+0x080`, `+0x100`, `+0x280`, `+0x300`) by arming
one GICv3 group, making the interrupt it arms pending (plus a deliberately stray second one in one
self-test) and unmasking one class, and the six lower-EL slots - `+0x400`, `+0x480`, `+0x500` in
AArch64 and `+0x600`, `+0x680`, `+0x700` in AArch32 - by an `eret` whose `SPSR_EL1` and `ELR_EL1`
the row writes itself; it has no handler, no
return path and no re-entry claim, and the four remaining terminal slots stay pinned instructions
that nothing executes. The second and third images run with the MMU off, and neither
licenses an interrupt in an image that manages the pool.
`docs/m2b-frame-pool.md` is the normative text; the verification inventory records this as
`M2B-FRAME-POOL` (`specified_unverified`).
