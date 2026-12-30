# M2b frame-pool scratch provider

This document is the normative text for the first executable slice of the M2b
scratch provider: a host-tested frame lifecycle core (`crates/frame-pool`) and a
separate opt-in AArch64 image (`kernel/m2b-frame-probe`) that performs the real
page-table stores for the same decisions and runs the exact A/B discriminator of
[`m2b-platform.md`](m2b-platform.md#4-exact-ab-discriminator-and-claim-boundary)
section 4. A second, separately built image of the same package executes one of
the fifteen terminal vector slots and stops at the banner (section 10). A third
executes ten slots - four of the current-EL IRQ/FIQ quadrant, the three
lower-EL AArch64 ones and the three lower-EL AArch32 ones - under a gate that
arms one GICv3 group, enters the row with the row's own prologue or its own
`eret`, and acknowledges one interrupt (section 11). All three are what
`bash crates/frame-pool/check.sh` checks and the scope the verification
inventory records as `M2B-FRAME-POOL`, status `specified_unverified`.

## 1. Scope and non-claims

On the pinned QEMU machine the image does exactly this:

1. Checks the M1 boot contract: EL1h, all of DAIF masked, affinity 0, and the MMU
   off. It also requires `ID_AA64MMFR0_EL1.TGran4` to read `0b0000`, the encoding
   that states the 4 KiB granule is supported (`0b1111` would mean it is not).
2. Builds five fixed 4 KiB translation tables in a reserved, zero-file-back
   arena page set at `0x4020_0000`, clears every entry and reads it back, and
   checks that each of the five tables is at its contract page.
3. Installs the vector table, checks all sixteen slot labels against their
   architectural offsets, writes `VBAR_EL1` and reads it back, then enables the
   fixed regime with the reviewed `__m2bf_enable_mmu` sequence and reads
   `MAIR_EL1`, `TCR_EL1`, `TTBR0_EL1`, `TTBR1_EL1` and `SCTLR_EL1` back.
4. Runs the two-frame lifecycle of section 4 over two real pool pages and one
   managed VA, driving the host-tested model for every decision but performing
   each leaf store, scratch write, scratch read and zero-fill itself.
5. Prints fifteen exact observation lines for the A/B sequence, then runs one
   negative phase: it withdraws the last read-only window mapping through the
   same model rule and the reviewed leaf sequence, clears the record's
   `ELR_EL1`/`SPSR_EL1`/`ESR_EL1`/`FAR_EL1` slots, and reads the withdrawn VA
   once through the pinned two-instruction `__m2bf_probe_read`
   (`ldr x0, [x0]; ret`). The recoverable current-EL SP_ELx synchronous vector
   must record exactly `ESR_EL1 = 0x9600_0007`, `FAR_EL1 = 0x5000_0000`,
   `ELR_EL1` at `__m2bf_probe_read` and an EL1h SPSR, and resume at
   `ELR_EL1 + 4`, which skips the load: nothing is read and the value the load
   would have left in `x0` (the VA) is discarded. The phase prints two more
   exact lines, and the second one prints the captured ELR and the full SPSR,
   so the runner pins both. The guest itself gates `ESR_EL1`, `FAR_EL1` and
   `ELR_EL1` exactly and checks only `SPSR_EL1[3:0]`; the full SPSR is pinned by
   the runner's line comparison, not by the guest. The image then powers the
   machine off through PSCI. Any refusal it did not expect, any unexpected
   value, any other exception taken from the interrupted context - including
   any synchronous exception whose syndrome, fault address or return address
   is not exactly that one - and any failed readback reaches the `¡AY KERUBA!`
   banner and powers off instead.

The second bin of the same package (section 10) is a separate image with a
separate gate (`terminal_smoke.py`): it executes one of the fifteen terminal
vector slots and stops at the banner. It shares `vectors.s` with the image above
and nothing else, and it is not part of the seventeen-line sequence described
here. The third bin (section 11) is a separate image with its own gate
(`vector_gate_smoke.py`): it arms one GICv3 group, unmasks one class or
`eret`s to EL0 with that class already unmasked, and enters one slot per
build - one of the four current-EL IRQ/FIQ slots, or one of the six lower-EL
slots, three in AArch64 and three in AArch32. It is not part of that
sequence either, and neither probe image
licenses an interrupt in an image that manages the pool.

It does **not** claim, and must not be read as claiming:

- a proof of the full pool or the hardware. The
  [shared window proof](../verification/frame-window/README.md) establishes
  the executable software transitions in section 5. Table entries, barriers,
  stores and register accesses remain trusted for this probe.
- that the host model refines the hardware: the model is executed by the image
  and unit-tested on the host, and the two are kept in step by construction and
  review, not by a refinement proof;
- an architecture/ledger handoff, a C6 cut, a lease library, a launcher, an
  ingress gate, DMA or IOMMU policy, or a general provider API
  (`m2b-platform.md` section 3 remains specification);
- more than one window, one address space, one PE or two frames — the pool is
  fixed at two pages and B's lease is never handed out twice;
- concurrency, scheduling, preemption, retiring whole VMAs, or reuse driven by
  anything other than the single scrub completion printed here;
- a fault observation for the invalid pool block or the invalid scratch leaf:
  both are read back from the tables, not probed by an access that must fault;
- a general exception handler, an exception dispatcher, a task-return path, or
  recovery from any fault other than the single pinned read of
  `0x5000_0000`. The `+0x200` slot is recoverable only for the exact
  equalities listed in section 1 item 5 and section 7 step 7; every other
  synchronous exception, every IRQ, FIQ and SError, and every slot this image
  never enters stays terminal. Nor is it recovery from a fault raised by the
  recoverable handler itself - its frame subtraction or its capture stores -
  because that has no bootstrap: the same vector is re-entered with `SP`
  already moved and nowhere to save a frame. It cannot reach the pinned gate
  at all: a nested `ELR_EL1` is an address inside this handler, never
  `__m2bf_probe_read`. Whether it reaches the banner depends on the nested
  frame: review observed both outcomes - a nested entry whose capture runs
  fails closed as an unexpected synchronous exception (`kind=16
  esr=0x96000047`), and one whose capture store faults spins with no banner.
  Neither is designed around. The record is one pinned static, not a stack or
  task context;
- more than one terminal vector slot: section 10 executes `+0x000` only, of
  the fifteen terminal slots. The vector gate of section 11 executes ten
  more - the four current-EL IRQ/FIQ slots `+0x080`, `+0x100`, `+0x280` and
  `+0x300` under a GIC-pended interrupt, and the six lower-EL slots `+0x400`,
  `+0x480` and `+0x500` (AArch64) and `+0x600`, `+0x680` and `+0x700`
  (AArch32) entered by a row's own `eret` - and says nothing about the
  remaining four SError slots or about entering any of them by another route;
- that removing a barrier would fail, that QEMU retained a stale TLB entry, or
  anything about silicon, caches, or another machine type;
- any Linux ABI, userspace, or M3 behaviour.

## 2. Pinned profile

| Item | Value |
| --- | --- |
| Emulator | `qemu-system-aarch64` 11.1.4 (the runner refuses any other release) |
| Machine | `-M virt-10.0,gic-version=3,virtualization=off,secure=off` |
| Accelerator | `-accel tcg,thread=single` |
| CPU | `cortex-a72`, `-smp 1`, `-m 128` |
| Compiler | rustc 1.100.1, `aarch64-unknown-none-softfloat` |
| Package | `m2b-frame-probe`, feature `image` (bin is `required-features`) |
| Profile | `--release` only (see below) |

The image is a **release-profile** artifact. The linker script pins exact
segment windows and asserts their sizes, so an unoptimized build overflows them
and fails to link; that is the same limit the published `m3-el0-probe` has at
`2e4585c`, and `frame_smoke.py` always passes `--release`. A `cargo build` of
the workspace in debug therefore does not produce this image, and a debug
`--all-features` build fails in `rust-lld` with `RX overflow` rather than
silently producing a differently laid out file. Because those fixed region
budgets only fit optimised builds, `kernel/m2b-frame-probe/Cargo.toml` declares
`[package.metadata.keruba] release-only = true` in its own package metadata.
The workspace check in `scripts/x86_smoke.py` derives its exclusions from those
declarations through `cargo metadata`, so unoptimised workspace builds leave
this crate out while the release build still compiles and layout-checks it. The
declaration has to ship with the crate: a crate without it fails its own
unoptimised link.

`frame-pool` is a standalone workspace (like `crates/m7-ext4-read`), `no_std`,
`#![forbid(unsafe_code)]`, dependency-free, and `#![cfg_attr(not(test),
no_std)]`. It is a path dependency of the probe and an `exclude` entry of the
repository workspace so the workspace root does not claim it twice.

## 3. Image layout

The linker script asserts every one of these values at link time and
`frame_smoke.py` re-derives them from the built file.

| Segment | Range | Permissions | File-backed |
| --- | --- | --- | --- |
| text + vectors | `[0x4008_0000, 0x4008_8000)` | EL1 RO, X (vectors at `0x4008_1000`, 2 KiB aligned) | yes |
| read-only data | `[0x4008_8000, 0x4008_c000)` | EL1 RO, XN | yes |
| mutable data | `[0x4008_c000, 0x4009_4000)` | EL1 RW, XN | NOBITS |
| exception record (inside the RW segment, after `.bss`) | `[0x4009_3000, 0x4009_3120)` | EL1 RW, XN | NOBITS |
| stack | `[0x4009_4000, 0x400a_4000)` | EL1 RW, XN | NOBITS |
| tables | `[0x4020_0000, 0x4020_5000)` | EL1 RW, XN | NOBITS |

The tables are one `#[repr(C, align(4096))]` static holding five consecutive
pages, because the linker concatenates input fragments in its own order: five
separate statics land in an order the source cannot pin. (An early version
assumed source order and put the `TTBR0_EL1` root on the second page; the
runtime check caught it before the first boot.) The tables section is placed by
moving the location counter to the arena base *before* the output section, since
an assignment inside the section body only grows it from wherever the previous
section ended.

`.m2bf_record` is placed the same way, by moving the location counter to
`0x4009_3000` before the output section, and the script asserts that `.bss`
ends at or below that address, that the record begins there, that it is
exactly `0x120` bytes and that it ends at or below the stack bottom. It is one
pinned static with the `crates/el0-sync-capture` capture-frame layout: GPRs at
`0x00`..`0xf0`, then `SP_EL0` `0xf8`, `ELR_EL1` `0x100`, `SPSR_EL1` `0x108`,
`ESR_EL1` `0x110`, `FAR_EL1` `0x118`. The handler copies the five specials
into it and the scenario reads them back after the `eret`.

## 4. Fixed translation regime

Identical in shape to the M3 EL0 probe's regime, with the scratch window and the
pool instead of user pages:

- `MAIR_EL1 = 0x00ff`: attr0 Normal WB RA/WA, attr1 Device-nGnRnE.
- `TCR_EL1 = 0xb590_3519`: T0SZ=25, 4 KiB TG0, Inner Shareable, WBWA, T1SZ=16
  with EPD1 set, 32-bit physical output size.
- `TTBR0_EL1` = the arena base `0x4020_0000`, ASID 0; `TTBR1_EL1` = 0.
- `SCTLR_EL1`: M, C, I and WXN set; A, SA, SA0, EE and UCI cleared. `E0E`
  (24) is not in the mask and is inherited clear: the pinned machine's pre-MMU
  word, the one `kernel/m3-fixture-probe` records in `M3FP_BOOT_SCTLR` and its
  runner pins at `0xc50838`, has bit 24 clear. This image neither sets nor
  asserts it.

L1 entry 0 covers `[0, 1 GiB)` for the PL011 Device block at `0x0900_0000`;
entry 1 covers `[1 GiB, 2 GiB)` with a leaf table for the image pages and 2 MiB
identity blocks for the rest of the admitted bank. Block 32 — `[0x4400_0000,
0x4420_0000)`, the pool — is **left invalid**; block 33 is the scratch window's
2 MiB slice and holds one leaf table whose only managed entry is index 0
(`0x5000_0000`), which starts invalid. Nothing else in the low half translates.

`pool_unmapped=yes` and `scratch_leaf_invalid=yes` in the serial line are
readbacks of those two table entries. They are the mechanism, not a fault
observation: no access is made that is required to fault. The image's only
access that must fault is the deliberate read of `0x5000_0000` after that leaf
has been invalidated again at the end of the A/B sequence, and it is observed
by the handler through the record, not by a table readback (section 7, step
7).

## 5. The host model

`frame-pool` decides, the image acts. A `Grant`, `Mapping`, `Receipt`,
`ScrubPass` or `Scrub` is plain data and confers nothing; the `Pool` decides.

States per frame: `Fresh` (bootstrap only) → `FreeClean` → `Reserved` →
`Mapped` or `Uncertain` → `Withdrawn` → `Scrubbed` → `FreeClean`, plus
`Quarantined` (terminal). The shared window holds at most one reservation, live leaf,
scrub pass or unresolved effect. A possibly published install retains its exact
request through `ClearAfterUnknown`. Either withdrawal retains the exact receipt
until acknowledgement. While unresolved, neither frame can start a reservation,
initialization or scrub. Quarantining the subject leaves this obligation in
place permanently. This is an invariant of the whole pool, even when the
other frame is independently eligible.

Effect, revision, incarnation and lease counters never wrap. An operation
that cannot advance a required counter returns `IdExhausted` before
committing a new pass, reservation or allocation. The paired effect and
revision counters are checked together. The public `Pool` assigns IDs and
tracks quarantine. The verified helper checks the individual increment.

Operations: `space`, `pe`, `grant`, `window_translates`, `revoke`, `reserve`,
`publish`, `publish_uncertain`, `withdraw`, `acknowledge`, `initialize_open`,
`scrub_open`, `scrub_close`, `allocate`, `quarantine`, `read_word`, `fill_page`,
`write_word`, `page`.

| Rule | Where it is checked |
| --- | --- |
| A fresh mapping needs the previous mapping's receipt acknowledged | `reserve` refuses `NotAcknowledged` |
| A revoked grant is refused by every later use | `reserve` always refuses it as `StaleGrant`; `read_word`/`write_word`/`fill_page` refuse it as `StaleGrant` while that mapping is still the window's, else as `NotMapped` |
| A receipt is acknowledged exactly once | `acknowledge` refuses a second use as `DuplicateReceipt`, a missing pending receipt as `UnknownReceipt`, and any changed field as `StaleGrant` or a named `Wrong*` |
| A scrub needs the matching acknowledged withdrawal, the same frame and a revoked grant | `scrub_open` refuses `NotWithdrawn`, `Busy`, `WrongEffect`, `NotAcknowledged`, `StillLeased` and `Quarantined` |
| A completion is single-use and bound to one incarnation | `scrub_close` refuses `StalePass`, `WrongIncarnation`, `NotWithdrawn` and `Quarantined`; `allocate` refuses `NotScrubbed`, `WrongEffect` and `Quarantined` |
| An allocation needs the latest completion and the only eligible frame | `allocate` refuses `NotScrubbed`, `WrongEffect`, `AlreadyLeased`, `NotOnlyEligible` and `Quarantined` |
| Access is one aligned word inside the page through the live mapping | `read_word`/`write_word` refuse `NotMapped`, `WrongOffset` and `WrongPerms` |
| Nothing ever leaves `Quarantined` | every entry point refuses: `Quarantined` itself, the stale grant or receipt it retains, or `NotMapped` |

`initialize_open` is the same private scrub path as `scrub_open`; it exists so
the initial two pages are scrubbed through the window before the first
`FreeClean`, which the contract requires. `allocate` bumps the frame incarnation
and lease, and the bootstrap incarnation (`1`) is never handed out, so the first
grants read `inc=2`, `lease=1`.

`scrub_close` zeroes the model's own copy of the page to record the scrub and
bind the completion to the frame's incarnation. It cannot observe the caller's
zero-and-verify of the real page: that is the provider's trusted C6 step, not a
check the model makes, so there is no model-side re-verification to fail.

## 6. The composed sequence and its exact oracle

`frame_smoke.py` requires exactly these seventeen complete lines, once each and
nothing else, plus a clean PSCI power-off (abbreviated here to the decisive
fields; the runner holds the full strings). The comparison is made on the
settled log after the machine stops: a trailing unterminated fragment, which is
not yet a line, is dropped rather than counted, so a machine that dies mid-write
is judged on the lines it completed. While the guest is still running the same
lines are matched as an ordered prefix, because a partially written line is
legitimately visible then.

| Step | Line |
| --- | --- |
| boot | `boot ok, el=1 daif_masked=yes aff0=0` |
| regime | `regime active, mair_ok=yes … pool_unmapped=yes scratch_leaf_invalid=yes` |
| init | `init A pa=0x44000000 va=0x50000000 inc=2 lease=1 zero=yes`; `init B … inc=2 lease=2 …` |
| 1 | `step1 B seed … rev=1 word=0x4242… load=0x4242…`; `step1 B retired rev=1` |
| 1 | `step1 A fill … rev=2 byte=0x41 page=yes load=0x4141…` |
| 2 | `step2 A revoked lease=1 stale_reserve=StaleGrant stale_read=StaleGrant` |
| 2 | `step2 A withdrawn rev=2 ack=yes` |
| 2 | `step2 B remap … rev=3 perms=ro load=0x4242…` |
| 3 | `step3 B unmapped rev=3 lease=2` |
| 3 | `step3 A scrub pa=0x44000000 bytes=4096 zero=yes` |
| 3 | `step3 A reallocate inc=3 lease=3 old_inc=2 old_lease=1 old_revoke=StaleGrant old_receipt=UnknownReceipt old_read=NotMapped` |
| 3 | `step3 A zero read … rev=4 perms=ro words=512 zero=yes` |
| done | `probe complete, outcome=ab` |
| negative | `fault access withdrawn va=0x50000000 spsel=1` (`spsel` is read back from `SPSel`, not printed as a literal) |
| negative | `fault recovered esr=0x96000007 far=0x50000000 elr=0x40081788 spsr=0x600003c5` (the `elr` field is this image's symbol, below) |

On top of the exact lines the runner enforces the section 4 discriminator
explicitly: A's marker `0x4141414141414141` may appear on A's own fill line and
nowhere else (so a step-2 sample carrying it fails even if the expected-line
comparison were ever loosened), and the fresh B mapping must load
`0x4242424242424242`. A stale A translation would read A's marker, a wrong
leaf or a missing one zero or a fault, and each of those fails.

The first fifteen lines keep their historical position: `probe complete,
outcome=ab` is still line 15 and the two negative-phase lines follow it, so
the A/B evidence is an unchanged prefix of the longer log. After that line the
negative phase withdraws the final read-only `V -> A` mapping through the same
model rule - the fourth `withdraw`-and-acknowledge retirement of the sequence,
after B's seed, A's step-2 and B's step-3 mappings, and its invalidation
sequence (the two `init` scrub retirements and the step-3 A scrub are separate
invalid leaf stores, so this is the seventh of the seven the run performs) -
acknowledges the receipt, clears the record's
`ELR_EL1`/`SPSR_EL1`/`ESR_EL1`/`FAR_EL1` slots, prints the access line and
performs one `__m2bf_probe_read(0x5000_0000)`. The recoverable handler must
leave the record with `ESR_EL1 = 0x9600_0007` (current-EL data abort, `IL =
1`, `DFSC = 0b000111`, translation fault level 3), `FAR_EL1 = 0x5000_0000`,
`ELR_EL1` equal to the `__m2bf_probe_read` label and `SPSR_EL1 = 0x6000_03c5`
(N=0 Z=1 C=1 V=0, DAIF masked, EL1h). The guest gates `ESR_EL1`, `FAR_EL1`
and `ELR_EL1` exactly and checks only `SPSR_EL1[3:0] = 0b0101`, plus that the
record was not empty, before it prints the recovered line, which repeats the
gated ELR and the whole SPSR; the runner's line comparison is what pins that
whole value. The pinned SPSR therefore includes the
condition flags as observed, not just the mode: a red oracle whose `spsr=`
differs only in NZCV records a layout change, not a syndrome change, and
should not be read as one. A withdrawal that failed to invalidate the leaf
would return without a fault and panic on the empty record; any other fault is
a fail-stop inside the handler before anything is printed. Resuming at
`ELR_EL1 + 4` skips the load entirely: the access reads nothing and the value
the load would have produced (the VA, in `x0`) is discarded, which is why the
recovered line reports the fault and never a loaded word.

What the runner also checks statically, independent of what the guest says:

- exactly four PT_LOADs, counted as four with no duplicate virtual address,
  at the addresses, file sizes and memory sizes of section 3, the tables
  segment zero-file-backed and `.m2bf_tables` `SHT_NOBITS` at `0x4020_0000`
  with size `0x5000`;
- this probe's marker in `.rodata` and no other milestone's marker;
- `_start`, `__image_start`, `__image_end`, `__stack_bottom`, `__stack_top`,
  `__m2bf_tables`, `__m2bf_tables_end` and all sixteen vector slot labels at
  their contractual addresses;
- the disassembly of `__m2bf_publish_leaf` is exactly
  `str x1, [x0]; dsb ishst; isb; ret` and of `__m2bf_withdraw_leaf` exactly
  `dsb ish; str xzr, [x0]; dsb ishst; tlbi vmalle1; dsb ish; isb; ret`, each
  instruction matched on mnemonic, operands and encoding with `nop` padding
  ignored (the one stated relaxation), and the whole executable section
  contains no atomic RMW from the three families the scan enumerates: an
  exclusive-monitor load/store (single or pair form, byte or halfword), an
  ARMv8.1 LSE atomic memory instruction (including the byte and halfword forms
  of LD*, ST*, SWP and CAS), and an ARMv8.7 FEAT_LS64 single-copy-atomic 64-byte
  access (`ld64b`, `st64b`, `st64bv`, `st64bv0`). FEAT_LS64 is the newest family
  on that list, and the list is closed: an atomic instruction from a later
  extension would pass the scan until it is added here. The scan is over every
  4-byte unit of the image's one pinned executable section (`.m2bf_rx` here,
  `.m2bfp_rx` in section 10, each at `0x4008_0000` for `0x8000` bytes), not over
  the instructions the disassembler chose to print: every `.word` unit is decoded
  back to an instruction before it is matched, and a word the pinned
  disassembler cannot decode must be named by an instruction of the same
  section (below);
- the image's SHA-256 is exactly the reviewed artefact
  `976abc677613628bbd27319f6eb4dd95233757b1a622513e9f57d96c3c82543d`, and the
  digest is compared before the gate boots anything (the `--run` path
  deliberately skips the image check and this pin). Any rebuilt or patched
  image fails the gate instead of quietly redefining what "the exact lines"
  mean. The
  value this slice was reviewed at before the two recovery lines printed
  `elr=`/`spsr=` was
  `43803f4f27698fae8cc2b3975b0ca1a4d7103bca366870331152f0adfc6a0a55`; it is
  recorded here as history and is not accepted;

- `.m2bf_record` is `SHT_NOBITS` at `0x4009_3000` with size `0x120`, both
  record symbols are at the pinned addresses, and `__m2bf_probe_read` is
  exactly `ldr x0, [x0]; ret`;
- all sixteen slot labels are checked together with their slot bodies: fifteen
  are `mov x0, #kind; b m2bf_unexpected`, and the current-EL SP_ELx
  synchronous slot at `+0x200` is a single `b` to
  `__m2bf_spx_sync_handler`; the panic image of section 10 re-runs these two
  checks (`vector_slot_errors`, `handler_errors`) on its own linked copy, so
  the shared table is verified in both images;
- the linked instruction sequence of `__m2bf_spx_sync_handler` is exactly 75
  checked instructions with `nop` padding filtered (the link relaxes the record
  and probe `adrp` + `add` pairs into `nop` + `adr`, so the handler occupies 77
  words): the one `sub sp` frame, the 15 `stp` + `str x30` GPR save, the five
  `mrs`/`str` special saves, the five record copies, the three gate constant
  comparisons with their `b.ne` targets, `ELR_EL1 + 4`, the 16 loads and
  `add sp` restore, and `eret`; the handler contains no SIMD/FP instruction,
  no `ret`, `bl` or `svc`, and exactly one `msr ELR_EL1`;
- `handler_check.py --mutations`, run by `check.sh` before the boot, builds
  `vectors.s` as a scratch `no_std` `AArch64` `ET_REL` object and audits that
  object independently of the linked image: section types, sizes and
  alignments, symbols, the `.text` relocations (record and probe `adrp`/`add`
  pairs, the fail-stop `b` and the MMU refusal `bl`) and the sixteen vector
  relocations, the exact 77-instruction handler sequence with its relocation
  operands pinned by register, frame coverage, capture-before-clobber, SP
  writes, `eret` position and gate branches.

The fault `ELR_EL1` is pinned as a relation, not as an address: the expected
`elr=` field of line 17 is this build's `__m2bf_probe_read` symbol, read from
the same ELF that the reference lines are checked against. The claim is that
the recorded return address is that label and the resume lands on its second
instruction - observed layout and consistency - not that the label sits at a
fixed address. `0x4008_1788` in the table above is where this revision happened
to link it; the runner builds the expected string from the symbol, and the
enforced artefact hash means a layout change is refused before a boot rather
than silently re-pinning the line.

The symbol reader and disassembler are the ones installed beside the compiler
cargo would run (`RUSTC`/`CARGO_BUILD_RUSTC` when set, otherwise `rustc` on PATH,
selected by `scripts/rust_tools.py`); under `crates/frame-pool/check.sh` the pin
is held by that script's own `RUSTUP_TOOLCHAIN` export and `rustc --version`
check, and those bind the `rustc` resolved from `PATH`: an exported `RUSTC` is
not checked by that guard. Cargo still honours `RUSTC`, so a compiler outside
the pinned `rust-version` stops the gate with `rustc 1.99.1 is not supported ...`
and exit status `101` - a rejected build, not the pin confirming the compiler
whose tools check the image, and a compiler that satisfied `rust-version` would
not be caught at all. A set `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or
`CARGO_BUILD_RUSTC_WRAPPER` makes the target-libdir lookup refuse, so the smoke
reports an image check that could not read the tools rather than trusting a
compiler a wrapper chose. Run directly, the smoke does not check the compiler
against `rust-toolchain.toml`.

**Every executable unit, and why no word is claimed unreachable.** The scan
starts from the section table, not from the disassembler's choice of what to
print as an instruction. `executable_units` takes the image's executable
sections and compares them against a pin: exactly one `SHT_PROGBITS` section with
`SHF_EXECINSTR`, named `.m2bf_rx` in the clean image and `.m2bfp_rx` in the
panic image, at `0x4008_0000` for `0x8000` bytes. A second such section, a moved
or resized one, or one that no longer declares `SHF_EXECINSTR` is an error, so
code cannot leave the scan by a linker-script or flag change (section 9's table
clears the flag and renames the section by one byte, in both images), and the
clean image's check asserts that `(PROGBITS, address, size)` tuple through the
section table as the panic image already did. The section has to be file-backed,
and the pinned `llvm-objdump -d -z` has to render every 4-byte unit of its whole
grid exactly once: 8192 units, of which 7188 are instructions and 1004 are data
that the disassembler renders as `.word`. A missing or repeated unit, an elided
run (`...`, which `-z` disables), a directive other than `.word`, a section that
is not file-backed, and any relocation section are image-check errors: a unit
cannot leave the scan by not being rendered as something the matcher reads. A
rendered unit that falls outside the section is an error too, not a silent drop:
`llvm-objdump -d` renders executable sections only, the section is exactly the
R+X segment's file range, and neither image renders anything else, so there is
no benign case to tolerate - an outside unit is an inconsistency and is
reported. No gate mutation reaches that rule; section 9's table demonstrates it
by flagging a non-`SHT_PROGBITS` section executable so the disassembler renders
units the scan never chose.

**What "every executable unit" means in each image.** In the clean image the
pinned section is exactly the executable extent, and that equality is evidence
from the mapping, not an assumption: the page loop in `image.rs` maps eight
4 KiB pages at `0x4008_0000` with `PAGE_KERNEL_TEXT`, the only descriptor in
that regime whose `PXN` is clear (a compile-time assertion pins its value), while
`.m2bf_ro`, the tables and the stack carry `PXN` and `SCTLR_EL1.WXN` is set. So
an atomic RMW planted in `.m2bf_ro` need not be refused there - the scan reports
zero errors on one - and that rests on the page-table construction the inventory
lists as trusted, not on a gate over the PXN bits. In the panic image the MMU is
off - the entry check refuses a set `SCTLR_EL1.M` - so instruction fetch takes
no permission from any descriptor and executable memory is the whole loaded
image, not just `.m2bfp_rx`: an atomic encoding placed in `.m2bfp_ro` at
`0x4008_8000` is executable there and this scan passes it (measured: zero
errors). That is the scan's boundary, stated with the terminal image in section
10; closing it would mean scanning every byte the image loads, which this check
does not do.

The fourteen vector-gate images of section 11 run with the MMU off under the
same entry check, so their boundary is the panic image's, not the clean
image's: `.m2bfp_rx` is the one section this scan classifies, and `.m2bfp_ro`,
the record and the stack are executable and unscanned there too. EL0 does not
widen it: the only instruction an EL0 context executes is the row's site
instruction, and the audit proves that instruction is in `.m2bfp_rx` - it
disassembles the site block from the pinned section's own grid, requires it to
begin at the word after the prologue, and pins its first entry as the row's
`svc` or self-branch - so every byte EL0 executes is scanned. On the three
AArch32 rows the site words are raw A32 encodings, and the audit pins them by
value rather than by mnemonic: the pinned disassembler decodes the section as
AArch64, so it prints the A32 `svc #0` as `<unknown>` and the A32 `b .` as
`bics x30, xzr, xzr, ror #63`, and neither text is a statement about the word.
They are emitted with the assembler's `.inst` directive for a reason that
matters to this very scan: a `.word` directive gives the assembler a data
mapping symbol, the section's grid then renders those bytes as `.word` data
rather than as a site instruction, and the site block this audit disassembles
would be missing the word it pins. The rest of the loaded
image is executable in principle and outside this check, exactly as section 10
states it for the panic image, and nothing in a vector row's control flow
leaves the section. A translation regime with an EL0-executable page elsewhere
would be a further gap of the same kind; this slice builds no regime.

Three boundaries of this scan belong with the AArch32 rows rather than only in
section 11. Their site is not inside the `+0x600` slot's 0x80-byte vector
entry: it is a label of its own in the image's executable section
(`.m2bfp_rx`, from the source's `.text`), four-byte aligned after the row's
prologue function, reached by the `eret`, and `T` clear is both what makes its
four bytes one A32 instruction - a single 4-byte scan unit - and what the
`eret` writeback installs, so the state that fetches it is the state the word
declares. The site words are pinned by encoding in the site-block rule
(`ef000000`, then `eafffffe`), and the atomic scan does not classify them: to
that rule they are instructions, not literal-pool words, and the pinned
disassembler's `<unknown>` for the `svc` matches nothing in the closed family
list. That is the same limit stated above for any encoding newer than the
pinned toolchain, and it covers any A32 or T32 instruction at this site, an
atomic one included: the literal pin above and the enforced digest are the
whole bound. The alignment words past the site, on the two sync rows whose
site block carries them, must be exactly `("00000000", "udf #0x0")`, so a
`nop` planted in one is refused whatever encoding a `nop` takes in A32 or T32
state; the four lower-EL loop rows' site block is the branch alone, so the
alignment rule has nothing to read there and the digest is that bound.

The 1004 words are the image's literal pool, `0x4008_0050`..`0x4008_1000` - from
the `$d` mapping symbol to the vector page. Three are non-zero: the stack top
`0x400a_4000` at `0x4008_0050` and the BSS bounds `0x4008_c000` at `0x4008_0058`
and `0x4008_0060`, which `_start` loads for its stack and BSS setup; the other
1001 are zero, and the `udf #0x0` at `0x4008_004c` before them is alignment
padding. No word can fall inside the 2 KiB vector table, because the pool ends
where the table begins; the check states that anyway, because that page is slot
code and nothing else.

Each of the 1004 words is decoded rather than skipped. The pinned `llvm-objcopy`
writes the words to a bare object whose `.text` is exactly those bytes, the
pinned `llvm-objdump -d -z` decodes it, and the result must be one instruction
per word by count and by address stride. The same `EXCLUSIVE_RE` matcher reads
the result as it reads the instructions around them, so a word that decodes as
an atomic encoding is refused rather than suppressed. The 1001 zero words
decode to `udf #0x0`, a valid encoding that the family list says is not atomic.

The three non-zero words decode to `<unknown>`, and that is a limit, not a
classification: the pinned disassembler's ignorance says nothing about the bits,
so `<unknown>` is not treated as "data". A word that decodes `<unknown>` passes
only when an instruction of the same section names its address as an operand -
here the three `ldr xN, 0x4008_00..` literals that load them - and a word
nothing in the image names is refused (`non-instruction word at 0x… decodes as
<unknown>, and no instruction names it`). Even then, what was checked is the
closed family list over the same disassembler's text: an encoding newer than the
pinned toolchain decodes to `<unknown>`, so in a word an instruction names -
where the rule above passes it - the family list does not match it and it
passes, exactly as an instruction the same toolchain does not know would. That
is the same limit the enumerated list states for instructions, and the enforced
digest is what bounds the bytes that were reviewed.

The alternative to scanning a word is to show that no control transfer can
reach it, and that argument is not available here. Thirty-two `br`/`blr`
instructions in the clean image (seventeen in the panic image) dispatch through
addresses held in `.rodata`, `.data` or a stack value - Rust trait-object and
function-pointer calls - so the tooling sees the branch and not its destination;
a reachability argument over direct branches alone would also have to show that
the literal slot is only ever loaded as data, which means reading every consumer
of a data address in the linked `core` code. With neither available, an
"unreachable, therefore unscanned" list would be an assertion rather than a
check, and one that would have to be re-argued for every rebuild. So this slice
takes the stronger route: within the pinned executable section every unit is in
the scanned regime, none is in an unscanned one, there is no suppression list,
and the enforced digest pins what "every unit" means. That scope is the section,
not all memory that can execute: the paragraph above on what "every executable
unit" means states where and why the two diverge, because the panic image's MMU
is off. The direct-branch check is the other half of the same statement: every
`b`, `bl`, `b.<cond>`, `cbz`, `cbnz`, `tbz` and `tbnz` target in both images
lands on a rendered instruction, so nothing in the executable section treats one
of these words as code.

## 7. What each step actually demonstrates

1. **Initial scrub.** Both pages are uninitialized at boot: the model starts
   them `Fresh` with no grants, and `initialize_open` publishes a `FreeClean`
   frame only after the provider has mapped it, zeroed all 4096 bytes and read
   them back through the window, retired its own mapping with the withdrawal
   sequence and closed the pass. The image prints `zero=yes` because it checked
   every word; that claim is the guest's.
2. **B seed.** `V -> B` read-write; the model writes B's marker, the image
   writes it through the window, reads it back, cross-checks the model's view
   against the hardware load, and retires the mapping with the withdrawal
   sequence and its receipt.
3. **A fill.** `V -> A` read-write; the whole page is filled with `0x41`
   through both model and window, checked word by word, and `0x4141…` is loaded
   from offset 0 with translation live.
4. **Revocation and withdrawal.** A's grant is revoked first, and both stale
   paths — a reserve with the revoked grant and a read through the old mapping —
   are refused with `StaleGrant`. Only then is A's mapping withdrawn, which
   requires the invalid leaf store and the invalidation sequence *before* the
   receipt exists.
5. **The discriminator.** A fresh read-only `V -> B` install is published into
   a leaf that is known invalid, and one fresh load at the same VA and offset
   must return B's marker. B was not written between its seed and this read; A
   is not written at all between its fill and its scrub.
6. **Reuse.** B is unmapped while its lease stays live, which is what makes A
   the only eligible page: `allocate` refuses `NotOnlyEligible` if another
   `FreeClean` frame has no grant, so the claim is checked rather than assumed.
   A's own revoke-and-receipt from step 4 is the close witness; after the scrub
   the old grant, receipt and mapping are each refused (`StaleGrant`,
   `UnknownReceipt`, `NotMapped`) and the new identity is strictly greater.
   The final read is a full page of zeroes through the fresh checked mapping.
7. **The deliberate fault.** The final read-only `V -> A` mapping is withdrawn
   through the same model rule, which performs the fourth `withdraw`-and-
   acknowledge retirement and its invalidation sequence; the record's four
   special-register slots (`ELR_EL1`, `SPSR_EL1`, `ESR_EL1`, `FAR_EL1`) are
   cleared, the rest of the 0x120-byte frame is left as it was; and one
   `__m2bf_probe_read` load at the withdrawn window VA must take a current-EL
   synchronous trap. The recoverable vector on `+0x200` captures the full
   0x120-byte frame, copies the specials into the record and admits the
   exception only when `ESR_EL1`, `FAR_EL1` and `ELR_EL1` all equal the pinned
   values; it then sets `ELR_EL1 = ELR_EL1 + 4` (the `ret` after the load),
   restores every GPR and `eret`s. Because the resume lands on the `ret`, the
   load's own access never completes: no word is read, and `x0` is restored
   from the frame so the VA the caller passed in is what it still holds - the
   call returns normally and the value is discarded. The guest re-checks the
   captured ESR, FAR and ELR and that `SPSR_EL1[3:0]` is EL1h, and it prints
   the full ELR and SPSR on the second line, so those postconditions reach the
   runner as text as well as through the guest's own gate. The two printed
   lines are evidence that the leaf really stopped translating, that the fault
   really is the architecture's level-3 translation fault at that address, and
   that the processor really resumed after it. They are not evidence about any
   other fault, about a handler or dispatcher in general, about a fault whose
   syndrome changes between the access and the handler, or about a fault
   raised by this handler's own frame subtraction or capture stores (section
   1's non-claims).

## 8. Interpretation notes

The contract text leaves four things open; this slice fixes them as follows.

- **Initial pages are scrubbed, not zero-by-zero-page assumptions.** Both pool
  pages go through the same map/zero/verify/retire path before any `FreeClean`,
  as `m2b-platform.md` section 3 requires.
- **Acknowledgement precedes replacement.** `reserve` refuses a frame whose
  previous withdrawal has not been acknowledged (`NotAcknowledged`). The
  composed sequence acknowledges both B's seed receipt (step 1) and A's receipt
  (step 2) before the next install, so a receipt cannot be "in flight" while the
  same VA is reused.
- **The scrub holds the window through a pass, not a grant.** Neither pool page
  is scratch-accessible while it is being scrubbed, and the pass is single-use
  and frame-bound.
- **"Close" is A's own revoke plus its receipt.** Section 4's step 3 close
  witness is not a separate mechanism: revoking A's grant and taking the receipt
  for A's withdrawn mapping is the ledger's evidence that the old lease is dead,
  and the `old_*` fields of the reallocate line are that evidence, not a
  re-derivation from the new state.

The recoverable vector is not part of that contract: it exists to observe one
fault, not to serve as a fault-handling design. It captures a full frame,
restores every GPR before `eret` and resumes one instruction; it does not
dispatch, schedule or authenticate anything. On a refused gate it does not
unwind the frame either: `m2bf_unexpected` then runs with `SP` 0x120 bytes
below the interrupted value. That is deliberate, because the panic is terminal
and the stack is 64 KiB, but it is an omission, not a guarantee. A fault raised
by the capture itself is the one case with no bootstrap at all. Review observed
both outcomes when the first capture store was forced to fault: with the nested
frame writable the machine reaches the banner as an unexpected synchronous
exception (`kind=16 esr=0x96000047`), and with the store itself faulting it
spins with no
banner. Neither is a guarantee, and no gate exercises either.

Two smaller ones: `DESC_TABLE` and `DESC_PAGE` are both `0b11` but are named
separately because at levels 0-2 that encoding means *table* and at level 3 it
means *page*; and the image's `publish`/`withdraw` helpers are separate `extern
"C"` assembly functions with no Rust inlined around them, so the reviewed
sequence is the compiled sequence the disassembly check reads.

## 9. Evidence and external trust

| Claim | `M2B-FRAME-POOL` (`specified_unverified`) |
| --- | --- |
| Check | `bash crates/frame-pool/check.sh` |
| Host tests | 43, including the cross-frame window matrix, the A/B discriminator witness, the quarantined-frame refusals and the full-page scrub |
| Image check | the enforced SHA-256 of the reviewed artefact, checked before boot; exactly four PT_LOADs (count, no duplicate address), symbols including the record and probe symbols, the `.m2bf_rx` `(PROGBITS, 0x4008_0000, 0x8000)` tuple through the section table, NOBITS tables and record, marker, leaf instruction texts and encodings, all sixteen vector slots and their bodies, the 75-instruction linked handler sequence, and no exclusive-monitor, LSE atomic or FEAT_LS64 single-copy-atomic instruction over every 4-byte unit of the pinned executable section (8192 units: 7188 instructions and 1004 `.word`s decoded back to instructions), with no `.word` in the vector table, every undecodable `.word` named by an instruction of the section, every direct branch required to land on an instruction, and a rendered unit outside the section refused rather than dropped |
| Object audit | `crates/frame-pool/handler_check.py --mutations`: the scratch `vectors.s` `ET_REL` object, its sections, symbols, relocations and exact 77-instruction handler sequence, plus 12 planted source mutations, each rejected for the stated reason. Twelve edits do not reach every branch: a check no listed mutation exercises is defensive, not demonstrated |
| Boot evidence | one pinned boot, exactly the seventeen complete lines above once each (fifteen A/B, then two negative-phase carrying the observed `elr=`/`spsr=`), clean PSCI off |
| Terminal-slot image | the second bin (`--features panic-image`) built into its own target directory, with its own linker script and enforced SHA-256, checked before boot: three PT_LOADs, no tables arena, the sixteen slot bodies and the linked recoverable handler re-checked on its own copy, the seven probe instructions, the same pinned-section atomic-RMW scan on its own linked copy (`.m2bfp_rx` at `0x4008_0000`, `0x8000` bytes, 8192 units, decoded words and the `<unknown>` naming rule included); boot evidence is exactly the four complete lines of section 10 once each (boot, `SP_EL0` switch, banner with `kind=0 esr=0x5600_0000 elr=__m2bf_sp0_svc+4 spsr=0x3c4`, the location line) and a clean PSCI off |
| Terminal-slot rejections | `terminal_smoke.py --mutations` (run by `check.sh`): six oracle and ten image defects, each refused for the stated reason |
| Vector-gate image | the third bin (`--features vector-gate,<row>`) built fourteen times, once per row and self-test, each into its own target directory, with its own linker script envelope and enforced SHA-256 checked before boot: three PT_LOADs, no tables arena, the sixteen slot bodies and the linked recoverable handler re-checked on its own copy, the row's prologue instruction for instruction (including the eight-instruction lower-EL preamble, its site's `svc` or branch - the three AArch32 rows' site words compared by value, since the pinned disassembler decodes the section as AArch64 - and the `SPSR_EL1`/`ELR_EL1` declaration derived from the row's own `mov` and `adr`, with the word's mode field required to agree with the site's machine), the ten-instruction gate capture, the single `DAIFClr` and the entry `DAIFSet, #0xf` (or no `DAIFClr` at all on a lower-EL row, whose `eret` carries the mask), the same pinned-section atomic-RMW scan on its own linked copy, and one exact four-line oracle per scenario (boot, GIC readback, `ok` or self-test `FAIL` banner with `kind`/`spsr`/`elr`/`intid`, location line) with a clean PSCI off |
| Vector-gate rejections | `vector_gate_smoke.py --mutations` (run by `check.sh`): eight oracle, six artifact and five word defects per scenario, each refused for the stated reason, plus one declaration defect on every build and three more on each of the six lower-EL builds; the four self-test builds show a wrong expectation printing `FAIL` instead of `ok`, one per compared field |
| Executable-section rejections | `frame_smoke.py --mutations` (run by `check.sh`): the three atomic encodings, one undecodable word and one direct branch below, each planted in the clean image's own non-instruction words and refused for the stated reason; the same five rows run against the panic image |
| Trusted | the assembly text and its Rust ABI interaction (all three images' probes), the recoverable handler and its pinned record, the terminal path each bin supplies for `m2bf_unexpected`, the `unsafe` table/leaf/register accesses in `image.rs` and `panic_image.rs` and the `unsafe` GIC/register access in `vector_image.rs`, the linker scripts and the per-bin build flags, the host model's rules, the pinned `llvm-objdump`'s rendering and `llvm-objcopy`'s decode of the `.word` units (what the scan reads is that disassembler's text of those bytes, including its printing of a literal load's target as the address the `<unknown>` naming rule matches), QEMU 11.1.4's TCG model of stage-1 translation, barriers, TLB invalidation, the vector entries, the GICv3 distributor, redistributor and CPU interface including its interrupt arbitration and acknowledge registers, and the PL011 |
| Open | table construction as a whole, the live window's translation and ordering, and the model-to-image refinement are unproved (`PO-M2BF-*`); a fault raised by the handler's own frame subtraction or capture stores is observed only (section 8), never gated; the terminal-slot image proves one route to the banner, not a terminal-slot mechanism, eleven of the fifteen terminal slots are executed (sections 10 and 11) and the other four are pinned but unexecuted - the four SError rows, unprovokable on this pin (section 11); the interrupt rows pin what one boot each on QEMU's TCG showed, not an architectural guarantee of the take point, and are not a handler |

Negative evidence, owner-produced and not part of `check.sh`; each row is a
patched copy of this image or its source, run once against the same runner.

**Provenance:** every row below predates the enforced image digest. Rows that
fail inside `check_image` - the image-patched ones - still reproduce, because
that check runs before the digest comparison. The three source-change rows
cannot be reproduced through `run_once` any more: they need a different image to
boot, and the digest comparison now refuses one before QEMU starts. Read them as
history of the pre-pin runner, not as rows any command today will produce. The
five rows marked *gate* are the exception in the other direction:
`frame_smoke.py --mutations` plants them on scratch copies every time
`check.sh` runs, so they are current evidence rather than history.

| Mutation | Result |
| --- | --- |
| print the step-2 load with its low bit flipped | rejected: forbidden line `load=0x4242424242424243` |
| one extra line with the expected prefix | rejected: forbidden line |
| wrong `A_MARKER` constant | rejected: banner panic from the guest's own load check |
| marker byte flipped | rejected: image check (not this probe) |
| tables PT_LOAD `memsz` grown to `0x6000` | rejected: image check (segment size) |
| `.m2bf_tables` switched to `SHT_PROGBITS` | rejected: image check (section type) |
| `__m2bf_publish_leaf` first store replaced by `nop` | rejected: image check (instruction text) |
| publish `str x1, [x0]` (`f9000001`) rewritten as `str xzr, [x0]` (`f900001f`), same mnemonic | rejected: image check (encoding) |
| publish `str x1, [x0]` rewritten as `str x2, [x0]` (`f9000002`), wrong register | rejected: image check (encoding) |
| publish `dsb ishst` (`d5033a9f`) rewritten as `dsb sy` (`d5033f9f`), same mnemonic | rejected: image check (encoding) |
| withdraw `tlbi vmalle1` (`d508871f`) rewritten as `tlbi vmalle1is` (`d508831f`) | rejected: image check (encoding) |
| `ldadd x1, x2, [x3]` (`f8210062`) planted outside the leaf functions | rejected: image check (atomic scan) |
| `ldxp` (`c87f0861`), `ldaxp` (`c87f8861`), `stxp` (`c8240861`), `stlxp` (`c8248861`), `ldaddb` (`38210062`), `ldaddalb` (`38e10062`), `staddb` (`3821007f`), `swpb` (`38218062`), `swph` (`78218062`), `casb` (`08a17c62`) or `casalb` (`08e1fc62`) planted in the RX padding | rejected: image check (atomic scan); all eleven were accepted before the scan was widened |
| `ld64b` (`f83fd020`, `f83fd040`), `st64b` (`f83f9020`, `f83f9040`), `st64bv` (`f822b020`, `f824b040`) or `st64bv0` (`f822a020`, `f824a040`) planted in the RX padding | rejected: image check (atomic scan); all four FEAT_LS64 forms were accepted before the scan was widened, in both register variants |
| `e_phnum` bumped to 5 with `phdr[0]` duplicated | rejected: image check (count, duplicate address) |
| `ldadd x1, x2, [x3]` (`f8210062`) planted in the literal-pool word at `0x4008_0050` | rejected: image check (`non-instruction word at 0x40080050 decodes as atomic RMW 'ldadd x1, x2, [x3]'`); *gate* row, and the row this slice exists for: the same bytes were **accepted** before the scan decoded `.word` units, when only instruction text was matched |
| `ldxr x2, [x3]` (`c85f7c62`) planted in the zero word at `0x4008_0054` | rejected: image check (the same decoded-word scan); *gate* row |
| `ld64b x2, [x3]` (`f83fd062`) planted in the BSS-bound word at `0x4008_0058` | rejected: image check (the same decoded-word scan); *gate* row; the FEAT_LS64 family, not just LSE |
| `0xdeadbeef` planted in the zero word at `0x4008_005c`, which no instruction names | rejected: image check (`non-instruction word at 0x4008005c decodes as <unknown>, and no instruction names it`); *gate* row; the undecodable-word rule's own failing case, not an atomic encoding |
| `b` (`14000001`) planted at `0x4008_004c`, branching into the first literal-pool word | rejected: image check (`instruction at 0x4008004c branches to 0x40080050, a non-instruction word`); *gate* row |
| `SHF_EXECINSTR` cleared in the section header of `.m2bf_rx` (and of `.m2bfp_rx` in the panic image) | rejected: image check (`no SHT_PROGBITS executable section to scan`, plus the disassembly checks the cleared flag removes from `llvm-objdump -d`: 21 errors in the clean image, 20 in the panic image); the pin's flag half |
| `SHF_EXECINSTR` set on `.shstrtab` (a non-`SHT_PROGBITS` section at address 0), clean image | rejected: image check (`26 rendered units lie outside the executable section (0x0, 0x4, 0x8), so this scan cannot classify them`); the outside-section guard demonstrated - a section outside the pin is rendered by `llvm-objdump -d` but has no rule in this scan, so it is refused rather than dropped |
| `.m2bf_rx` renamed to `.m2bf_rX` by one byte in `.shstrtab` (and `.m2bfp_rx` likewise) | rejected: image check, two errors in each image - the section-table assertion (`.m2bf_rx is None, expected (1, 1074266112, 32768)`) and the scan's pin (`the executable sections are [('.m2bf_rX', 0x40080000, 0x8000)], not the pinned '.m2bf_rx' at 0x40080000 of 0x8000 bytes`); the pin's name half |

`crates/frame-pool/handler_check.py --mutations` is run by `check.sh` and is a
gate, not one of the rows above. It builds `vectors.s` as a scratch `no_std`
`ET_REL` object, audits sections, symbols, relocations, the sixteen slots and
the exact 77-instruction handler, and then re-runs the whole audit against
twelve planted source mutations. All twelve are rejected for the stated
reason: an extra instruction that shifts a slot label, the IRQ slot branching
to the recoverable handler, a GPR clobbered before its slot is saved, the `+4`
resume offset dropped, a duplicate record store over `ELR_EL1`, a shrunken
record, the ESR constant changed to `0x9400_0007`, the FAR constant changed to
`0x4000_0000`, the load changed to `ldrb`, a frame of the wrong size, `eret`
replaced by `ret`, and the record base moved to `x2`.

These are evidence about this runner and this build. They do not prove the
translation regime, the model, or silicon.

## 10. The terminal-slot panic probe

The composed image executes exactly one of the sixteen vector slots: the
recoverable current-EL SP_ELx synchronous slot at `+0x200`. The other fifteen
are pinned instructions that nothing enters (section 6). A second, separately
built image of the same package moves one of them from "pinned" to "executed".

The image is `kernel/m2b-frame-probe`'s second bin (`--features panic-image`,
bin `m2b-frame-panic-probe`, sources `src/panic_main.rs` and
`src/panic_image.rs`). It includes the same `vectors.s` source - the same
sixteen slot bodies, the same recoverable handler, the same pinned record
section - compiled into its own object; the two bins each compile that source,
so what they share is the file, not a linked artefact. Beyond the reused M1
bootstrap layer (`arch-aarch64`'s `_start`, console, banner
and PSCI power-off) and the inert non-AArch64 stub it shares nothing else: its
own entry point, its own module, its own linker script `linker-panic.ld`, its
own marker string and its own enforced digest.
`crates/frame-pool/terminal_smoke.py` is its gate; `check.sh` runs it after
`frame_smoke.py`.

**Why `+0x000`.** Any of the fifteen terminal slots would exercise the same
thing - the architectural selection of a slot and the terminal path it reaches -
so the cheapest one wins. A synchronous exception from the current EL with
`SP_EL0` selected needs no GIC, timer, DMA, lower EL or interrupt state: the
image only has to write `SPSel` and execute one `svc`. And the slot is selected
by `SPSel` alone, which the probe writes immediately before the exception, so
the path taken does not depend on any state the rest of the image maintains.

**What it does.**

1. Checks the entry conditions it requires: EL1h with `SP_EL1`
   selected, all of DAIF masked, affinity 0, and `SCTLR_EL1.M` clear (there is
   no regime, so every address is a physical address).
2. Installs the same sixteen-slot table, checks its address and 2 KiB
   alignment, writes `VBAR_EL1`, reads it back, and checks that the pinned
   `0x120`-byte record section sits at `0x4009_3000`, below the stack.
3. Prints the boot line, then the line naming the `SP_EL0` value it is about to
   install, and enters `__m2bf_sp0_sync_probe` (`src/sp0_probe.s`):
   `msr SP_EL0, x0; msr SPSel, #0; msr NZCV, xzr; isb; svc #0`. Nothing between
   the `SPSel` write and the `svc` reads or writes memory through a stack
   pointer, and taking the exception to EL1 sets `SPSel` back to 1, so the
   handler runs on the valid `SP_EL1`. `SP_EL0` is installed only so that the
   architecturally unreachable fall-through (`mov x0, #0xff; b
   m2bf_unexpected`) would have mapped memory if it ever ran.
4. The exception is taken from EL1t, so the architectural table selects the
   current-EL SP_EL0 synchronous slot at `VBAR_EL1 + 0x000`, whose body is
   `mov x0, #0; b m2bf_unexpected`. That terminal path prints the banner with
   the syndrome it was entered with and powers the machine off through PSCI.
   The image never returns from the exception.

`terminal_smoke.py` requires exactly these four complete lines, once each, with
nothing else on a settled log and a clean PSCI off:

| Line | Notes |
| --- | --- |
| `boot ok, el=1 spsel=1 daif_masked=yes aff0=0 mmu_off=yes` | the state the image checked, read back before anything else happens |
| `selecting SP_EL0 and issuing svc #0, sp_el0=0x400a4000` | the stack top it installs, from `linker-panic.ld` |
| `¡AY KERUBA! kernel panic: M2b frame panic: unexpected exception kind=0 esr=0x56000000 elr=0x40081948 spsr=0x3c4` | the banner, decoded below; `elr` is a relation to the `svc` symbol, not this address |
| `  at kernel/m2b-frame-probe/src/panic_image.rs:156:5` | the panic formatter's location, matched as a pattern: only the file is pinned, because the line moves with any edit above it |

Four fields of the banner are decoded rather than copied:

- `kind=0` is the `+0x000` slot's own immediate (`d2800000`, `mov x0, #0`). It
  is the one field that says *which* slot ran, and the runner pins it separately
  from the slot body's own check.
- `esr=0x5600_0000` is the syndrome the architecture forces for this exception:
  EC `0b010101` (SVC instruction execution in AArch64 state) in bits 31:26, IL
  `1` in bit 25, and ISS `0` in bits 15:0 because the `svc`'s imm16 is zero.
  Nothing about a `svc` can make it another value, so the field is a check that
  the exception really is this instruction. `FAR_EL1` is not reported on this
  line because it is architecturally unknown for this EC; the clean image's
  terminal path prints `far=` because its own fault is a data abort.
- `elr=` is `__m2bf_sp0_svc + 4`, and the runner builds the expected string from
  that symbol in the same ELF: for an SVC the preferred return address is the
  instruction *after* the `svc`. The static audit pins the label onto the `svc`
  (the fifth of the probe's seven instructions) and pins the `svc`'s own
  encoding; the `b m2bf_unexpected` that ends the probe is checked by mnemonic
  and by its branch target, not by encoding, because its displacement is the
  linker's and an encoding pin there would pin this layout, not the code.
- `spsr=0x3c4` is `M = 0b0100` (EL1t: `SPSel` was 0 when the exception was
  taken) plus DAIF `0x3c0` (masked since `_start` and never unmasked) plus
  NZCV `0`, which the probe clears itself, so the value is a function of this
  image's own state and not of whatever the compiler left in the flags. The
  pin is an equality over the whole 64-bit readback, so every other named
  `PSTATE` field (`SSBS`, `DIT`, `TCO`, `BTYPE`, `PAN`, `UAO`, `SS`, `IL`)
  must read zero too: the first six are RES0 on cortex-a72, and `SS` and `IL`
  are copies of the interrupted `PSTATE` that are zero for this image, which
  neither single-steps nor runs in Illegal Execution state. The rest of the
  word is RES0 on this pin: `[27:26]`, `[19:16]`, `[15:14]` and `[5]`, and
  `ALLINT` `[13]`, which FEAT_NMI would implement. `[4]` is the
  mode's clear AArch64 bit. `SPSR_EL1` is 64 bits wide, and its upper half
  `[63:32]` reads zero here: `[63:37]` is reserved, `UINJ` `[36]` is
  architecturally set to 0 on taking an exception to EL1, and `PACM`,
  `EXLOCK`, `PPEND` and `PM` (`[35:32]`, FEAT_PAuth_LR/GCS/SEBEP/EBEP) would
  copy the interrupted `PSTATE` values, which this image never sets and
  cortex-a72 does not implement - so the gate's `u64` compare pins the upper
  half to zero on this pin, and a machine that implements one of those four
  with the bit set prints a different `spsr` and is refused. This image writes
  none of these fields and never writes `SCTLR_EL1`, so a nonzero value there
  is the handover's, a debugger's (an external debugger sets `MDSCR_EL1.SS`),
  or an entry effect's, not the image's; a machine whose value differs prints
  a different `spsr` and is refused, which is the point of pinning the pinned
  model's exact line. An implementing model is not by itself such a machine -
  implementing a field does not set it. `PAN` is the one an entry can set
  without anyone editing this image: taking an exception to EL1 with
  `SCTLR_EL1.SPAN` zero sets `PSTATE.PAN`, and such a machine would print
  `spsr=0x4003c4` and be refused. Whether `SPAN` is zero belongs to the
  handover, not to the image, and the image is also not guaranteed a handover
  that clears it. cortex-a72 implements neither the field nor the choice, so
  nothing in this slice exercises either branch: both sentences are
  expectations from the architecture, not observations.

**The envelope.** `linker-panic.ld` pins three PT_LOADs and asserts every
address in it: R+X `[0x4008_0000, 0x4008_8000)` with `_start` first and the
vectors at `0x4008_1000`, R `[0x4008_8000, 0x4008_c000)` for `.rodata`, and RW
`[0x4008_c000, 0x4009_4000)` for data and BSS, with the `0x120`-byte record
`SHT_NOBITS` at `0x4009_3000` and a 64 KiB NOBITS stack above it. The RX window,
the vector page, the record address and the stack are the clean image's
numbers, but the script is a separate file: a change here cannot move that
image, and its digest pin is unchanged by this addition. There is no fourth
LOAD and no tables arena at all, and the runner fails the audit if a
`.m2bf_tables` section appears - this image never builds or enables a regime.

**Why the MMU stays off.** Vector selection, `VBAR_EL1` and the exception entry
that runs the terminal path do not depend on translation, so the probe needs
none, and with the MMU off every address it uses is a physical address - the
state the M1 boot contract hands over. The counter-argument is that the clean
image takes its own banner path with translation live, so this image's banner
is not literally the same path. The answer is narrower than "the same memory":
the regime that image installs maps the PL011 through one Device-nGnRnE 2 MiB
block at `0x0900_0000`, and with the MMU off the same register accesses are
Device-nGnRnE too, while the cacheability of this image's own code, stack and
`.rodata` differs and no step of the terminal path depends on it (it loads the
format string and writes the UART). That is an argument from the regime's
contents, not an observation, and a regime-on variant was rejected because it
would duplicate the tables arena, the enable sequence and their checks -
roughly three hundred reviewed lines - for no gate the argument does not
already carry.

**Static audit.** Before it boots anything, `terminal_smoke.py` checks:

- exactly three PT_LOADs, with no duplicate virtual address, at the addresses,
  file sizes and memory sizes above; the record `SHT_NOBITS` at `0x4009_3000`
  of size `0x120`; the stack a 64 KiB NOBITS window; and no `.m2bf_tables`;
- this image's own marker anywhere in the image (not scoped to a section), and
  neither the clean image's marker nor another milestone's, so neither image
  can serve as the other's evidence;
- `_start`, `__image_start`, `__image_end`, `__stack_bottom`, `__stack_top`,
  both record symbols and all sixteen vector slot labels at their contractual
  addresses;
- the sixteen slot bodies and the linked recoverable handler through the same
  two functions `frame_smoke.py` uses (`vector_slot_errors`, `handler_errors`),
  and `__m2bf_probe_read` through the same pinned two instructions: the
  fragments the terminal path depends on are checked instruction for
  instruction. The rest of `vectors.s` - `__m2bf_enable_mmu`, which this image
  links but never runs, and `m2bf_mmu_already_on` - is covered by the enforced
  digest and by symbol presence, not by an instruction audit;
- `__m2bf_sp0_sync_probe` is exactly the seven instructions above, matched on
  mnemonic, operands and encoding with `nop` padding filtered; its label sits on
  the `svc` and its last instruction is a branch to `m2bf_unexpected`, with the
  two disassembly blocks the label splits re-joined and required to be
  contiguous;
- no atomic RMW from the three families section 6 enumerates, over every 4-byte
  unit of this image's own pinned executable section - the same helper on its own
  linked copy, `EXEC_SECTION = (".m2bfp_rx", 0x4008_0000, 0x8000)` rather than the
  clean image's pin, 8192 units of which 1004 are `.word` literal-pool words
  decoded back to instructions, 17 `br`/`blr` that make no reachability argument
  available, and the `<unknown>` naming rule with this image's own vector address;
  that section is not this image's executable memory - with the MMU off
  instruction fetch takes no permissions, so every loaded byte is executable -
  and an atomic encoding planted in `.m2bfp_ro` at `0x4008_8000` passes this scan
  (measured: zero errors); section 6 states that boundary with the clean image's
  exact match;
- the image's SHA-256 is the reviewed digest, compared before the boot, so a
  rebuilt or patched image fails the gate instead of redefining the lines.

**Mutation evidence.** `terminal_smoke.py --mutations`, which `check.sh` runs,
shows the gate refusing six oracle and ten image defects for their stated
reasons:

| Planted defect | Refused as |
| --- | --- |
| `kind=1` in the expected banner (the `+0x080` slot's kind) | settled serial line 3 |
| `esr=0x54000000` (IL clear) | settled serial line 3 |
| `elr=` pointing at the `svc` instead of the instruction after it | settled serial line 3 |
| `spsr=0x3c5` (EL1h instead of EL1t) | settled serial line 3 |
| `spsel=0` on the boot line | settled serial line 1 |
| one extra line with the boot line's text after the four | unexpected complete line |
| the `+0x000` slot patched to `mov x0, #0x1` | `slot sp0_sync` |
| the `+0x000` slot patched to branch to the recoverable handler | does not branch to the fail-stop |
| the `svc` immediate patched from 0 to 1 | probe instruction 4 |
| `msr SPSel, #0` patched to select `SP_EL1` | probe instruction 1 |
| `msr NZCV, xzr` patched to `nop` | probe instruction 2 |
| `ldadd`, `ldxr` or `ld64b` planted in one of this image's literal-pool words | `decodes as atomic RMW` |
| `0xdeadbeef` planted in a literal-pool word no instruction names | `no instruction names it` |
| `b` planted at `0x4008_004c`, branching into the first literal-pool word | `a non-instruction word` |

The first six perturb the expected lines in process, which is how an exact
comparison is shown to be exact rather than a prefix match; the last ten patch
the built artifact and re-run the static audit, so they need no second build and
no second boot. Five of those ten are the clean image's executable-section word
rows (`frame_smoke.py --mutations`) pointed at this image's own copy of the
literal pool, which is why the count grew from five to ten with this slice.
They show that the audit refuses the defect; they say nothing
about what QEMU would do with a patched image, and none is booted.

**The trust boundary.** Both images link `vectors.s`, and the gate re-verifies
the same facts about each linked copy; that is not a proof that the two copies
came from one file, because each bin compiles the source itself. What this
image does **not** share is the terminal path: `m2bf_unexpected` is Rust inside
each bin, and this bin's copy is its own function with the same shape but its
own text. It is not reused because sharing it would mean moving it into a
common crate and changing the clean image's bytes and digest. The pinned claim
is therefore about *this* terminal path: the slot's immediate, its branch
target, and the banner line that path prints.

Bounded further:

- one slot, not fifteen. The other fourteen terminal slots are pinned
  instructions this section never executes; nothing here says a `+0x080`,
  `+0x400` or `+0x600` entry would behave the same, even though each is the
  same two instructions. Section 11 enters ten of them, but through its own
  gate and its own argued entry, which is a different claim;
- the exception is one `svc` with a known immediate from a known mode. There is
  no IRQ, FIQ or SError, no lower-EL entry, no nested exception, and no
  exception raised by the terminal path itself;
- the MMU is off, so nothing here says anything about a vector entry or a
  banner access through a regime (above);
- it is one boot on the pinned QEMU, not silicon, and nothing is proved. The
  row stays `M2B-FRAME-POOL`, `specified_unverified`.

## 11. Ten slots under one gate: current-EL, lower-EL AArch64 and AArch32

Section 10 moves one terminal slot from "pinned" to "executed" with an `svc`
that needs no controller state. This probe moves ten more, in three groups that
share one gate. The first four need the controller: `+0x080` and `+0x100`
(current EL with `SP_EL0` selected) and `+0x280` and `+0x300` (current EL with
`SP_ELx`), for IRQ and FIQ. They are the interrupt half of the current-EL
quadrant, and the part of the table an `svc` from EL1 cannot reach. The other
six are the lower-EL rows, three in AArch64 state - `+0x400` (synchronous,
taken by an `svc` executing at EL0), `+0x480` (IRQ taken at EL0) and `+0x500`
(FIQ taken at EL0) - and three in AArch32 state: `+0x600` (synchronous, an A32
`svc` at EL0), `+0x680` (IRQ taken at EL0) and `+0x700` (FIQ taken at EL0).
What separates them from the first group is not the slot but the entry. A
lower-EL row writes `SPSR_EL1` and `ELR_EL1` from its own source and `eret`s to
EL0, so the two values the gate compares are the two words that row's own
`eret` put there - a declaration the audit derives from the row's `mov` and
`adr` before the build boots - rather than a context the image merely
inherited. The three AArch32 rows write the same eight-instruction prologue;
their one distinguishing bit is `M[4]` (`nRW`), which makes the target context
AArch32 User mode rather than AArch64 EL0 and sends the same `eret` to the
other half of the lower-EL table. In that context bit 9 is `CPSR.E`, not
`PSTATE.D`, and the rows clear it: their words are read in the AArch32 view,
not the AArch64 one.

The four interrupt rows cannot be checked the way `+0x000` is. The
architecture leaves `ESR_EL1` UNKNOWN for IRQ and FIQ, so no syndrome is
defined for them, and this probe does not read `ESR_EL1` at all: the gate's
instruction sequence is pinned and contains no `ESR` or `FAR` access. What an
interrupt does leave is the slot body's own `mov x0, #kind` (which slot ran),
`SPSR_EL1` (the `PSTATE` the exception entry interrupted) and `ELR_EL1` (where
it was interrupted); the interrupt's identity has to be read from the
controller, by acknowledging it. So every image arms one interrupt source and
makes it pending. The eight rows whose one unmasked class is the armed one take
it. The two sync rows, whose `PSTATE` is fully masked at EL1 and at EL0, cannot,
so their pending PPI stays pending across the `svc` and the gate acknowledges it
afterwards - which is what those rows' `intid` line means. Only to show a stray
acknowledge is refused, `fail-intid` pends a second source at a higher
priority: the acknowledge returns it and the comparison refuses the value. The
image then unmasks one class, or `eret`s to EL0 with that class already clear
in the `SPSR_EL1` it wrote, and its terminal path calls one pinned assembly
block that reads `SPSR_EL1`, `ELR_EL1` and exactly one `ICC_IAR{0,1}_EL1`. The
four values are compared with the row's constants; the banner says `ok`, or
names every field that disagrees.

**Policy.** `docs/m2b-platform.md`'s interrupt-scope paragraph is what allows
this image to write GIC state and unmask. It applies because the image is
pre-admission: no descriptor, no pool, no scratch mapping, translation off, one
PE, its own vectors, and no pool page in any address it can form: with
translation off every address is physical, and the three PT_LOADs are the only
memory the image maps or touches, so the linked handler's `0x5000_0000` is a
comparison constant, not a translation and not a mapping. The six lower-EL
rows add real EL0 contexts - three AArch64 and three AArch32 - without widening
that picture: with translation off, EL0 fetches this image's own linked text at
its physical address and executes only the instruction the audit pins at
`__m2bv_site` - the `svc`, or the self-branch - performs no data access, and
the exception that ends it is its only exit, because nothing returns to it.
AArch32 has no `SP_EL1`: a User-mode context's stack pointer is R13, which is
`SP_EL0` unconditionally, and nothing in a row or its site uses it, for the
same reason the AArch64 rows do not use theirs.
That changes what the image has entered, not what it can reach. Nothing here
relaxes the masked entry, non-returning vectors or fail-stop requirements for an
image that manages the pool, and this probe licenses no interrupt there.

The image is `kernel/m2b-frame-probe`'s third bin (`--features
vector-gate,<row>`, bin `m2b-vector-gate-probe`, sources `src/vector_main.rs`,
`src/vector_image.rs`, `src/vector_gate.s` and ten prologue files), built once
per row into its own target directory. Like the panic image it compiles
`vectors.s` itself; it does not share a linked artefact with the other two bins.
`crates/frame-pool/vector_gate_smoke.py` is its gate; `check.sh` runs it after
`terminal_smoke.py`. Its `--run` mode builds and boots the first row
interactively with serial on stdio; it skips the static audit, the digest
comparison and the oracle, so that boot is inspection, not evidence.

**The rows.** Ten rows, and four builds that keep a deliberately wrong
expectation (below).

| Row | Slot | `SPSel` | GIC group | kind | `SPSR_EL1` | INTID | Feature |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `sp0-irq` | `+0x080` | `SP_EL0` | 1 | 1 | `0x344` | 30 | `row-sp0-irq` |
| `sp0-fiq` | `+0x100` | `SP_EL0` | 0 | 2 | `0x384` | 30 | `row-sp0-fiq` |
| `spx-irq` | `+0x280` | `SP_ELx` | 1 | 5 | `0x345` | 30 | `row-spx-irq` |
| `spx-fiq` | `+0x300` | `SP_ELx` | 0 | 6 | `0x385` | 30 | `row-spx-fiq` |
| `fail-kind` | `+0x080` | `SP_EL0` | 1 | 5 expected, 1 run | `0x344` | 30 | `gate-fail-wrong-kind` |
| `fail-intid` | `+0x280` | `SP_ELx` | 1 | 5 | `0x345` | 30 expected, 5 acknowledged | `gate-fail-stray-intid` |
| `fail-spsr` | `+0x080` | `SP_EL0` | 1 | 1 | `0x345` expected, `0x344` run | 30 | `gate-fail-wrong-spsr` |
| `fail-elr` | `+0x280` | `SP_ELx` | 1 | 5 | `0x345` | 30 | `gate-fail-wrong-elr` |

The lower-EL rows are a second and a third group, and their `PSTATE` column
names the word the row's own `eret` wrote rather than a context this image
entered from:

| Row | Slot | Exception | `PSTATE` written | GIC group | kind | `SPSR_EL1` | INTID | Feature |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `lower-a64-sync` | `+0x400` | `svc` at EL0 | EL0t, all masked | 1 | 8 | `0x3c0` | 30 armed, never taken | `row-lower-a64-sync` |
| `lower-a64-irq` | `+0x480` | IRQ at EL0 | EL0t, I clear | 1 | 9 | `0x340` | 30 | `row-lower-a64-irq` |
| `lower-a64-fiq` | `+0x500` | FIQ at EL0 | EL0t, F clear | 0 | 10 | `0x380` | 30 | `row-lower-a64-fiq` |

The AArch32 group is the same entry with `nRW` set:

| Row | Slot | Exception | `PSTATE` written | GIC group | kind | `SPSR_EL1` | INTID | Feature |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `lower-a32-sync` | `+0x600` | A32 `svc` at EL0 | AArch32 User, F/I/A set (`E`, `T` clear) | 1 | 12 | `0x1d0` | 30 armed, never taken | `row-lower-a32-sync` |
| `lower-a32-irq` | `+0x680` | IRQ at EL0 | AArch32 User, I clear | 1 | 13 | `0x150` | 30 | `row-lower-a32-irq` |
| `lower-a32-fiq` | `+0x700` | FIQ at EL0 | AArch32 User, F clear | 0 | 14 | `0x190` | 30 | `row-lower-a32-fiq` |

**The AArch32 word.** These are not the AArch64 rows' words with one bit set;
they are read in the AArch32 view of the same register, where the field names
differ. `M[4] = 1` (`nRW`) with `M[3:0] = 0b0000` is AArch32 User mode
(`M[4:0] = 0b10000`), not EL0t, so the `eret` enters A32 state at EL0. In this
view `E` `[9]` is `CPSR.E`, the endianness of data accesses, and there is no
`D` bit: the AArch64 rows' bit 9 and these rows' bit 9 are different fields
that share a position. `A` `[8]`, `I` `[7]` and `F` `[6]` mean the same in both
views, and `T` `[5]` is clear, which is what makes the context A32 rather than
T32. With `A`, `I` and `F` all set the masked ARM-state User word is `0x1d0`;
clearing the one class a row unmasks gives `0x150` (IRQ) and `0x190` (FIQ), and
setting `T` on `0x1d0` gives `0x1f0`, the T32 word measured below. Each row
declares which view its word means, and the equality pins the model's readback
of that number. An AArch32 User context has no `SP_EL1`; its stack pointer is
R13, which is `SP_EL0` unconditionally. The rows install a mapped value there
for the same reason the AArch64 rows do, and nothing reads it.

The site's two words are raw A32 encodings: `svc #0` is `0xef000000` and `b .`
is `0xeafffffe`. They are emitted with the assembler's `.inst` directive rather
than `.word`, because a `.word` takes a data mapping symbol: the section then
renders those bytes as `.word` data, the shared scan treats them as literal-pool
words, and the site block this audit disassembles would not contain the word it
pins. The audit compares them by value, because the pinned disassembler
decodes the section as AArch64 and prints the `svc` as `<unknown>` and the
branch as `bics x30, xzr, xzr, ror #63` - each a checkable text that is not a
statement about the bits. The `ELR_EL1` offset follows the same rule as the
AArch64 rows and for the same reason: an A32 instruction is four bytes, so the
A32 `svc`'s preferred return address is the next instruction, `site + 4`, while
the two interrupt rows save the address of the A32 instruction their EL0
context was about to execute - the `b .` at the site - which is `site + 0`.

**A T32 row is a later slice, and the narrow site is why.** With `T` set the
same `eret` reaches the same `+0x600` slot, because the exception is still a
synchronous one from AArch32 EL0, but the site's four bytes are then two
16-bit T32 halfwords rather than one A32 word: `0x0000` is `movs r0, r0`, and
the halfword pair at `site + 2`, `ef00 fffe`, is a 32-bit T32 encoding inside
the Advanced SIMD data-processing space - the same space's `ef00 0000`
(`0xEF00` with `0x0000` as its second halfword) decodes as `vhadd.s8 d0, d0,
d0`, while this pair is unallocated there - and a Thumb-context disassembly
of these bytes with the pinned disassembler renders `ef00 fffe` `<unknown>`:
an undefined instruction. Even on a machine that allocated the pair to an
SIMD instruction, this pin could not run it at EL0, since nothing in the
image writes `CPACR_EL1` and that register's `FPEN` reset value is
architecturally UNKNOWN, so the zero it holds here is the handover's
(`CPACR_EL1` reads zero on the pinned invocation, read through the gdbstub
before the first instruction). One boot measured the outcome, with only the
literal moved to `0x1f0` and the digest bypassed: the same `+0x600` slot ran
with `kind=12` (a synchronous exception from AArch32 EL0), the entry saved
`spsr=0x1f0`, and `ELR_EL1` was `site + 2`: the preferred return address of an
undefined instruction is its own address, not the next one. The gate would
refuse that row on two fields at once: `spsr` is not its declared `0x1d0`, and
the `elr` offset is not the four its declared `a32-svc-loop` site shape
promises. Four properties would have to change for a T32 row, and they are why
it is not this slice: its `ELR` lands mid-unit, `T` is a real field of the
word rather than a bit to hold clear, instruction alignment is halfword rather
than word, and the 4-byte scan unit would stop corresponding to one
instruction. The measurement also shows what the row's declaration buys: a T32
row that declared an `a32-svc-loop` site would be told `site + 4` and would
print `FAIL` on the machine's `site + 2`.

On the six lower-EL rows the gate's `SPSR_EL1` constant is the literal the
row's `mov` loads and the site is the row's own `adr` target, so both compared
values are that row's declaration and the source is their only origin. The
`fail-elr` build is the
one whose gate is told a value the machine does not deliver - `__m2bv_site +
4`, the first zero-fill `udf #0x0` word after the self-loop, the only one in an
`SP_ELx` build and the first of three in an `SP_EL0` build - and the two sync
rows are the ones whose delivered offset is not zero, because an `svc`'s
preferred return address is the instruction after it.

Each build's reviewed SHA-256, which the runner checks before it boots
anything:

```
lower-a32-sync  66528  f832e43d8f18a20ff9c201a531abfc777ffc717537904b5dc6228a194611d43d
lower-a32-irq   66528  0eae1ef1e9af3561dd577ef93015074840e8b2332c460a2acb7e552b50a660fe
lower-a32-fiq   66528  7a2579a37b9184b7526e129fcc9a6d1c025a516abcfa4c47a6b750d3c427900d
lower-a64-sync  66528  cedbe7badf531deebe458b14d857155ffdd16773274c5b0523dd170403a05cb1
lower-a64-irq   66528  0c2b52f0d7970aaf21691f7af8f100a5e2d3985c4bdf6dabc12bc703ef02415f
lower-a64-fiq   66528  19448fb45c865286bfe3a54521029fc749a899df0cd5dec431901b15ff5e4c2a
sp0-irq         66528  eb026f09fdf54766847c91661b1de3a12a35edebdc0000783cc61e3f0dec5919
sp0-fiq         66528  7b4da0aa6e96125eb08622f5ae652e2522dfc0bae3d99dd404ffdea828c0a668
spx-irq         66528  e80bfe184245430057a8299dfca0a109541e888f61a1ff30b073aa6b2f20fdec
spx-fiq         66528  306f3660c1da43c36f2aa7e3e0bf83598d86fc781387481540af9e6d131b5927
fail-kind       66528  ad85b6dd3811077f5115a0a9037e47fc3fb1d0fa8bbb13937c4261f934b7aff2
fail-intid      66384  0553eea1d80febc1f423c89debba332f0e70c5d9b85b42a3b3ade808bfc8a1fc
fail-spsr       66528  801aba30bc47610e9ac934b39c4edac4eccff51479dd72f1abe453ec610597e5
fail-elr        66520  0e518414653b3f877670b2f5b21edfe9bc403f58b67cc4a0be92ad55748b4e13
```

The eleven builds this document already carried are re-pinned too (the enforced
SHA-256 of a build changes whenever a source line does, and this slice's edits
are above the `panic!` sites). Each of those eleven differs from its published
copy in seven bytes, all of them in the read-only data segment, with no size
change and nothing in the executable section: the four `core::panic::Location`
records a build carries hold the `line` fields of the bin's four `panic!`
calls, all in `vector_image.rs`, and no `expect` or `unwrap` in its sources -
this slice adds 124 lines above them in `vector_image.rs`: 840, 916, 921 and
939 read 964, 1040, 1045 and 1063 here, the four `panic!` sites' own lines,
each moving one or two bytes of its little-endian word. The three AArch32
builds are new, and their literals were corrected after review, from the
AArch64-plus-`nRW` words to the AArch32-view ones above, so their three
digests are re-pinned a second time; the eleven other builds are
byte-identical to the copies this slice first pinned. All fourteen digests
are therefore re-pinned rather than carried over.
The runner matches the pinned location line by file only, so the same edited
file is still the pinned source.

**Why these ten.** The four current-EL rows are the ones this pin can enter
without adding a lower EL, an AArch32 context or a translation regime: the
image stays at EL1 with the MMU off, the state section 10 already establishes.
`SP_EL0` and `SP_ELx` select different slot groups by `SPSel` alone, and IRQ
and FIQ exercise both wired interrupt classes and both acknowledge registers.
The three lower-EL AArch64 rows are the next set the same envelope reaches: with
the MMU off, EL0 fetches the image's own linked text at its physical address, so
one `eret` carrying an `SPSR_EL1` this image chose enters a real EL0 AArch64
context without a translation regime, a second image or a page of user code.
They cover the three exceptions that arrive from EL0 in AArch64 state -
synchronous, IRQ and FIQ - and they are the rows whose two compared values come
from an `eret` the row writes rather than from an entry the image inherited. The
three AArch32 rows cost one more bit and no new envelope: the same eight-
instruction prologue, the same site discipline, an `eret` whose word only sets
`nRW`, and raw A32 words where the AArch64 rows have A64 ones. They cover the
same three exceptions from the other instruction set at EL0, and they are the
last three terminal slots this pin can reach - the four SError slots need a
source this machine does not have.

**Group 0 is the new path, and its evidence is the narrowest here.** Every
GIC-touching image in this repository before this one uses Group 1: the M2 entry
probe's timer and this probe's IRQ rows. A FIQ row changes the distributor's
enable from `0x52` to `0x51` - `GICD_CTLR` bit 0 (`EnableGrp0`) instead of bit 1
(`EnableGrp1NS`) - enables `ICC_IGRPEN0_EL1`, puts PPI 30 in group 0 through
`GICR_IGROUPR0`, and acknowledges with `ICC_IAR0_EL1` rather than `ICC_IAR1_EL1`.
Step 3 reads back each of those writes, and the action line pins `ctlr=0x51
grp=0`, so a row that enabled the wrong group fails before the exception
context is entered. What the row then shows is that this sequence enters
`+0x100`, `+0x300`, `+0x500` or `+0x700` and that `IAR0` returns the armed
INTID. It does not exercise `ICC_CTLR_EL1.CBPR` or any
priority-grouping configuration, does not disturb the security-state split
(`GICD_CTLR.DS` is forced to single-security-state), and says nothing about how
a group-0 interrupt would differ from a group-1 one beyond the register it is
acknowledged from. The one thing that is not merely read back is the entry: a
group error has no silent path here, because only `F` is unmasked - in the
current-EL rows by the one `DAIFClr` and in the lower-EL FIQ rows by the
`PSTATE` their `eret` loads - so the interrupt is either taken as FIQ through
the FIQ slot or not taken at all, in
which case no banner appears and the runner times out. Those two observations
(the readbacks and the entered slot) plus the acknowledged word are the whole
of the group-0 argument, which is why the four FIQ rows are separate builds
with their own digests rather than a feature bit on the IRQ rows.

**What it does.**

1. Checks the same entry conditions as the terminal-slot image: EL1h with
   `SP_EL1` selected, all of DAIF masked, affinity 0 and `SCTLR_EL1.M` clear.
2. Installs the same sixteen-slot table, checks its address and 2 KiB
   alignment, writes and reads back `VBAR_EL1`, and checks the pinned
   `0x120`-byte record at `0x4009_3000`, below the stack. It also pins
   `MODE_MARKER` and its own row marker so the runner can tell which build it
   booted.
3. Prints the boot line, then configures exactly one interrupt source in
   `init_gic()`. Every step is read back and a deviation panics before DAIF is
   touched:
   - `GICD_PIDR2.ArchRev` must be 3, and `GICR_TYPER`'s affinity must be this
     PE's `MPIDR_EL1` affinity;
   - `GICD_CTLR` is taken to single-security-state with affinity routing, every
     group disabled, and `RWP` polled clear with a bound;
   - the redistributor is woken (`ProcessorSleep` cleared, `ChildrenAsleep`
     polled clear with a bound); the CPU interface is switched to system
     registers (`ICC_SRE_EL1.SRE`), `ICC_CTLR_EL1.EOImode` is 0, and
     `ICC_PMR_EL1` is `0xff`, which is above the priority armed below;
   - PPI 30 (the pinned `virt` map's non-secure EL1 physical timer PPI) is put
     in this row's group, made level-sensitive, given priority `0xa0` and
     enabled; for the stray-INTID row, SGI 5 joins it in group 1 with priority
     `0x80`;
   - exactly one distributor group and the matching CPU-interface group are
     enabled (`GICD_CTLR` reads `0x51` for group 0 and `0x52` for group 1,
     `ICC_IGRPEN{0,1}_EL1` reads 1);
   - the source is made pending with one `GICR_ISPENDR0` write and the pending
     bit is read back.
4. Prints the action line with those readbacks (row, arch revision, `GICD_CTLR`,
   group, group-enable, PPI enable and pending, and `sgi=5` on the stray row),
   and enters the row's prologue. For `SP_EL0` rows:
   `msr SP_EL0, x0; msr NZCV, xzr; isb; msr SPSel, #0`, then
   `msr DAIFClr, #<2 for IRQ or 1 for FIQ>`; for `SP_ELx` rows the first and
   last are omitted, leaving `msr NZCV, xzr; isb` and that clear; every
   current-EL row then ends in `__m2bv_site: b __m2bv_site`. A lower-EL row's
   prologue is eight instructions: `msr SP_EL0, x0; msr NZCV, xzr; mov x1,
   #<spsr>; msr SPSR_EL1, x1; adr x2, __m2bv_site; msr ELR_EL1, x2; isb;
   eret`, with no `DAIFClr` at all, because its unmask is the `PSTATE` the
   `eret` loads. Its site is `svc #0` and then the self-branch for the two sync
   rows, and the self-branch alone for the four interrupt rows; on the AArch32
   rows those words are raw A32 encodings, so the prologue's one differing
   literal is the one whose `nRW` bit selects AArch32 User mode, and whose
   bit 9 that view reads as `CPSR.E`, for the same `eret`. Nothing from a
   current-EL row's unmask to its self-loop, and nothing in a lower-EL row from
   its first `msr` to the site instruction, reads or writes memory. The
   self-loop is why a loop row has no timing component: whether the pending
   interrupt is taken at the unmask or the `eret`, or one instruction later,
   `ELR_EL1` is the site label, because the branch targets itself and is the
   only instruction that context executes. The sync row has no such choice: the
   `svc` is the exception, so `ELR_EL1` is the word after it.
5. The slot body `mov x0, #<kind>; b m2bf_unexpected` runs, so the terminal
   path is entered with the slot's own immediate in `x0`. A lower-EL row
   reaches that body through an exception from EL0, which always enters EL1h
   with `SP_EL1` selected, so the banner path runs on the same stack as every
   other row's; the `SP_EL0` word its prologue wrote is a mapped address that
   nothing in the row reads. `m2bf_unexpected` calls
   `__m2bv_gate_capture(group0, out)`, which reads `SPSR_EL1` and `ELR_EL1` and
   then acknowledges once, `ICC_IAR1_EL1` for a group-1 row or `ICC_IAR0_EL1`
   for a group-0 row. It stores all three. On the two sync rows that
   acknowledge returns the PPI the masked `PSTATE` never let in; on the other
   eight it returns the source that entered the slot. It never reads `ESR_EL1` or
   `FAR_EL1` - the architecture leaves `ESR_EL1` UNKNOWN for IRQ and FIQ, and
   the sync rows' syndromes are defined (`EC` `0x15` for SVC from AArch64 and
   `EC` `0x11` for SVC from AArch32, with different `ISS` meanings) but not
   read either, so no row's comparison depends on a syndrome - and it never
   writes an EOI: the machine is powered off instead, so no interrupt is
   deactivated. That is deliberate. These rows take the exception at EL1 and
   stay there: the fail-stop banner and the PSCI off are the whole terminal
   path, so no row returns to EL0, no row has a second iteration, and nothing
   spins at EL1. An image that ereted back would have to answer a question
   these do not: with the interrupt acknowledged but never deactivated it would
   run on in EL0 behind an interrupt that can never signal again and that
   nothing in the image clears, while an image that returned with the source
   still pending would re-enter the slot on the first EL0 instruction, forever.
6. Compares `kind`, the whole 64-bit `SPSR_EL1` readback, `ELR_EL1` against
   `__m2bv_site`'s address plus the row's delivered bias (zero on the eight loop
   rows and four on the two sync rows) and the acknowledged `INTID`, then prints one
   banner line and powers off through PSCI. A mismatch prints `FAIL` naming
   every field and its expectation.

`vector_gate_smoke.py` requires exactly these four complete lines, once each,
with nothing else on a settled log and a clean PSCI off:

| Line | Notes |
| --- | --- |
| `boot ok, el=1 spsel=1 daif_masked=yes aff0=0 mmu_off=yes` | the entry state the image checked; the image enters on `SP_EL1`, and an `SP_EL0` row selects `SP_EL0` only in its own prologue |
| `row sp0-irq, gic arch=3 ctlr=0x52 grp=1 igrpen=1 enabled=1 pending=1` | the controller state it read back; `ctlr=0x51 grp=0` for the FIQ rows, and `sgi=5` on the stray row |
| `¡AY KERUBA! kernel panic: M2b vector gate: ok kind=1 spsr=0x344 elr=0x40081970 intid=30` | the banner; `elr` is a relation to `__m2bv_site`, built from the symbol, not this address, and four bytes past it on a sync row |
| `  at kernel/m2b-frame-probe/src/vector_image.rs:1040:9` | the panic formatter's location, matched as a pattern: only the file is pinned; the `FAIL` builds print their own `panic!`'s `1045:5`, and both line numbers moved with this slice's edits above them |

**The fields, decoded.**

- `kind` is the slot body's own immediate, and it is the field that says which
  slot ran. The static audit pins the slot bodies separately, so the row's kind
  is checked twice: as the body's pinned instruction and as the value the gate
  compares.
- `spsr` is the `PSTATE` the exception entry interrupted. On the four
  current-EL rows that is the context the image was running in: the mode bits
  are `0b0100` (EL1t: `SP_EL0` was selected) or `0b0101` (EL1h), the D and A bits
  are 1 because `_start` masks all four classes and this image never writes
  `DAIF` again except for its one clear, the *unmasked* class's bit is 0
  because the exception can only be taken after that write, and the other
  three classes are still masked. NZCV is 0 because the prologue clears it.
  So `0x344` reads: EL1t, D and A set, I set, F clear, NZCV 0 - an IRQ row; the
  FIQ rows show the mirror image `0x384`, and `0x345`/`0x385` add `SPSel` 1.
  The pin is an equality over the whole 64-bit readback, so every other named
  `PSTATE` field must read zero too, exactly as section 10's `spsr` pin
  discusses, and the same caveat applies: a machine whose value differs is
  refused, not silently accepted. The D and A bits are a pin on the pinned
  model as well: an implementation that read them back as 0 would print
  another value and be refused - but those two are this image's own writes,
  made by `_start` and by the prologue, values the model returns rather than
  values the handover hands in. The other eight fields - nine bits of the
  word, since `BTYPE` is `[11:10]` - read zero for two reasons, and neither is
  the D/A one. Six are RES0 on this pin: `PAN` `[22]`, `UAO` `[23]`, `SSBS`
  `[12]`, `DIT` `[24]`, `TCO` `[25]` and `BTYPE` `[11:10]`. `cortex-a72`
  implements none of the six, so there is no `PSTATE` field to copy and no
  value the handover or the model can put there; a model that implemented one
  would refuse a nonzero readback, fail-closed, including a correct run whose
  handover had set it. A machine with FEAT_SSBS that arrived with `SSBS` set
  prints `spsr=0x1344` for this row and is refused, and `PAN` is reachable the
  same way only when `SCTLR_EL1.SPAN` is zero, a value this image also cannot
  choose. That is the argument: the equality refuses a correct run on a
  machine whose handover differs, so each of the six is a pin on this model's
  handover and not a claim that the architecture forbids the bit. The
  remaining two fields are not RES0 - `cortex-a72` implements both - and
  `SPSR_EL1` holds copies of the interrupted `PSTATE`, not zeros the
  architecture forces: `SS` `[21]` is that context's Software Step bit, zero
  here because nothing single-steps (a context entered under Software Step
  prints `spsr=0x200344` and is refused), and `IL` `[20]` is that context's
  Illegal Execution state bit, zero here because it is ordinary AArch64
  execution (a context that was in Illegal Execution state prints
  `spsr=0x100344`). The rest of the word is RES0 on this pin: `[27:26]`,
  `[19:16]`, `[15:14]` and `[5]`, and `ALLINT` `[13]`, which FEAT_NMI would
  implement - a machine with it set prints `spsr=0x2344` and is refused.
  Those are the AArch64 view's field names: `[5]` is `T` in the AArch32 view,
  which the rows below read, not a reserved bit. `[3:0]` is the `0b0100`
  quoted above with `[4]` clear as the AArch64 bit, and the upper half
  `[63:32]` reads zero on this pin too - `[63:37]` is the only part of it the
  architecture reserves, and `[36]` to `[32]` are `UINJ`, `PACM`, `EXLOCK`,
  `PPEND` and `PM`, which FEAT_UINJ, FEAT_PAuth_LR, FEAT_GCS, FEAT_SEBEP and
  FEAT_EBEP would implement. `SPSR_EL1` is 64 bits wide, so the gate's `u64`
  constant pins the upper half too; it is zero here for the reserved,
  architecturally cleared and copy-field reasons given in section 10.

  On the six lower-EL rows the same equality pins a different thing: not the
  entry's account of a context the image inherited but the word the exception
  copied out of EL0, and each row's own `eret` is its only writer. The three
  AArch64 rows' `0x3c0`, `0x340` and `0x380` are their `movz` literals:
  `M[3:0] = 0b0000` (EL0t,
  the interrupted context's level), `M[4] = 0` (the AArch64 source), NZCV zero,
  and D, A, I and F exactly as the row set them - all four masked on the sync
  row, I clear with D, A and F masked on the IRQ row, F clear with D, A and I
  masked on the FIQ row. The `DAIFSet, #0xf` that `_start` runs first and the
  prologue's `msr NZCV, xzr` are EL1 state: the `eret` replaces `PSTATE` with
  the literal, so neither is what EL0 runs under. The audit derives the
  `movz` encoding and its operand from the row's declared value before the
  build boots, so a row cannot write one word and gate another. What the
  equality then adds is a pin on the model: QEMU's `eret` must load `PSTATE`
  from `SPSR_EL1`, its EL0 execution must hold D and A as written here, and
  its entry to EL1 must save them unchanged. Whether an EL0 context is
  architecturally required to hold either bit as the `eret` wrote it was not
  probed separately, so a model that treated one as zero at EL0 would print a
  different `spsr` and be refused, fail-closed, and the failure would be this
  pin's.

  The three AArch32 rows pin a word read in the AArch32 view, and the view is
  part of the declaration. `M[4] = 1` (`nRW`) with `M[3:0] = 0b0000` names
  AArch32 User mode, so the interrupted context is AArch32 and the exception
  enters the other half of the lower-EL table; `T` `[5]` is clear, so the
  context is A32 rather than T32; `E` `[9]` is `CPSR.E`, the endianness of
  data accesses, and this view has no `D` bit at all - the AArch64 rows' bit 9
  and this view's bit 9 are different fields that share a position, and only
  the view says which the word carries. `A` `[8]`, `I` `[7]` and `F` `[6]` are
  read in the AArch32 account with the same meanings. The literals are
  `0x1d0`, `0x150` and `0x190`: the masked ARM-state User word with the one
  class the row unmasks clear, and `E` clear. They are not their AArch64
  counterparts plus a bit - `0x3c0` carries `D` set at bit 9, while `0x1d0`
  carries `E` clear at the same position - so the equality pins the number and
  the row's statement of which field its ninth bit is. `E` clear is a
  declaration about this row, not a measurement: `SPSR_EL1.E` is RES0 on an
  implementation that does not support big-endian operation, so a word with
  `E` set would make the equality depend on that support rather than on the
  transfer this row performs - the pin stays where it tests the row's own
  claim, and does not move to an unrelated model property. The AArch64 rows
  keep `D` and `A` set for the complementary reason: there the equality on
  those fields is part of what the row asserts about its own entry. The model
  pin is the same one: the `eret` must load this `PSTATE` into an AArch32
  context and the entry must save it back. A model that ignored `nRW` would
  not enter AArch32 at all, so its slot, and the kind that reaches it, would
  differ; a model that read bit 9 as `D` would return the same number, and
  nothing in this row separates the two readings, so the view is the
  declaration and the equality is a pin on the value.

  The row's `eret` and the frame it leaves behind are separate claims. The
  instruction installs `PSTATE` from `SPSR_EL1` and branches to `ELR_EL1`. On
  the three AArch64 rows the re-entered context is EL0t with `M` selecting
  `SP_EL0`; on the three AArch32 rows it is AArch32 User mode, where `M[4]` is
  set and the stack pointer is R13 - `SP_EL0` unconditionally, since AArch32
  has no `SP_EL1`. It consumes neither register either, so both go on holding
  the literal and the site address the row wrote until the exception
  overwrites them with the context it interrupted. What the gate compares is
  that second thing, the captured frame, not the writeback. The sync row
  shows they are different claims rather than one: its `eret` wrote `ELR_EL1`
  as the site, and the frame holds `site + 4`,
  the `svc`'s preferred return address.
- `elr` is `__m2bv_site` on the eight loop rows and `__m2bv_site + 4` on the
  two sync rows, whose `svc` has a preferred return address one instruction
  later - four bytes, since an A64 and an A32 instruction are both four bytes.
  A T32 `svc` would deliver `site + 2`, mid-unit, and no row builds one: the
  T32 case above measured that offset. The synchronous and asynchronous rows
  are separate claims - an `svc`'s preferred return address is the next
  instruction, an interrupt's is the one that was about to execute - and
  neither reading is inferred from the other. For an asynchronous exception
  the architecture saves the address of the EL0
  instruction that was about to execute - the `eret`'s own target, not the
  `eret` - and on the four interrupt rows that target is `__m2bv_site`, the
  label immediately after the `eret` whose address the row's `adr` writes into
  `ELR_EL1`. The runner builds the expected string from the symbol in the same
  ELF, and the offset is not free: each row declares its site's shape, and the
  audit refuses a row whose declared delivered offset is not the one that
  shape produces - zero for a self-loop, four for an `svc`. The `fail-elr`
  self-test is the one build whose `want` is not the delivered value, and it
  exists to show that this comparison is load-bearing.
- `intid` is the raw `ICC_IAR{0,1}_EL1` word, compared with 30. It is what
  proves a real interrupt was pending and was acknowledged: the arbitration is
  the controller's, not the image's. Reading the raw word rather than its
  `INTID` field also pins the `CPUID` bits to 0, which this one-PE machine
  fixes. A spurious acknowledge reads `1023` and fails the comparison; it is
  not an interrupt and cannot satisfy a row. On a sync row this is the
  source that was armed and pending, not one that entered the slot: `kind`
  says which exception that row took, and the acknowledgement says what the
  controller held.

**Four self-tests.** The gate compares four fields in one conjunction, so each
field gets a build that keeps every other expectation right and moves that one
field alone: a comparison that was missing, or that compared a constant, could
not print the exact `FAIL` line for that field. That is what shows the banner
is a comparison and not a constant it was built to print, and it is why
`fail-spsr` and `fail-elr` exist alongside the two `fail-*` rows that the first
version of this probe had.

- `fail-kind` is the `+0x080` slot with everything else identical, but the
  gate expects kind 5. It must print `FAIL kind=1 want=5` with SPSR, ELR and
  INTID matching.
- `fail-intid` is the `+0x280` slot with SGI 5 armed in group 1 at priority
  `0x80`, a higher priority (the numerically lower value) than PPI 30's
  `0xa0`, so the controller signals it first. It must print `FAIL` with `intid=5 want=30` and the other three
  fields matching. The acknowledged source is a real interrupt that the image
  did not mean to arm, and the row refuses it rather than handling it - the
  distinction `docs/m2b-platform.md`'s interrupt-scope paragraph requires of a
  probe.
- `fail-spsr` is the `+0x080` context with the `+0x280` row's `SPSR_EL1`
  expectation, so the gate is told `0x345` and runs on `0x344`: one `SPSel`
  mode bit apart, not a reserved bit. The runner does not type the second
  number: the want is derived from the row's own `0x344` exclusive-or a one-bit
  bias, so the two cannot drift apart. It must print
  `FAIL kind=1 want=1 spsr=0x344 want=0x345 elr=<site> want=<site> intid=30
  want=30` - the line names every field, so the other three values are printed
  and must match.
- `fail-elr` is the `+0x280` context with the gate told one word past the site.
  That want is a relation built from the same ELF's `__m2bv_site` symbol plus
  four, not an address typed into the runner, so placement does not rebaseline
  it; four is the first zero-fill `udf #0x0` word after the self-loop, the only
  one in this `SP_ELx` build. The run's site label is printed as
  `elr=<site> want=<site+4>` with the other three fields matching.

**Static audit.** Before it boots anything, `vector_gate_smoke.py` checks:

- exactly three PT_LOADs with no duplicate virtual address, at the addresses,
  file sizes and memory sizes of the terminal image's envelope; the record
  `SHT_NOBITS` at `0x4009_3000` of size `0x120`; the stack a 64 KiB NOBITS
  window; and no `.m2bf_tables` section - this image builds and enables no
  regime;
- this image's common marker and exactly its own row marker; every other row's
  marker, the clean image's, the terminal image's and another milestone's are
  forbidden, so no build can stand in for another row or another image;
- `_start`, `__image_start`, `__image_end`, the stack symbols, both record
  symbols and all sixteen vector slot labels at their contractual addresses;
- the sixteen slot bodies and the linked recoverable handler through the same
  `frame_smoke.py` functions the other two runners use, and
  `__m2bf_probe_read` through the same pinned instructions;
- the row's prologue instruction for instruction, from `__m2bv_probe` to the
  site label: the five `SP_EL0`, three `SP_ELx` or eight lower-EL preamble
  instructions, then the site's own instructions - the self-branch alone on a
  loop row, `svc #0` and then the self-branch on the two sync rows - with each
  A64 branch checked as a relation to `__m2bv_site` and its encoding derived
  from its own address (a sync row's branch is `17ffffff`, a zero displacement
  from the word after the `svc`), while the three AArch32 rows' site words are
  compared by value - `ef000000` then `eafffffe`, or `eafffffe` alone - because
  the pinned disassembler decodes the section as AArch64 and its text for
  those words is not a statement about them. Past them come the zero-fill
  alignment words - at most the three a 16-byte function boundary can need,
  every one of them `udf #0x0`; as built each `SP_ELx` row has one, each
  `SP_EL0` row three, both sync rows three and the four lower-EL interrupt
  rows none, because on those four the next function begins at
  `__m2bv_site + 4`, where the site's own instructions end (each build's digest
  pins the bytes, so the count itself is not a separate rule); the first
  alignment word follows the site's instructions, `__m2bv_site + 4` on a loop
  row and `__m2bv_site + 8` on a sync row. The site block is re-read with
  `-d -z`, because `-d` alone renders a zero run as `...` and a padding rule
  that never saw the individual words would pass vacuously. The rule once read
  `-d` output only,
  so it asserted coverage of a padding it could not see, and until this one it
  compared the `nop`-filtered sequence, so what it refused was any word that
  was neither `udf #0x0` nor a `nop`, and a `nop` among those words passed the
  audit and, once re-pinned, the digest. A check that cannot fail is worse than
  no check, because it reads as coverage. The site block's words are now
  compared as its own disassembly entries, not through
  `frame_smoke.instruction_sequence`, which drops `nop`: a `nop` is not
  `udf #0x0` padding and the filtered sequence would lose it, so a `nop` in
  any padding word is refused as a non-padding instruction. The mutation rows
  plant the defect each shape can carry: a `nop` in the first padding word -
  `__m2bv_site + 4` on the eight current-EL and self-test rows,
  `__m2bv_site + 8` on the two sync rows - and the site's own branch replaced
  by a `nop` on the four lower-EL interrupt rows, which have no padding word.
  The "at most three" cap is defensive, not demonstrated: a fourth word past
  the site belongs to the next symbol's block, so no alignment-word patch can
  plant one and no listed mutation exercises it;
- the row's own declaration, on the six lower-EL rows, is derived rather than
  repeated: the `SPSR_EL1` the gate pins must be the immediate the prologue's
  `mov` loads - the checker builds that instruction's expected encoding and
  operand from the row's declared value - and the `adr` must reach
  `__m2bv_site`; the `ELR_EL1` offset must be the one the row's declared site
  shape delivers, zero for a self-loop and four past an `svc`; and on a
  lower-EL row - the only rows whose `eret` installs the word, so the only
  rows with a mode to check: a current-EL row's `SPSR_EL1` is the entry's
  save of its own EL1 context, whose `M[3:0]` is `0b0100` or `0b0101` - the
  word's mode field must agree with the site's machine: `M[3:0] = 0b0000`,
  with `nRW` set exactly when the site is AArch32, so a word and a site from
  different machines cannot pass as one declaration. The delivered
  offset is checked on every build and the wanted offset on every build that
  expects `ok`, so a row cannot write one word and gate another, or declare an
  `svc` site and expect the loop's offset. The `fail-elr` self-test is the one
  build allowed to name a want the machine does not deliver, and it exists for
  that reason;
- `__m2bv_gate_capture` as exactly ten pinned instructions, with its two
  internal branch displacements checked as offsets from the symbol. That pin
  is what shows the gate reads `SPSR_EL1` and `ELR_EL1`, acknowledges exactly
  one `IAR`, and never reads `ESR_EL1` or `FAR_EL1` - the architecture leaves
  `ESR_EL1` UNKNOWN for IRQ and FIQ, so no syndrome exists to check;
- exactly one `msr DAIFClr` in the whole executable section, carrying the row's
  immediate, or none at all on a lower-EL row, whose `eret` loads the `PSTATE`
  its prologue wrote; and the only `msr DAIFSet` is the `DAIFSet, #0xf` that
  `_start` runs first: the image masks once on entry, then unmasks one class,
  once, or leaves that to the `eret`;
- no atomic RMW from the three families section 6 enumerates in any 4-byte unit
  of its own pinned executable section, every decoded `.word` accounted for,
  every branch on an instruction - the same scan on this image's own copy
  (`.m2bfp_rx` at `0x4008_0000`, `0x8000` bytes);
- that scan's coverage boundary here is the panic image's, not the clean
  image's: the MMU is off, so instruction fetch takes no permission and every
  loaded byte is executable in principle, while the scan classifies only the
  pinned `.m2bfp_rx`. EL0 does not widen it - the only instruction an EL0
  context executes is the site's, and that block is disassembled from the
  section's own grid and pinned instruction for instruction - and the rest of
  the image is executable and unscanned exactly as section 10 says of the
  terminal image. Section 6 states the boundary for all three images;
- the image's SHA-256 is the reviewed value for that row, compared before the
  boot. The digest is identity, not classification: it refuses any rebuilt
  image until a human re-pins it, so an incidental `Location` move and a
  semantic edit arrive the same way. What separates them is the artifact diff
  above - seven bytes, all in `.rodata`, none in the executable section - plus
  the mutation rows, which patch bypassed copies and are refused by the
  structural checks before any digest is consulted.

As in section 10, the list above is not the evidence that each check is
load-bearing: the mutation table below is, and a check no listed mutation
exercises is defensive, not demonstrated. The `DAIFClr` immediate rule has no
blind spot from a register form, because the architecture defines no register
form of `DAIFClr`: the immediate is the only way the instruction can be
written.

**Mutation evidence.** `vector_gate_smoke.py --mutations`, which `check.sh`
runs, shows the gate refusing eight oracle, six artifact and five word defects
for their stated reasons, plus one declaration defect on every build and three
more on each of the six lower-EL builds. The oracle and artifact rows run once
per scenario, so each of the fourteen builds contributes them:

| Planted defect | Refused as |
| --- | --- |
| `spsel=0` on the boot line | settled serial line 1 |
| `ctlr=` changed to the other group's value on the action line | settled serial line 2 |
| the action line's row name changed | settled serial line 2 |
| the banner's `kind` | settled serial line 3 |
| the banner's `spsr` (low bit flipped) | settled serial line 3 |
| the banner's `elr` moved by 4 | settled serial line 3 |
| the banner's `intid` | settled serial line 3 |
| one extra line with the boot line's text after the four | unexpected complete line |
| this row's slot patched to forward the next kind | `slot ` |
| the unused `+0x780` lower-AArch32 SError slot patched to forward the next kind | `slot lower_a32_serror` |
| the `+0x280` slot's branch retargeted at the recoverable handler | does not branch to the fail-stop |
| the prologue's last instruction becomes `msr DAIFClr, #0x4` | prologue instruction |
| a `nop` in the site block - the first padding word where there is one, the site's own branch on the four lower-EL interrupt rows with none | `non-padding instruction`, or `the site instruction` on those four |
| the gate acknowledges with `IAR0` instead of `IAR1` | gate capture instruction 5 |
| the row's declared `SPSR_EL1` moved by one bit (`spsr ^ 0x100`), lower-EL rows only | the derivation names the moved literal, `mov x1, #…` |
| the row's declared `SPSR_EL1` naming a non-EL0 mode (`spsr ^ 4`), lower-EL rows only | `not EL0` |
| the row's declared `SPSR_EL1` naming the other instruction set (`spsr ^ 0x10`), lower-EL rows only | `site is AArch64`, or `site is AArch32` |
| a row declaring the other site shape than its own site has | `whose ELR_EL1 offset is …`, naming the offset that shape delivers |
| `ldadd`, `ldxr` or `ld64b` planted in one of this image's literal-pool words | `decodes as atomic RMW` |
| `0xdeadbeef` planted in a literal-pool word no instruction names | `no instruction names it` |
| `b` planted in the image's own non-instruction words | `a non-instruction word` |

The last five rows are the shared scan on this image's copy of the literal pool,
which is why the count is five rather than the terminal image's ten (five of
which were the same rows, counted again). The oracle rows perturb the expected
lines in process, which is how an exact comparison is shown to be exact; the
artifact and word rows patch a copy of the built image and re-run the static
audit. None is booted, and none says what QEMU would do with a patched image.

The declaration rows are in process for a different reason: the checks they
exercise compare the row's declaration with what its own prologue encodes, so
no patch to the built image can reach them - a patched image still carries the
declaration it was built from. Each row re-runs `check_image` on the pristine
image with the declaration moved and requires the derivation's own message.
That is what makes them load-bearing rather than asserted: reverting either
derivation makes its row fail. With the `movz` derivation removed the moved
word is accepted; with the offset derivation removed the row is still refused,
but by the site-block rule that a `svc-loop` site begins with `svc #0`, not by
the offset that shape delivers, and the harness reports the wrong reason.
The two mode rows are load-bearing in the same sense: with the mode-field
rule disabled both moved words are still refused, but by the `movz`
derivation, and the harness reports the wrong reason - which is the wrong
answer for a row that exists to exercise the mode rule. So each of the four
declaration rows names a defect no other check refuses for that reason.

**Interpretation notes.**

- The interrupt is made pending by software, not by the timer. A real `CNTP`
  expiry is the same event at the same INTID, so the row does not depend on
  programming a timer; it also has no timing component worth gating: the
  self-loop makes the two possible take points agree on `ELR_EL1`, and at EL0
  the loop is the only instruction that context ever executes, so the two
  points agree there for the same reason. That the two points agree is an
  argument from the prologue's shape, not from an architectural guarantee that
  QEMU takes a pending interrupt at either one. The sync row has no take point
  to argue about: its `svc` is the exception and its `PSTATE` masks the armed
  class at EL1 and at EL0, so the armed source stays pending by construction of
  the word the row wrote.
- **The SPSR pin, and what the lower-EL rows had to declare.** The equality
  pins the whole 64-bit word. On the current-EL rows the D and A bits are 1
  because `_start` masks all four classes and the row clears exactly the one it
  needs: they are a readback of this image's own prologue, not evidence that
  exception entry preserves D and A from an arbitrary interrupted context. The
  convention this slice settles for the rows that follow is to pin the word and
  declare where each group of bits comes from, rather than mask D/A out -
  masking would let a change in those bits pass unnoticed. That is the decision
  rather than a preference: the portable alternative - the same three rows with
  D and A clear (`0x0c0`, `0x040`, `0x080`), which would still pin `M`, the one
  unmasked class and NZCV - was considered and rejected, because the bits whose
  EL0 semantics are a model pin are exactly the bits it would stop checking,
  and a model that changed one would pass silently. A stated fail-closed pin is
  worth more than portability that hides a difference. The six lower-EL rows
  are the first that had to meet it: each says what its own `eret` wrote,
  and the audit derives that declaration from the row's `mov` instead of
  trusting the table. The AArch64 rows' D and A and the AArch32 rows' E and A
  are exactly what the written word carried, so their equality pins the write
  and the model's readback, not an architectural transfer; on the AArch32 rows
  it also pins that the entry reads a word with `nRW` set as an AArch32
  context, which is the one place the two instruction sets' accounts of the
  same bits differ.
- Only one class is ever unmasked, by the one `DAIFClr` or by the `PSTATE` a
  lower-EL row's `eret` loads. The other class stays masked in the SPSR's bits,
  so a row cannot be entered by the wrong class without changing the SPSR, and
  `kind` would change with it. The independent review measured that: patching
  only the lower-EL AArch64 IRQ row's `movz` literal to `0x344` - the current-EL
  `SP_EL0` IRQ row's word, whose `M` field is EL1t rather than EL0t - and
  booting a digest-bypassed copy moved the delivery from `+0x480` to `+0x080`,
  and the banner was `FAIL kind=1 want=9 spsr=0x344 … intid=30 want=30`. The
  mode field of that one word decides which vector group runs, and the `kind`
  equality is what refuses the moved row. That is one boot outside the gate,
  quoted from the review, not a mutation row and not a digest change.
- Three more measurements, each on a digest-bypassed AArch32 build, one boot
  each and all outside the gate:
  - `0x3d0` (`E` set) is the word these rows carried before this correction,
    run as built: the same `+0x600` slot, `kind=12`, `spsr=0x3d0` and `elr`
    four past the site. It reads back as written, so bit 9 is a copied field of
    the context the `eret` installed, not a bit the entry computes, and either
    value of it is what the model was handed.
  - `0x3c0` (the mode field clear, `E` set) is a copy whose literal was moved:
    the `+0x400` slot, `kind=8`, `spsr=0x3c0`. The mode field alone moves the
    exception into the AArch64 half of the table, where the same bytes are an
    undefined A64 encoding (`<unknown>`) rather than an `svc`. The audit's
    mode rule is what refuses such a word before a boot.
  - `0x1f0` (`T` set, literal moved) is the T32 case above: the same `+0x600`
    slot, `kind=12`, `spsr=0x1f0`, `elr` two past the site. Each of the three
    is one boot outside the gate, quoted here as measurement, not a mutation
    row and not a digest change.
- The in-gate rows show the mode field from the other side. `0x150` and
  `0x190` differ only in which of `I` and `F` is clear, and the pending PPI is
  taken at `+0x680` as `kind=13` or at `+0x700` as `kind=14`: the `PSTATE` the
  row's `eret` wrote decides which class arrives, and `kind` is what says it
  did.
- The gate never deactivates the interrupt, and the machine powers off, so the
  row says nothing about returning from an interrupt, nesting, or a second
  interrupt arriving while one is active.
- `EOImode` is 0 and nothing writes `EOIR`, because the only path writes no
  controller state after the acknowledge. That is a property of this image, not
  a recommended interrupt path.

**Limits.**

- Ten rows here, not sixteen. With section 10's `+0x000` and the clean
  image's recoverable `+0x200`, twelve slots have been entered; the four that
  have not are the SError rows (`+0x180`, `+0x380`, `+0x580`, `+0x780`),
  which are unprovokable on this pin: `ID_AA64PFR1_EL1.RAS` reads 0, there is
  no EL2 or EL3 and no asynchronous-abort source, and QEMU refuses an NMI
  injection on this machine. An undecodable physical address load with the
  MMU off raises a synchronous external abort instead (`ESR_EL1` EC `0x25`),
  which reaches
  `+0x200` and is terminal.
- The values are the pinned QEMU model's on one boot each, not silicon: the
  acknowledge readback, `SPSR_EL1`'s D and A bits (the AArch32 rows' `E` and
  `A`), the EL0 `eret` loading `PSTATE` from `SPSR_EL1`, the entry's
  conservation of those bits, the
  AArch32 `eret` loading an AArch32 `PSTATE` and the entry selecting the
  AArch32 slot group from its `nRW` bit, both preferred return addresses (`svc`
  plus four in A64 and A32 alike), the priority arbitration that picks SGI 5
  over PPI 30, and the take point all come from QEMU 11.1.4 TCG on
  cortex-a72. The gate pins what the model showed.
- Nothing is compiled as a general interrupt handler. Ten slots reach the
  terminal path, six of them from EL0, and the image has no interrupt entry,
  no dispatcher, no EL0 return path and no re-entry claim; the row stays
  `M2B-FRAME-POOL`,
  `specified_unverified`, and no interrupt is licensed in an image that manages
  the pool.

## 12. References

- [`m2b-platform.md`](m2b-platform.md) sections 3 and 4 — the contract this
  slice implements.
- [`m3-el0-probe.md`](m3-el0-probe.md) — the regime, vectors and MMU-enable
  sequence this image reuses.
- [`../crates/memory-plan`](../crates/memory-plan) — the pure geometry planner
  that owns the bank, pool and arena extents quoted here.
- [`verification.md`](verification.md) — how the inventory, trusted code and
  obligations fit together.
- ARM Architecture Reference Manual for A-profile, ARMv8-A: VMSA translation,
  barriers and TLB maintenance.
