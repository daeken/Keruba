# M2b frame-pool scratch provider

This document is the normative text for the first executable slice of the M2b
scratch provider: a host-tested frame lifecycle core (`crates/frame-pool`) and a
separate opt-in AArch64 image (`kernel/m2b-frame-probe`) that performs the real
page-table stores for the same decisions and runs the exact A/B discriminator of
[`m2b-platform.md`](m2b-platform.md#4-exact-ab-discriminator-and-claim-boundary)
section 4. A second, separately built image of the same package executes one of
the fifteen terminal vector slots and stops at the banner (section 10). Both
images are what `bash crates/frame-pool/check.sh` checks and the scope the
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

The second bin of the same package (section 10) is a separate image with a
separate gate (`terminal_smoke.py`): it executes one of the fifteen terminal
vector slots and stops at the banner. It shares `vectors.s` with the image above
and nothing else, and it is not part of the seventeen-line sequence described
here.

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
- more than one terminal vector slot: section 10 executes `+0x000` only, of
  the fifteen terminal slots, and says nothing about the other fourteen even
  though each is the same two-instruction shape;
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
| Host tests | 25, including the A/B discriminator witness, the quarantined-frame refusals and the full-page scrub |
| Image check | the enforced SHA-256 of the reviewed artefact, checked before boot; exactly four PT_LOADs (count, no duplicate address), symbols including the record and probe symbols, the `.m2bf_rx` `(PROGBITS, 0x4008_0000, 0x8000)` tuple through the section table, NOBITS tables and record, marker, leaf instruction texts and encodings, all sixteen vector slots and their bodies, the 75-instruction linked handler sequence, and no exclusive-monitor, LSE atomic or FEAT_LS64 single-copy-atomic instruction over every 4-byte unit of the pinned executable section (8192 units: 7188 instructions and 1004 `.word`s decoded back to instructions), with no `.word` in the vector table, every undecodable `.word` named by an instruction of the section, every direct branch required to land on an instruction, and a rendered unit outside the section refused rather than dropped |
| Object audit | `crates/frame-pool/handler_check.py --mutations`: the scratch `vectors.s` `ET_REL` object, its sections, symbols, relocations and exact 77-instruction handler sequence, plus 12 planted source mutations, each rejected for the stated reason. Twelve edits do not reach every branch: a check no listed mutation exercises is defensive, not demonstrated |
| Boot evidence | one pinned boot, exactly the seventeen complete lines above once each (fifteen A/B, then two negative-phase carrying the observed `elr=`/`spsr=`), clean PSCI off |
| Terminal-slot image | the second bin (`--features panic-image`) built into its own target directory, with its own linker script and enforced SHA-256, checked before boot: three PT_LOADs, no tables arena, the sixteen slot bodies and the linked recoverable handler re-checked on its own copy, the seven probe instructions, the same pinned-section atomic-RMW scan on its own linked copy (`.m2bfp_rx` at `0x4008_0000`, `0x8000` bytes, 8192 units, decoded words and the `<unknown>` naming rule included); boot evidence is exactly the four complete lines of section 10 once each (boot, `SP_EL0` switch, banner with `kind=0 esr=0x5600_0000 elr=__m2bf_sp0_svc+4 spsr=0x3c4`, the location line) and a clean PSCI off |
| Terminal-slot rejections | `terminal_smoke.py --mutations` (run by `check.sh`): six oracle and ten image defects, each refused for the stated reason |
| Executable-section rejections | `frame_smoke.py --mutations` (run by `check.sh`): the three atomic encodings, one undecodable word and one direct branch below, each planted in the clean image's own non-instruction words and refused for the stated reason; the same five rows run against the panic image |
| Trusted | the assembly text and its Rust ABI interaction (both images' probes), the recoverable handler and its pinned record, the terminal path each bin supplies for `m2bf_unexpected`, the `unsafe` table/leaf/register accesses in `image.rs` and `panic_image.rs`, both linker scripts and the per-bin build flags, the host model's rules, the pinned `llvm-objdump`'s rendering and `llvm-objcopy`'s decode of the `.word` units (what the scan reads is that disassembler's text of those bytes, including its printing of a literal load's target as the address the `<unknown>` naming rule matches), and QEMU 11.1.4's TCG model of stage-1 translation, barriers, TLB invalidation, the vector entries and the PL011 |
| Open | table construction as a whole, the live window's translation and ordering, and the model-to-image refinement are unproved (`PO-M2BF-*`); a fault raised by the handler's own frame subtraction or capture stores is observed only (section 8), never gated; the terminal-slot image proves one route to the banner, not a terminal-slot mechanism, and the other fourteen terminal slots are pinned but unexecuted (section 10) |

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

1. Checks the state the M1 boot contract hands over: EL1h with `SP_EL1`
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
  pin is a full 32-bit equality, so every other named `PSTATE` field (`SSBS`,
  `DIT`, `TCO`, `BTYPE`, `PAN`, `UAO`) must read zero too - true on cortex-a72,
  where all six are RES0. This image writes none of them and never writes
  `SCTLR_EL1`, so a nonzero value there is the handover's or an entry effect's,
  not the image's; a machine whose value differs prints a different `spsr` and
  is refused, which is the point of pinning the pinned model's exact line. An
  implementing model is not by itself such a machine - implementing a field
  does not set it. `PAN` is the one an entry can set without anyone editing
  this image: taking an exception to EL1 with `SCTLR_EL1.SPAN` zero sets
  `PSTATE.PAN`, and such a machine would print `spsr=0x4003c4` and be refused.
  Whether `SPAN` is zero belongs to the handover, not to the image, and the
  image is also not guaranteed a handover that clears it. cortex-a72 implements
  neither the field nor the choice, so nothing in this slice exercises either
  branch: both sentences are expectations from the architecture, not
  observations.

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

- one slot, not fifteen. The other fourteen terminal slots remain pinned
  instructions that nothing executes; nothing here says a `+0x080`, `+0x400`
  or `+0x600` entry would behave the same, even though each is the same two
  instructions;
- the exception is one `svc` with a known immediate from a known mode. There is
  no IRQ, FIQ or SError, no lower-EL entry, no nested exception, and no
  exception raised by the terminal path itself;
- the MMU is off, so nothing here says anything about a vector entry or a
  banner access through a regime (above);
- it is one boot on the pinned QEMU, not silicon, and nothing is proved. The
  row stays `M2B-FRAME-POOL`, `specified_unverified`.

## 11. References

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
