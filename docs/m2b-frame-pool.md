# M2b frame-pool scratch provider

This document is the normative text for the first executable slice of the M2b
scratch provider: a host-tested frame lifecycle core (`crates/frame-pool`) and a
separate opt-in AArch64 image (`kernel/m2b-frame-probe`) that performs the real
page-table stores for the same decisions and runs the exact A/B discriminator of
[`m2b-platform.md`](m2b-platform.md#4-exact-ab-discriminator-and-claim-boundary)
section 4. It is what `bash crates/frame-pool/check.sh` checks and the scope the
verification inventory records as `M2B-FRAME-POOL`, status
`specified_unverified`.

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

It does **not** claim, and must not be read as claiming:

- any proof. Every table value, instruction, barrier, store and register access
  is reviewed code; the inventory row is `specified_unverified`;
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
- `SCTLR_EL1`: M, C, I and WXN set; A, SA, SA0, EE and E0E clear.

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
`Quarantined` (terminal). The window is `reservation`/`leaf`/`pass`, so a scrub
holds the window through a pass rather than a grant.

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
  ignored (the one stated relaxation), and the whole image contains no atomic
  RMW from the three families the scan enumerates: an exclusive-monitor
  load/store (single or pair form, byte or halfword), an ARMv8.1 LSE atomic
  memory instruction (including the byte and halfword forms of LD*, ST*, SWP
  and CAS), and an ARMv8.7 FEAT_LS64 single-copy-atomic 64-byte access
  (`ld64b`, `st64b`, `st64bv`, `st64bv0`). FEAT_LS64 is the newest family on
  that list, and the list is closed: an atomic instruction from a later
  extension would pass the scan until it is added here;
- the image's SHA-256 is exactly the reviewed artefact
  `70deffeeecd0c3fcb712d56151cbabac3c27058e9d48dd65e2873054cf652666`, and the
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
  `__m2bf_spx_sync_handler`;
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

Known limit of the atomic scan, stated rather than closed: it matches the
*disassembled text*. A word the objdump renders as `.word` is therefore
not matched as an instruction, and the image has five such words at
`0x4008_0050`..`0x4008_0060` (values `0x400a_4000`, `0`, `0x4008_c000`, `0`,
`0x4008_c000` — the image's own linker constants, none of them an atomic
encoding). A planted atomic word in that literal-pool slot would pass the scan.
Closing it means decoding `.word` data too, which this slice does not do.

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
| Host tests | 25, including the A/B discriminator witness, the quarantined-frame refusals and the full-page scrub |
| Image check | the enforced SHA-256 of the reviewed artefact, checked before boot; exactly four PT_LOADs (count, no duplicate address), symbols including the record and probe symbols, NOBITS tables and record, marker, leaf instruction texts and encodings, all sixteen vector slots and their bodies, the 75-instruction linked handler sequence, no exclusive-monitor, LSE atomic or FEAT_LS64 single-copy-atomic instruction |
| Object audit | `crates/frame-pool/handler_check.py --mutations`: the scratch `vectors.s` `ET_REL` object, its sections, symbols, relocations and exact 77-instruction handler sequence, plus 12 planted source mutations, each rejected for the stated reason. Twelve edits do not reach every branch: a check no listed mutation exercises is defensive, not demonstrated |
| Boot evidence | one pinned boot, exactly the seventeen complete lines above once each (fifteen A/B, then two negative-phase carrying the observed `elr=`/`spsr=`), clean PSCI off |
| Trusted | the assembly text and its Rust ABI interaction, the recoverable handler and its pinned record, the `unsafe` table/leaf/register accesses in `image.rs`, the linker script and build flags, the host model's rules, and QEMU 11.1.4's TCG model of stage-1 translation, barriers, TLB invalidation and the PL011 |
| Open | table construction as a whole, the live window's translation and ordering, and the model-to-image refinement are unproved (`PO-M2BF-*`); a fault raised by the handler's own frame subtraction or capture stores is observed only (section 8), never gated |

Negative evidence, owner-produced and not part of `check.sh`; each row is a
patched copy of this image or its source, run once against the same runner.

**Provenance:** every row below predates the enforced image digest. Rows that
fail inside `check_image` - the image-patched ones - still reproduce, because
that check runs before the digest comparison. The three source-change rows and
the accepted literal-pool row cannot be reproduced through `run_once` any
more: they need a different image to boot, and the digest comparison now
refuses one before QEMU starts. Read them as history of the pre-pin runner,
not as rows any command today will produce.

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
| `ldadd x1, x2, [x3]` (`f8210062`) planted in the literal-pool word at `0x4008_0050` | **accepted**: the same word is rejected at `0x4008_219c`, so this row records the known limit of section 6, not a defence |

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

## 10. References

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
