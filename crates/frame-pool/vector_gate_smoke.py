#!/usr/bin/env python3
"""Audit and boot each M2b vector-gate image once.

`docs/m2b-frame-pool.md` section 11 is the normative text; this script is the
gate. It is the third part of the M2b frame-pool evidence and it shares nothing
with the other two images' oracles beyond the reviewed helper functions:

    python3 vector_gate_smoke.py               # build, audit, boot, compare
    python3 vector_gate_smoke.py --mutations   # ... plus rejection evidence
    python3 vector_gate_smoke.py --run         # interactive boot, no gate

What it gates
-------------
Fourteen builds of `kernel/m2b-frame-probe`'s third bin (`--features
vector-gate,<scenario>`, bin `m2b-vector-gate-probe`), each into its own target
directory. Every build and every harness detail is in `SCENARIOS` below: ten
rows - the four current-EL slots `+0x080`, `+0x100`, `+0x280` and `+0x300`; the
three lower-EL AArch64 slots `+0x400` (synchronous, taken by an `svc`),
`+0x480` (IRQ) and `+0x500` (FIQ); and the three lower-EL AArch32 slots
`+0x600` (synchronous), `+0x680` (IRQ) and `+0x700` (FIQ) - and four self-tests
that give the gate one wrong expectation each - kind, SPSR, ELR and INTID - so
every compared field must print its own FAIL line instead of `ok`.

Each image disables the MMU (the panic image's three-LOAD envelope), installs
the same sixteen-slot vector table, arms exactly one GICv3 group and PPI 30,
makes it pending by software, and enters one scenario prologue. A current-EL
row clears NZCV, unmasks one DAIF bit and self-loops at an exported site label.
A lower-EL row clears NZCV, writes `SPSR_EL1` and `ELR_EL1` itself and `eret`s
to EL0, so the PSTATE the exception entry saves is the word that row wrote and
the site is the instruction EL0 then executes - the `svc` for the sync rows, the
interrupt loop for the IRQ and FIQ rows. The AArch32 rows write a word with
`nRW` set, so the target context is AArch32 User mode and the site's words are
raw A32 encodings rather than A64 instructions. The terminal body then calls the gate:
one pinned assembly block reads `SPSR_EL1`, `ELR_EL1` and one
`ICC_IAR{0,1}_EL1` acknowledge, and the banner line is `ok` only when the slot
kind, SPSR, ELR and acknowledged INTID all match the row.

Statically, before anything boots:

* exactly three PT_LOADs at the pinned addresses and sizes, no duplicate
  virtual address, the record `SHT_NOBITS` at 0x4009_3000 of size 0x120, the
  stack a 64 KiB NOBITS window, and no tables arena at all;
* this image's common marker and exactly its own row marker; the other rows'
  markers, the clean image's marker, the terminal image's marker and another
  milestone's marker are all forbidden, so a build cannot stand in for another
  row or another probe;
* `_start`, `__image_start`, `__image_end`, the stack symbols, both record
  symbols, all sixteen vector slot labels and all sixteen slot bodies through
  `frame_smoke.vector_slot_errors`, all at their contractual addresses;
* the linked recoverable handler and `__m2bf_probe_read` through the shared
  reviewed checks, so the fragments compiled here from the same sources stay
  pinned;
* the scenario prologue instruction for instruction: the preamble (five
  `SP_EL0`, three `SP_ELx` or the eight lower-EL instructions) and the site's
  own instructions - the self-branch alone for a loop site, or `svc #0` and
  then the self-branch for a sync row - with every A64 branch checked as a
  relation to `__m2bv_site`, not an address, and the AArch32 sites compared by
  encoding only (the pinned disassembler decodes the section as AArch64, so
  its text for an A32 word is not a statement about that word), followed by
  the zero-fill alignment words past them, at most the three a 16-byte
  function boundary can need, every one of them `udf #0x0`. Those words are compared as the site
  block's own disassembly entries, not through
  `frame_smoke.instruction_sequence`, which drops `nop`: a `nop` is not padding
  and the filtered sequence would lose it, so the raw comparison is what makes
  the rule able to refuse one. As built each `SP_ELx` row has one padding word,
  each `SP_EL0` row three and the sync row three, while the two lower-EL loop
  rows have none because the next function starts at `__m2bv_site + 4`: their
  site block is exactly the branch, and the mutation rows plant the defect each
  shape can carry. The count is not a separate rule because each build's
  digest pins its bytes. `-d` renders a zero run as `...`, so the site block is
  re-read with `-z`, which renders each word; the rule would otherwise pass
  vacuously on any run length;
* the row's own declaration. A lower-EL row says what its `eret` wrote: the
  `SPSR_EL1` the gate pins must be the immediate the prologue's `mov` loads
  (the checker derives that instruction's encoding and operand from
  `scenario.spsr`), and the `ELR_EL1` offset the gate pins must follow from the
  site's shape - zero for a loop site, four for the SVC preferred return
  address, in A64 and A32 state alike - while the `adr` must reach
  `__m2bv_site`. On a lower-EL row - the only rows whose own `eret` installs
  the word, so the only rows with a mode to check - the word's mode field must
  agree with the site's machine: `M[3:0] = 0` (EL0), with `nRW` (`M[4]`) set
  exactly on an A32 site.
  Neither value is typed a second time in the checker, so a row cannot write
  one word into `SPSR_EL1` and gate another. Each of those three rules is
  exercised by in-process declaration mutation rows (the declaration moves,
  the image does not), because no patch to a built image can reach a
  declaration;
* `__m2bv_gate_capture` as exactly the ten pinned instructions, with the two
  internal branch displacements checked as offsets from the symbol. That pin
  is what proves the gate reads SPSR_EL1 and ELR_EL1, acknowledges exactly one
  IAR, and never reads ESR_EL1 or FAR_EL1 (the architecture leaves ESR_EL1
  UNKNOWN for IRQ and FIQ, so no syndrome is defined for them, and the gate
  does not read it at all);
* exactly one `msr DAIFClr` in the whole executable section, carrying this
  scenario's immediate, or none at all for a lower-EL row, whose own `eret`
  loads the PSTATE it wrote; and the only `msr DAIFSet` is the `DAIFSet, #0xf`
  at `_start`: the image masks once on entry, then unmasks one exception
  class, once;
* no atomic RMW from the three closed families in any 4-byte unit of its own
  executable section, every decoded `.word` accounted for, every branch on an
  instruction (the shared scan, pinned to `.m2bfp_rx` at 0x4008_0000);
* the image's SHA-256 is the reviewed value for that row, checked before boot.

On the serial side the oracle is exact: boot line, action line, banner,
location line, once each, nothing else, on a settled log, and a clean PSCI
off. `elr=` is a relation to `__m2bv_site`, built from the symbol, so placement
does not rebaseline the oracle. For a self-test the banner must be the `FAIL`
line naming the one mismatched field; for a row it must be `ok` - the same
comparison refuses both wrong answers.

Exit codes
----------
  0  every scenario produced its exact lines in order and powered off cleanly
  1  a check failed (image check, wrong or missing line, build, mutation)
  2  the boot timed out waiting for its lines
  3  the environment is unusable (no QEMU, other QEMU version, pinned machine)
  4  this script was called wrongly
"""

from __future__ import annotations

import argparse
import copy
import math
import os
import re
import shlex
import struct
import subprocess
import sys
import time

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(REPO, "scripts"))
sys.path.insert(0, HERE)
import rust_tools  # noqa: E402  (the shared compiler/tool choice lives here)
import smoke  # noqa: E402  (the shared QEMU/ELF helpers live here)
import frame_smoke as clean  # noqa: E402  (the clean image's reviewed checks)

# --- Pinned probe profile (must match docs/m2b-frame-pool.md section 11) -----
QEMU_VERSION = clean.QEMU_VERSION
MACHINE = clean.MACHINE
CPU = clean.CPU
SMP = clean.SMP
RAM_MIB = clean.RAM_MIB

TARGET_TRIPLE = clean.TARGET_TRIPLE
PACKAGE = clean.PACKAGE
FEATURE = "vector-gate"
BIN = "m2b-vector-gate-probe"
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", BIN)
# Each scenario builds into its own cargo target directory under this root, so
# none of the fourteen builds can stand in for another.
DEFAULT_BUILD_ROOT = os.path.join(REPO, "target", "m2b-vector-gate", "build")

# The three-LOAD envelope `linker-panic.ld` asserts; the same numbers as the
# terminal image's, with this image's own executable section name.
IMAGE_BASE = 0x4008_0000
TEXT_END = 0x4008_8000
EXEC_SECTION = (".m2bfp_rx", IMAGE_BASE, TEXT_END - IMAGE_BASE)
VECTORS_ADDR = 0x4008_1000
RO_BASE = 0x4008_8000
RW_LO = 0x4008_C000
STACK_LO = 0x4009_4000
IMAGE_END = 0x400A_4000
RECORD_ADDR = 0x4009_3000
RECORD_BYTES = 0x120
RECORD_END = RECORD_ADDR + RECORD_BYTES

VECTOR_SLOTS = clean.VECTOR_SLOTS

# Build markers in .rodata. The common marker binds the booted file to this
# probe; the single row marker binds it to one scenario, and requiring every
# other row's marker to be absent is what keeps the fourteen runs' evidence apart.
PROBE_MARKER = b"M2b frame-pool current-EL vector gate probe"
TERMINAL_MARKER = b"M2b frame-pool terminal-slot panic probe"
ROW_MARKERS = {
    "sp0-irq": b"M2b vector gate row sp0-irq",
    "sp0-fiq": b"M2b vector gate row sp0-fiq",
    "spx-irq": b"M2b vector gate row spx-irq",
    "spx-fiq": b"M2b vector gate row spx-fiq",
    "fail-kind": b"M2b vector gate row fail-kind",
    "lower-a64-sync": b"M2b vector gate row lower-a64-sync",
    "lower-a64-irq": b"M2b vector gate row lower-a64-irq",
    "lower-a64-fiq": b"M2b vector gate row lower-a64-fiq",
    "lower-a32-sync": b"M2b vector gate row lower-a32-sync",
    "lower-a32-irq": b"M2b vector gate row lower-a32-irq",
    "lower-a32-fiq": b"M2b vector gate row lower-a32-fiq",
    "fail-intid": b"M2b vector gate row fail-intid",
    "fail-spsr": b"M2b vector gate row fail-spsr",
    "fail-elr": b"M2b vector gate row fail-elr",
}
FOREIGN_MARKERS = (clean.PROBE_MARKER, TERMINAL_MARKER, *clean.FOREIGN_MARKERS)

PREFIX = "M2B VECTOR GATE: "
BOOT_LINE = PREFIX + "boot ok, el=1 spsel=1 daif_masked=yes aff0=0 mmu_off=yes"
BANNER = "\u00a1AY KERUBA! "

# The location line the panic formatter appends. Only the file is pinned: the
# line and column move with any edit above the `panic!` in `vector_image.rs`.
LOCATION_RE = re.compile(
    r"^  at kernel/m2b-frame-probe/src/vector_image\.rs:[0-9]+:[0-9]+$")
LOCATION_SAMPLE = "  at kernel/m2b-frame-probe/src/vector_image.rs:1:1"

# `__m2bv_probe`, as the linked image must contain it: the preamble, then the
# self-branch at the site label. The branch operand carries the linkage address,
# so `prologue_errors` checks it as a relation to `__m2bv_site`.
SP0_IRQ_PROLOGUE = (
    ("d5184100", "msr SP_EL0, x0"),
    ("d51b421f", "msr NZCV, xzr"),
    ("d5033fdf", "isb"),
    ("d50040bf", "msr SPSel, #0x0"),
    ("d50342ff", "msr DAIFClr, #0x2"),
)
SP0_FIQ_PROLOGUE = (
    ("d5184100", "msr SP_EL0, x0"),
    ("d51b421f", "msr NZCV, xzr"),
    ("d5033fdf", "isb"),
    ("d50040bf", "msr SPSel, #0x0"),
    ("d50341ff", "msr DAIFClr, #0x1"),
)
SPX_IRQ_PROLOGUE = (
    ("d51b421f", "msr NZCV, xzr"),
    ("d5033fdf", "isb"),
    ("d50342ff", "msr DAIFClr, #0x2"),
)
SPX_FIQ_PROLOGUE = (
    ("d51b421f", "msr NZCV, xzr"),
    ("d5033fdf", "isb"),
    ("d50341ff", "msr DAIFClr, #0x1"),
)

# The six lower-EL rows share one preamble shape and differ only in the
# `SPSR_EL1` literal their `mov` loads: the row's own declaration of what its
# `eret` will write. Two entries are therefore derived, not typed - `MOV_SPSR`
# from `scenario.spsr` and `ADR_SITE` from the `__m2bv_site` symbol - so the
# checker cannot agree with a source that wrote one word and gated another.
# The `mov` is how `llvm-objdump` renders the `movz` the assembler emits; the
# `adr` encoding is the fixed displacement this shape produces and its target
# is checked as a relation.
MOV_SPSR = "mov x1, the row's spsr"
ADR_SITE = "adr x2, __m2bv_site"
LOWER_EL_PROLOGUE = (
    ("d5184100", "msr SP_EL0, x0"),
    ("d51b421f", "msr NZCV, xzr"),
    (MOV_SPSR, None),
    ("d5184001", "msr SPSR_EL1, x1"),
    (ADR_SITE, None),
    ("d5184022", "msr ELR_EL1, x2"),
    ("d5033fdf", "isb"),
    ("d69f03e0", "eret"),
)

# The ELR_EL1 offset each site shape delivers. An `svc` is a synchronous
# exception whose preferred return address is the following instruction, and an
# A32 instruction is four bytes too, so both sync shapes deliver four; the
# interrupt rows' site is the loop their EL0 context is executing, so the saved
# ELR is that instruction itself. The `a32-*` kinds differ from the A64 ones
# only in that their site words are raw A32 encodings, which the audit compares
# as encodings rather than as A64 instructions.
SITE_KINDS = {
    "loop": 0,
    "svc-loop": 4,
    "a32-loop": 0,
    "a32-svc-loop": 4,
}

# The AArch32 site words, by shape: the leading `svc #0` word (None where the
# site has none) and the `b .` word. An A32 `svc #0` is 0xef000000 and an A32
# `b .` is 0xeafffffe; both are pinned as values because the pinned
# disassembler decodes the section as AArch64 and cannot name them.
A32_SVC = "ef000000"
A32_LOOP = "eafffffe"
A32_SITE_SHAPES = {
    "a32-svc-loop": (A32_SVC, A32_LOOP),
    "a32-loop": (None, A32_LOOP),
}

# `__m2bv_gate_capture` as the linked image must contain it. Entries are
# `(encoding, text)`; a text of `None` marks an internal branch whose operands
# carry a linkage address, and the tuple then names the displacement from the
# symbol instead.
GATE_CAPTURE = (
    ("d5384002", "mrs x2, SPSR_EL1", None),
    ("f9000022", "str x2, [x1]", None),
    ("d5384022", "mrs x2, ELR_EL1", None),
    ("f9000422", "str x2, [x1, #0x8]", None),
    ("b5000060", None, 0x1C),
    ("d538cc00", "mrs x0, ICC_IAR1_EL1", None),
    ("14000002", None, 0x20),
    ("d538c800", "mrs x0, ICC_IAR0_EL1", None),
    ("f9000820", "str x0, [x1, #0x10]", None),
    ("d65f03c0", "ret", None),
)

EXIT_OK, EXIT_FAIL, EXIT_TIMEOUT, EXIT_ENV = 0, 1, 2, 3
EXIT_USAGE = 4


class Scenario:
    """One build's whole expectation set.

    `armed_*`/`spsr`/`elr_bias` describe what the pinned machine delivers
    (`elr_bias` is the offset from `__m2bv_site` that the exception entry
    saves, and `check_image` refuses one that is not the offset `site_kind`
    says that shape delivers); the `*_expected` fields are what the gate is
    told to expect, derived from those by the biases rather than typed again.
    `elr_want_bias` is the one want that is not derived: the wrong-ELR
    self-test names an offset the machine does not deliver. Everything else
    differs only in the four self-tests, which is the point of those builds.

    `unmask` is the immediate of the row's one `msr DAIFClr`, or None for a
    lower-EL row, which carries its mask in the `SPSR_EL1` its own `eret`
    loads. `spsel0` records which stack the current-EL prologue selects and is
    None for a lower-EL row.
    """

    def __init__(self, name, feature, row, slot_offset, group, unmask,
                 kind, spsr, intid, ctlr, prologue, digest, spsel0=None,
                 sgi=None, armed_kind=None, armed_intid=None, spsr_bias=0,
                 elr_bias=0, site_kind="loop", elr_want_bias=None):
        self.name = name
        self.feature = feature
        self.row = row
        self.slot_offset = slot_offset
        self.group = group
        self.spsel0 = spsel0
        self.unmask = unmask
        self.kind_expected = kind
        self.spsr = spsr
        self.intid_expected = intid
        self.ctlr = ctlr
        self.prologue = prologue
        self.digest = digest
        self.sgi = sgi
        self.armed_kind = kind if armed_kind is None else armed_kind
        self.armed_intid = intid if armed_intid is None else armed_intid
        # The wrong-SPSR self-test flips one bit of this row's own word; the
        # want is the row's value xor the bias, so no second literal can drift
        # from the first.
        self.spsr_bias = spsr_bias
        self.spsr_expected = spsr ^ spsr_bias
        # What the machine delivers and what the gate is told to expect; they
        # differ only in the wrong-ELR self-test.
        self.elr_bias = elr_bias
        self.elr_want_bias = elr_bias if elr_want_bias is None else elr_want_bias
        self.site_kind = site_kind

    @property
    def expect_ok(self):
        return (self.armed_kind == self.kind_expected
                and self.spsr_bias == 0
                and self.elr_want_bias == self.elr_bias
                and self.armed_intid == self.intid_expected)

    @property
    def lower_el(self):
        """True when this row's own `eret` installs its declared `SPSR_EL1`.

        That is what `unmask = None` records, and it is the one row class both
        guards key on: `daif_errors` requires a lower-EL row to contain no
        `msr DAIFClr` (its `eret` carries the mask), and `check_image`
        requires its word's mode field to agree with its site's machine. A
        current-EL row has neither - its `SPSR_EL1` is the exception entry's
        save of its own EL1 context.
        """
        return self.unmask is None

    @property
    def features(self):
        return f"{FEATURE},{self.feature}"


# One build = one scenario. The digests are the reviewed artifacts; each is
# checked before its boot, so a compiler or code change that moves one byte of
# one image fails the gate instead of quietly redefining what "the exact lines"
# mean. Update a digest only with review of that row.
SCENARIOS = (
    Scenario(
        name="sp0-irq", feature="row-sp0-irq", row="sp0-irq",
        slot_offset=0x080, group=1, spsel0=True, unmask=2,
        kind=1, spsr=0x344, intid=30, ctlr=0x52, prologue=SP0_IRQ_PROLOGUE,
        digest="eb026f09fdf54766847c91661b1de3a12a35edebdc0000783cc61e3f0dec5919",
    ),
    Scenario(
        name="sp0-fiq", feature="row-sp0-fiq", row="sp0-fiq",
        slot_offset=0x100, group=0, spsel0=True, unmask=1,
        kind=2, spsr=0x384, intid=30, ctlr=0x51, prologue=SP0_FIQ_PROLOGUE,
        digest="7b4da0aa6e96125eb08622f5ae652e2522dfc0bae3d99dd404ffdea828c0a668",
    ),
    Scenario(
        name="spx-irq", feature="row-spx-irq", row="spx-irq",
        slot_offset=0x280, group=1, spsel0=False, unmask=2,
        kind=5, spsr=0x345, intid=30, ctlr=0x52, prologue=SPX_IRQ_PROLOGUE,
        digest="e80bfe184245430057a8299dfca0a109541e888f61a1ff30b073aa6b2f20fdec",
    ),
    Scenario(
        name="spx-fiq", feature="row-spx-fiq", row="spx-fiq",
        slot_offset=0x300, group=0, spsel0=False, unmask=1,
        kind=6, spsr=0x385, intid=30, ctlr=0x51, prologue=SPX_FIQ_PROLOGUE,
        digest="306f3660c1da43c36f2aa7e3e0bf83598d86fc781387481540af9e6d131b5927",
    ),
    # The lower-EL AArch64 rows. The prologue eret's to EL0 with the PSTATE the
    # `mov` literal names, so `spsr` is that literal and the gate compares the
    # word the row's own `eret` wrote. No DAIFClr exists: the mask travels in
    # the SPSR, which is why `unmask` is None. The sync row's `svc` is the only
    # exception it can take - its PSTATE.I is set across all of EL1 and in EL0 -
    # so PPI 30 stays pending until the gate's IAR1 acknowledges it: `intid=30`
    # names that armed source, while `kind=8` names the exception the slot took.
    Scenario(
        name="lower-a64-sync", feature="row-lower-a64-sync", row="lower-a64-sync",
        slot_offset=0x400, group=1, unmask=None,
        kind=8, spsr=0x3c0, intid=30, ctlr=0x52, prologue=LOWER_EL_PROLOGUE,
        digest="cedbe7badf531deebe458b14d857155ffdd16773274c5b0523dd170403a05cb1",
        site_kind="svc-loop", elr_bias=4,
    ),
    Scenario(
        name="lower-a64-irq", feature="row-lower-a64-irq", row="lower-a64-irq",
        slot_offset=0x480, group=1, unmask=None,
        kind=9, spsr=0x340, intid=30, ctlr=0x52, prologue=LOWER_EL_PROLOGUE,
        digest="0c2b52f0d7970aaf21691f7af8f100a5e2d3985c4bdf6dabc12bc703ef02415f",
    ),
    Scenario(
        name="lower-a64-fiq", feature="row-lower-a64-fiq", row="lower-a64-fiq",
        slot_offset=0x500, group=0, unmask=None,
        kind=10, spsr=0x380, intid=30, ctlr=0x51, prologue=LOWER_EL_PROLOGUE,
        digest="19448fb45c865286bfe3a54521029fc749a899df0cd5dec431901b15ff5e4c2a",
    ),
    # The lower-EL AArch32 rows. The same eight-instruction preamble and the
    # same declaration-derived `mov`/`adr`, but the word sets `M[4]` (`nRW`),
    # so the `eret` targets AArch32 User mode and the site's words are raw A32
    # encodings. `spsr` is still exactly the `mov` literal, and it is read in
    # the AArch32 view: `[5]` is `T` (clear), `[9]` is `CPSR.E` (clear) and
    # there is no `D` bit, so the masked ARM-state User words are 0x1d0,
    # 0x150 and 0x190 - the A64 rows' D bit has no counterpart that these rows
    # set.
    Scenario(
        name="lower-a32-sync", feature="row-lower-a32-sync", row="lower-a32-sync",
        slot_offset=0x600, group=1, unmask=None,
        kind=12, spsr=0x1d0, intid=30, ctlr=0x52, prologue=LOWER_EL_PROLOGUE,
        digest="f832e43d8f18a20ff9c201a531abfc777ffc717537904b5dc6228a194611d43d",
        site_kind="a32-svc-loop", elr_bias=4,
    ),
    Scenario(
        name="lower-a32-irq", feature="row-lower-a32-irq", row="lower-a32-irq",
        slot_offset=0x680, group=1, unmask=None,
        kind=13, spsr=0x150, intid=30, ctlr=0x52, prologue=LOWER_EL_PROLOGUE,
        digest="0eae1ef1e9af3561dd577ef93015074840e8b2332c460a2acb7e552b50a660fe",
        site_kind="a32-loop",
    ),
    Scenario(
        name="lower-a32-fiq", feature="row-lower-a32-fiq", row="lower-a32-fiq",
        slot_offset=0x700, group=0, unmask=None,
        kind=14, spsr=0x190, intid=30, ctlr=0x51, prologue=LOWER_EL_PROLOGUE,
        digest="7a2579a37b9184b7526e129fcc9a6d1c025a516abcfa4c47a6b750d3c427900d",
        site_kind="a32-loop",
    ),
    # Self-test: the `+0x080` slot and context, but the gate expects kind 5.
    Scenario(
        name="fail-kind", feature="gate-fail-wrong-kind", row="fail-kind",
        slot_offset=0x080, group=1, spsel0=True, unmask=2,
        kind=5, spsr=0x344, intid=30, ctlr=0x52, prologue=SP0_IRQ_PROLOGUE,
        digest="ad85b6dd3811077f5115a0a9037e47fc3fb1d0fa8bbb13937c4261f934b7aff2",
        armed_kind=1,
    ),
    # Self-test: the `+0x280` slot and context, but SGI 5 is armed at a higher
    # priority, so the acknowledged INTID is 5 where the gate expects 30.
    Scenario(
        name="fail-intid", feature="gate-fail-stray-intid", row="fail-intid",
        slot_offset=0x280, group=1, spsel0=False, unmask=2,
        kind=5, spsr=0x345, intid=30, ctlr=0x52, prologue=SPX_IRQ_PROLOGUE,
        digest="0553eea1d80febc1f423c89debba332f0e70c5d9b85b42a3b3ade808bfc8a1fc",
        sgi=5, armed_intid=5,
    ),
    # Self-test: the `+0x080` slot and context, but the gate is told this row's
    # SPSR with its `SPSel` mode bit flipped, the `+0x280` row's value. The want
    # is derived from `spsr` by that one-bit bias, not typed again; the banner
    # must print FAIL naming `spsr`. It is the first row's context, so nothing
    # but the expectation moves.
    Scenario(
        name="fail-spsr", feature="gate-fail-wrong-spsr", row="fail-spsr",
        slot_offset=0x080, group=1, spsel0=True, unmask=2,
        kind=1, spsr=0x344, intid=30, ctlr=0x52, prologue=SP0_IRQ_PROLOGUE,
        digest="801aba30bc47610e9ac934b39c4edac4eccff51479dd72f1abe453ec610597e5",
        spsr_bias=1,
    ),
    # Self-test: the `+0x280` slot and context, but the gate expects ELR four
    # bytes past the site - the first alignment `udf #0x0` word after the
    # self-loop. The machine delivers the loop itself, so `elr_bias` is the
    # loop site's zero and the want is the one offset no row derives. The
    # banner must print FAIL naming `elr`.
    Scenario(
        name="fail-elr", feature="gate-fail-wrong-elr", row="fail-elr",
        slot_offset=0x280, group=1, spsel0=False, unmask=2,
        kind=5, spsr=0x345, intid=30, ctlr=0x52, prologue=SPX_IRQ_PROLOGUE,
        digest="0e518414653b3f877670b2f5b21edfe9bc403f58b67cc4a0be92ad55748b4e13",
        elr_want_bias=4,
    ),
)


class Parser(argparse.ArgumentParser):
    """A usage error must not be reported as the timeout exit code (2)."""

    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: error: {message}", file=sys.stderr)
        raise SystemExit(EXIT_USAGE)


def env_problem(message):
    print(f"m2b-vector-gate: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


# --- Static audit -----------------------------------------------------------

def prologue_errors(path, blocks, found, scenario):
    """The scenario preamble, the site's own instructions and the padding after.

    The site block is re-read with `-z`: the padding words are zero bytes and
    `llvm-objdump -d` renders a zero run as `...`, so without `-z` the padding
    rule would pass vacuously on a run of any length. The same block carries
    the site's own instructions, compared raw rather than through
    `frame_smoke.instruction_sequence`, which drops `nop`: a `nop` is neither
    `udf #0x0` padding nor an `svc`, and the filtered sequence would lose it.
    The mutation rows plant one in the site block to show it is refused.

    A lower-EL row's `mov` and `adr` are derived, not typed: the `mov` must be
    the encoding and operand of the immediate in `scenario.spsr` - the word
    the row's own `eret` loads into `PSTATE` - and the `adr` must reach
    `__m2bv_site`. That, with the ELR offset `check_image` derives from
    `site_kind`, is what makes the row's two compared values what its own
    `eret` put there.
    """
    errors = []
    name = "the prologue"
    head = blocks.get("__m2bv_probe")
    try:
        _, zero_blocks = clean.instruction_blocks(path, zeroes=True)
    except rust_tools.ToolProblem as problem:
        return [f"cannot disassemble the prologue's alignment words: {problem}"]
    site_block = zero_blocks.get("__m2bv_site")
    if not head:
        return [f"no disassembly block for __m2bv_probe"]
    if not site_block:
        return [f"no disassembly block for __m2bv_site"]
    site = found.get("__m2bv_site")
    if site is None:
        return ["no __m2bv_site symbol"]
    head_addresses = [entry[0] for entry in head if entry[2] != "nop"]
    if site_block[0][0] != head_addresses[-1] + 4:
        errors.append(f"__m2bv_site starts at {site_block[0][0]:#x}, not at the "
                      f"instruction after __m2bv_probe ends "
                      f"{head_addresses[-1] + 4:#x}")
    actual = clean.instruction_sequence(head)
    pinned = scenario.prologue
    if len(actual) != len(pinned):
        errors.append(f"{name} is {len(actual)} instructions, not the "
                      f"{len(pinned)} pinned ones")
    for index, (encoding, text) in enumerate(pinned):
        if index >= len(actual):
            errors.append(f"{name} instruction {index} is missing")
            continue
        found_encoding, found_text = actual[index]
        if encoding == MOV_SPSR:
            if scenario.spsr > 0xffff:
                errors.append(f"the row's SPSR {scenario.spsr:#x} does not fit "
                              "the one MOVZ its prologue loads it with")
                continue
            want = (f"{0xd2800001 | (scenario.spsr << 5):08x}",
                    f"mov x1, #{scenario.spsr:#x}")
        elif encoding == ADR_SITE:
            match = clean.TARGET_AT.search(found_text)
            if (found_encoding != "10000082"
                    or not found_text.startswith("adr x2, ")
                    or match is None or int(match.group(1), 16) != site
                    or match.group(2) != "__m2bv_site"):
                errors.append(f"{name} instruction {index} is "
                              f"{(found_encoding, found_text)!r}, not the adr "
                              f"of __m2bv_site at {site:#x}")
            continue
        else:
            want = (encoding, text)
        if (found_encoding, found_text) != want:
            errors.append(f"{name} instruction {index} is "
                          f"{(found_encoding, found_text)!r}, not {want!r}")
    site_sequence = []
    for _address, encoding, mnemonic, operands in site_block:
        text = " ".join(operands.split("//")[0].split())
        site_sequence.append((encoding, f"{mnemonic} {text}" if text else mnemonic))
    a32 = scenario.site_kind in A32_SITE_SHAPES
    if a32:
        svc, _loop = A32_SITE_SHAPES[scenario.site_kind]
        branch_index = 1 if svc else 0
        if svc and (not site_sequence or site_sequence[0][0] != svc):
            errors.append(f"the site instruction is "
                          f"{(site_sequence[0] if site_sequence else None)!r}, "
                          f"not the A32 svc #0 word {svc} this synchronous "
                          "row is taken on")
    elif scenario.site_kind == "svc-loop":
        if not site_sequence or site_sequence[0] != ("d4000001", "svc #0"):
            errors.append(f"the site instruction is "
                          f"{(site_sequence[0] if site_sequence else None)!r}, "
                          "not the svc #0 this synchronous row is taken on")
        branch_index = 1
    else:
        branch_index = 0
    if len(site_sequence) <= branch_index:
        errors.append("the site has no branch to __m2bv_site")
        return errors
    branch = site_sequence[branch_index]
    if a32:
        # The pinned disassembler decodes this section as AArch64, so its text
        # for an A32 word is not a statement about that word: the A32 `b .`
        # prints as `bics x30, xzr, xzr, ror #63`, and the A32 `svc #0` prints
        # as `<unknown>`. The site is pinned by its exact encoding instead.
        if branch[0] != A32_LOOP:
            errors.append(f"the site instruction at +{branch_index * 4:#x} is "
                          f"{branch!r}, not the A32 `b .` word {A32_LOOP} this "
                          "row self-loops on")
    else:
        # The branch sits at the site for a loop row and four bytes past it for
        # the sync row, so its encoding is derived from its own address rather
        # than typed: a `b` whose displacement reaches `__m2bv_site`.
        branch_address = site_block[branch_index][0]
        want_encoding = f"{0x14000000 | (((site - branch_address) >> 2) & 0x03ff_ffff):08x}"
        match = clean.TARGET_AT.search(branch[1])
        if (branch[0] != want_encoding or not branch[1].startswith("b ")
                or match is None or int(match.group(1), 16) != site
                or match.group(2) != "__m2bv_site"):
            errors.append(f"the site instruction at +{branch_index * 4:#x} is "
                          f"{branch!r}, not a branch to __m2bv_site at "
                          f"{site:#x}")
    padding = site_sequence[branch_index + 1:]
    if len(padding) > 3:
        errors.append(f"{len(padding)} instructions follow the site branch, more "
                      "than the three zero words a 16-byte function boundary "
                      "can need")
    for entry in padding:
        if entry != ("00000000", "udf #0x0"):
            errors.append(f"a non-padding instruction follows the site branch: "
                          f"{entry!r}")
    return errors


def gate_errors(blocks, found):
    """`__m2bv_gate_capture`: exactly the ten pinned instructions."""
    errors = []
    if "__m2bv_gate_capture" not in found:
        return ["no __m2bv_gate_capture symbol"]
    base = found["__m2bv_gate_capture"]
    block = blocks.get("__m2bv_gate_capture")
    if not block:
        return ["no disassembly block for __m2bv_gate_capture"]
    actual = clean.instruction_sequence(block)
    if len(actual) != len(GATE_CAPTURE):
        errors.append(f"the gate capture is {len(actual)} instructions, not the "
                      f"{len(GATE_CAPTURE)} pinned ones")
    for index, (encoding, text, displacement) in enumerate(GATE_CAPTURE):
        if index >= len(actual):
            errors.append(f"gate capture instruction {index} is missing")
            continue
        found_encoding, found_text = actual[index]
        if found_encoding != encoding:
            errors.append(f"gate capture instruction {index} is {found_encoding}, "
                          f"not {encoding}")
        if "ESR" in found_text.upper() or "FAR" in found_text.upper():
            errors.append(f"gate capture instruction {index} names {found_text!r}; "
                          "the gate must not read ESR_EL1 or FAR_EL1")
        if text is None:
            # An internal branch: check the displacement from the symbol.
            match = clean.TARGET_AT.search(found_text)
            if match is None or int(match.group(1), 16) != base + displacement:
                errors.append(f"gate capture instruction {index} is {found_text!r}, "
                              f"not a branch to {base + displacement:#x}")
        elif found_text != text:
            errors.append(f"gate capture instruction {index} is {found_text!r}, "
                          f"not {text!r}")
    return errors


def daif_errors(elf, image, scenario, found):
    """Exactly one `msr DAIFClr` with this row's immediate - or none at all for
    a lower-EL row, whose `eret` loads the PSTATE its prologue wrote; and the
    only `msr DAIFSet` is the `DAIFSet, #0xf` that `_start` runs first."""
    errors = []
    try:
        instructions, _words, problems = clean.executable_units(
            elf, image, expected=EXEC_SECTION)
    except rust_tools.ToolProblem as problem:
        return [f"cannot enumerate the executable units: {problem}"]
    if problems:
        return []  # `executable_word_errors` already reports these.
    clears, sets = [], []
    for address in sorted(instructions):
        mnemonic, operands = instructions[address]
        if mnemonic != "msr":
            continue
        if "DAIFClr" in operands:
            clears.append((address, operands))
        elif "DAIFSet" in operands:
            sets.append((address, operands))
    start = found.get("_start")
    if start is None:
        errors.append("no _start symbol, so the entry mask has no location")
    else:
        if (start, "DAIFSet, #0xf") not in sets:
            errors.append(f"_start at {start:#x} does not run msr DAIFSet, #0xf, "
                          "so the image does not mask DAIF on entry")
        for address, operands in sets:
            if address != start:
                errors.append(f"the image contains msr DAIFSet at {address:#x}, "
                              "which is not the entry mask: it may mask once, "
                              "before it clears")
                break
    if scenario.lower_el:
        if clears:
            errors.append(f"the image contains {len(clears)} msr DAIFClr "
                          "instructions, but this row unmasks with its own eret "
                          "and must contain none")
        return errors
    if len(clears) != 1:
        errors.append(f"the image contains {len(clears)} msr DAIFClr instructions, "
                      "not exactly one")
        return errors
    operands = clears[0][1]
    match = re.search(r"#0x([0-9a-f]+)", operands)
    if match is None or int(match.group(1), 16) != scenario.unmask:
        errors.append(f"the one DAIFClr at {clears[0][0]:#x} is {operands.strip()!r}, "
                      f"not immediate #{scenario.unmask}")
    return errors


def check_image(path, scenario):
    """Static ELF, layout, provenance and disassembly checks for one build."""
    errors = list(smoke.verify_elf(path))
    found = {}
    with open(path, "rb") as handle:
        image = handle.read()
    if errors:
        return errors, found

    # --- Provenance. -------------------------------------------------------
    if PROBE_MARKER not in image:
        errors.append(f"{path}: lacks {PROBE_MARKER!r}, so it is not the "
                      "vector gate image")
    for name, marker in ROW_MARKERS.items():
        if name == scenario.name:
            if marker not in image:
                errors.append(f"{path}: lacks this row's marker {marker!r}")
        elif marker in image:
            errors.append(f"{path}: contains another row's marker {marker!r}")
    for foreign in FOREIGN_MARKERS:
        if foreign in image:
            errors.append(f"{path}: contains {foreign!r}, so it is another image")

    # --- The row declares what its own eret wrote. -------------------------
    # The machine's offset and the gate's are separate fields, and the offset
    # each site shape delivers is derived from the shape, not typed again: a
    # row that eret's to an svc and expects the loop's zero, or the reverse,
    # is a declaration defect this refuses before the build boots.
    derived = SITE_KINDS[scenario.site_kind]
    if scenario.elr_bias != derived:
        errors.append(f"{path}: the row declares a {scenario.site_kind!r} site, "
                      f"whose ELR_EL1 offset is {derived:#x}, but expects the "
                      f"machine to deliver {scenario.elr_bias:#x}")
    if scenario.expect_ok and scenario.elr_want_bias != derived:
        errors.append(f"{path}: this row must gate the {scenario.site_kind!r} "
                      f"site's ELR_EL1 offset {derived:#x}, not "
                      f"{scenario.elr_want_bias:#x}")
    # The word's mode field must agree with the site's machine. Only a lower-EL
    # row's `eret` installs the word, so only those rows have a mode to check:
    # EL0 (`M[3:0] = 0`) in every case, with `nRW` (`M[4]`) set exactly on an
    # AArch32 site. A word naming a mode other than EL0 would re-enter the
    # gate's own level, and a word whose `nRW` disagrees with the site's
    # encodings would run the other instruction set at the same address.
    if scenario.lower_el:
        if scenario.spsr & 0xf:
            errors.append(f"{path}: the row's SPSR_EL1 {scenario.spsr:#x} "
                          f"names mode 0b{scenario.spsr & 0xf:04b}, not EL0")
        a32 = scenario.site_kind in A32_SITE_SHAPES
        if bool(scenario.spsr & 0x10) != a32:
            machine = "AArch32" if scenario.spsr & 0x10 else "AArch64"
            site_machine = "AArch32" if a32 else "AArch64"
            errors.append(f"{path}: the row's SPSR_EL1 {scenario.spsr:#x} "
                          f"makes it {machine} but its "
                          f"{scenario.site_kind!r} site is {site_machine}")

    # --- Pinned segment layout: three LOADs, no arena. ---------------------
    loads = clean.load_segments(image)
    if len(loads) != 3:
        errors.append(f"{path}: {len(loads)} PT_LOADs, expected exactly 3")
    expected = [
        (IMAGE_BASE, TEXT_END - IMAGE_BASE),
        (RO_BASE, RW_LO - RO_BASE),
        (RW_LO, IMAGE_END - RW_LO),
    ]
    by_vaddr = {}
    for vaddr, filesz, memsz, _off in loads:
        if vaddr in by_vaddr:
            errors.append(f"{path}: duplicate PT_LOAD at {vaddr:#x}")
        by_vaddr[vaddr] = (filesz, memsz)
    for vaddr, size in expected:
        entry = by_vaddr.get(vaddr)
        if entry is None:
            errors.append(f"{path}: no PT_LOAD at {vaddr:#x} (found "
                          f"{sorted(by_vaddr)!r})")
            continue
        filesz, memsz = entry
        if memsz != size or filesz > memsz:
            errors.append(f"{path}: PT_LOAD at {vaddr:#x} is {entry!r} "
                          f"(filesz, memsz), expected (<= {size:#x}, {size:#x})")
        if vaddr != RW_LO and filesz != size:
            errors.append(f"{path}: PT_LOAD at {vaddr:#x} is file-backed for "
                          f"{filesz:#x} bytes, not the pinned {size:#x}")
    for vaddr in sorted(set(by_vaddr) - {segment[0] for segment in expected}):
        errors.append(f"{path}: unexpected PT_LOAD at {vaddr:#x}")

    # --- Sections. ---------------------------------------------------------
    try:
        table = clean.sections(image)
    except (OSError, ValueError) as error:
        errors.append(f"{path}: cannot read section headers: {error}")
        table = {}
    if table.get(".m2bf_tables") is not None:
        errors.append(f"{path}: has a .m2bf_tables section, so it is a regime "
                      "image, not this one")
    for name, want in ((".m2bfp_rx", (1, IMAGE_BASE, 0x8000)),
                       (".m2bfp_ro", (1, RO_BASE, 0x4000))):
        if table.get(name) != want:
            errors.append(f"{path}: {name} is {table.get(name)!r}, expected "
                          f"{want!r} (PROGBITS, address, size)")
    for name in (".m2bfp_bss", ".m2bfp_stack"):
        section = table.get(name)
        if section is None or section[0] != clean.SHT_NOBITS:
            errors.append(f"{path}: {name} is not a NOBITS section")
    stack = table.get(".m2bfp_stack")
    if stack is not None and stack[1:] != (STACK_LO, 0x10000):
        errors.append(f"{path}: .m2bfp_stack is {stack!r}, expected a 64 KiB "
                      f"window at {STACK_LO:#x}")
    if table.get(".m2bf_record") != (clean.SHT_NOBITS, RECORD_ADDR, RECORD_BYTES):
        errors.append(f"{path}: .m2bf_record is {table.get('.m2bf_record')!r}, "
                      f"expected (SHT_NOBITS, {RECORD_ADDR:#x}, {RECORD_BYTES:#x})")
    if RECORD_END > STACK_LO:
        errors.append(f"{path}: the exception record ends at {RECORD_END:#x}, "
                      f"past the stack at {STACK_LO:#x}")

    # --- Symbols at their contractual addresses. ---------------------------
    try:
        found, duplicates = clean.symbols(path)
    except rust_tools.ToolProblem as problem:
        errors.append(f"{path}: cannot read symbols using the compiler's LLVM "
                      f"tools: {problem}")
        return errors, found
    for name in duplicates:
        errors.append(f"{path}: symbol {name!r} is defined more than once")

    def want(name, address):
        actual = found.get(name)
        if actual != address:
            errors.append(f"{path}: {name} is {actual!r}, expected {address:#x}")

    want("_start", IMAGE_BASE)
    want("__image_start", IMAGE_BASE)
    want("__image_end", IMAGE_END)
    want("__stack_bottom", STACK_LO)
    want("__stack_top", IMAGE_END)
    want("__m2bf_vectors", VECTORS_ADDR)
    for offset, slot in VECTOR_SLOTS:
        want(f"__m2bf_vector_{slot}", VECTORS_ADDR + offset)
    want("__m2bf_record", RECORD_ADDR)
    want("__m2bf_record_end", RECORD_END)
    for name in ("__m2bv_probe", "__m2bv_site", "__m2bv_gate_capture",
                 "m2bf_unexpected", "keruba_kernel_main",
                 "__m2bf_spx_sync_handler", "__m2bf_enable_mmu",
                 "m2bf_mmu_already_on", "__m2bf_probe_read"):
        if name not in found:
            errors.append(f"{path}: symbol {name!r} is missing")

    # --- Disassembly: the shared fragments, then this image's own code. ----
    try:
        _, blocks = clean.instruction_blocks(path)
    except rust_tools.ToolProblem as problem:
        errors.append(f"{path}: cannot disassemble using the compiler's LLVM "
                      f"tools: {problem}")
        return errors, found
    try:
        problems = clean.executable_word_errors(path, image,
                                                vectors_addr=VECTORS_ADDR,
                                                section=EXEC_SECTION)
    except rust_tools.ToolProblem as problem:
        errors.append(f"{path}: cannot disassemble using the compiler's LLVM "
                      f"tools: {problem}")
        return errors, found
    except (ValueError, struct.error, IndexError) as error:
        problems = [f"cannot enumerate the executable units: {error}"]
    errors.extend(f"{path}: {problem}" for problem in problems)
    errors.extend(f"{path}: {problem}"
                  for problem in clean.vector_slot_errors(blocks, found))
    errors.extend(f"{path}: {problem}"
                  for problem in clean.handler_errors(blocks, found))
    probe_read = blocks.get("__m2bf_probe_read")
    if not probe_read or clean.instruction_sequence(probe_read) != \
            clean.PROBE_READ_INSTRUCTIONS:
        errors.append(f"{path}: __m2bf_probe_read is not the pinned "
                      f"{clean.PROBE_READ_INSTRUCTIONS!r}")
    errors.extend(f"{path}: {problem}"
                  for problem in prologue_errors(path, blocks, found, scenario))
    errors.extend(f"{path}: {problem}"
                  for problem in gate_errors(blocks, found))
    errors.extend(f"{path}: {problem}"
                  for problem in daif_errors(path, image, scenario, found))
    return errors, found


# --- Serial oracle ----------------------------------------------------------

def action_line(scenario):
    line = (f"{PREFIX}row {scenario.row}, gic arch=3 ctlr={scenario.ctlr:#x} "
            f"grp={scenario.group} igrpen=1 enabled=1 pending=1")
    if scenario.sgi is not None:
        line += f" sgi={scenario.sgi}"
    return line


def banner_line(scenario, site):
    if scenario.expect_ok:
        return (f"{BANNER}kernel panic: M2b vector gate: ok "
                f"kind={scenario.armed_kind} spsr={scenario.spsr:#x} "
                f"elr={site + scenario.elr_bias:#x} intid={scenario.armed_intid}")
    return (f"{BANNER}kernel panic: M2b vector gate: FAIL "
            f"kind={scenario.armed_kind} want={scenario.kind_expected} "
            f"spsr={scenario.spsr:#x} want={scenario.spsr_expected:#x} "
            f"elr={site + scenario.elr_bias:#x} "
            f"want={site + scenario.elr_want_bias:#x} "
            f"intid={scenario.armed_intid} want={scenario.intid_expected}")


def expected_lines(scenario, site):
    return (
        BOOT_LINE,
        action_line(scenario),
        banner_line(scenario, site),
        LOCATION_RE,
    )


def line_matches(wanted, line):
    if isinstance(wanted, re.Pattern):
        return wanted.match(line) is not None
    return line == wanted


def read_complete(path):
    """(complete lines, whether the file ends on a line boundary)."""
    with open(path, "rb") as handle:
        data = handle.read()
    return [part.decode("utf-8", "replace") for part in data.split(b"\n")[:-1]], \
        data.endswith(b"\n")


def judge(lines, expected):
    """("ok" | "wait" | "forbidden", reason) for the complete lines so far."""
    for index, line in enumerate(lines):
        if index >= len(expected):
            return "forbidden", f"an unexpected complete line {line!r}"
        if not line_matches(expected[index], line):
            return "forbidden", (f"settled serial line {index + 1} is {line!r}, not "
                                  f"{expected[index]!r}")
    return ("ok" if len(lines) == len(expected) else "wait"), None


def wait_for_lines(process, log_path, expected, timeout_s):
    """Poll until the expected lines appear, a wrong line does, or the timeout."""
    deadline = time.monotonic() + timeout_s
    while True:
        lines, _terminated = read_complete(log_path)
        state, reason = judge(lines, expected)
        if state != "wait":
            return state, lines, [reason] if reason else []
        exit_code = process.poll()
        if exit_code is not None:
            lines, _terminated = read_complete(log_path)
            state, reason = judge(lines, expected)
            if state != "wait":
                return state, lines, [reason] if reason else []
            return f"exited ({exit_code})", lines, []
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return "timeout", read_complete(log_path)[0], []
        time.sleep(min(0.02, remaining))


def settle(process, log_path, seconds, expected):
    """Require a clean stop and the exact settled log, then return the verdict."""
    try:
        exit_code = process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        return "did not stop after its lines", read_complete(log_path)[0], []
    lines, terminated = read_complete(log_path)
    state, reason = judge(lines, expected)
    if state != "ok":
        return "forbidden", lines, [reason]
    if not terminated:
        return "forbidden", lines, ["an unterminated fragment follows the last "
                                    "expected line"]
    return ("ok" if exit_code == 0 else f"exited ({exit_code})"), lines, []


# --- Environment and runner ------------------------------------------------

def qemu_release(qemu):
    return clean.qemu_release(qemu)


def scenario_dir(args, scenario):
    return os.path.join(args.build_root or DEFAULT_BUILD_ROOT, scenario.name)


def elf_path(args, scenario):
    return os.path.join(scenario_dir(args, scenario), BUILD_TRIPLE_DIR)


def build(args, scenario):
    """Build one scenario; return its path or None on failure."""
    elf = elf_path(args, scenario)
    if args.no_build:
        return elf
    argv = ["cargo", "build", "--release", "--locked", "--offline",
            "-p", PACKAGE, "--features", scenario.features]
    env = dict(os.environ)
    # Isolated per scenario: none of the fourteen builds can stand in for another.
    env["CARGO_TARGET_DIR"] = scenario_dir(args, scenario)
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    if completed.returncode != 0:
        print(completed.stdout)
        print(f"m2b-vector-gate: build failed for {scenario.name}", file=sys.stderr)
        return None
    return elf


def run_once(qemu, scenario, args, elf=None):
    # The mutation phase has already built and audited this image; reuse it so a
    # `--mutations` run builds each scenario once.
    elf = elf or build(args, scenario)
    if elf is None:
        return EXIT_FAIL
    if not os.path.exists(elf):
        print(f"m2b-vector-gate: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    errors, found = check_image(elf, scenario)
    if errors:
        for error in errors:
            print(f"m2b-vector-gate: image check: {error}", file=sys.stderr)
        return EXIT_FAIL
    site = found.get("__m2bv_site")
    if site is None:
        print("m2b-vector-gate: image check: no __m2bv_site symbol",
              file=sys.stderr)
        return EXIT_FAIL
    expected = expected_lines(scenario, site)
    digest = smoke.sha256(elf)
    if digest != scenario.digest:
        print(f"m2b-vector-gate: image hash: {elf} is {digest}, not the "
              f"reviewed {scenario.digest}; the oracle pins this exact "
              f"artifact (see docs/m2b-frame-pool.md section 11)", file=sys.stderr)
        return EXIT_FAIL
    print(f"  image {scenario.name}: layout, markers, slots, handler, prologue, "
          "gate and DAIF OK")
    print(f"  image sha256: {digest} (the reviewed artifact)")

    os.makedirs(args.log_dir, exist_ok=True)
    log_path = os.path.join(args.log_dir, f"vector-{scenario.name}.serial.log")
    err_path = os.path.join(args.log_dir, f"vector-{scenario.name}.qemu.stderr")
    open(log_path, "wb").close()

    argv = clean.qemu_argv(qemu, elf, f"file:{log_path}")
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}  (timeout {args.timeout}s)")
    status, lines, bad = "not started", [], []
    with open(err_path, "wb") as stderr_file:
        process = subprocess.Popen(argv, cwd=REPO, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL,
                                   stderr=stderr_file, start_new_session=True)
        try:
            status, lines, bad = wait_for_lines(process, log_path, expected,
                                               args.timeout)
            if status == "ok":
                status, lines, bad = settle(process, log_path, args.settle, expected)
        finally:
            smoke.terminate(process)

    print(f"  serial log: {log_path}")
    print(f"  serial lines: {lines!r}")
    if status == "ok":
        print(f"  probe {scenario.name}: OK (exact lines in order, machine "
              "stopped cleanly)")
        return EXIT_OK
    if status == "timeout":
        print(f"m2b-vector-gate: {scenario.name}: TIMEOUT", file=sys.stderr)
        return EXIT_TIMEOUT
    if status == "forbidden":
        print(f"m2b-vector-gate: {scenario.name}: FAILED ({bad!r})", file=sys.stderr)
        return EXIT_FAIL
    print(f"m2b-vector-gate: {scenario.name}: FAILED (qemu {status})",
          file=sys.stderr)
    return EXIT_FAIL


def run_interactive(qemu, scenario, args):
    elf = build(args, scenario)
    if elf is None:
        return EXIT_FAIL
    argv = clean.qemu_argv(qemu, elf, interactive=True)
    print(f"$ {' '.join(shlex.quote(a) for a in argv)}")
    print("(QEMU: Ctrl-A then X to quit)")
    return subprocess.call(argv, cwd=REPO)


# --- Rejection evidence -----------------------------------------------------
# The oracle rows perturb the expected lines in process; the artifact rows patch
# the built image, so no defect needs a second build or a second boot.

def oracle_mutation_errors(scenario, site):
    """Show the comparator accepts the row's lines and refuses each perturbation."""
    errors = []
    expected = list(expected_lines(scenario, site))
    concrete = [LOCATION_SAMPLE if isinstance(item, re.Pattern) else item
                for item in expected]
    state, reason = judge(concrete, expected)
    if state != "ok":
        errors.append(f"the oracle refuses its own expected lines ({state}: {reason})")

    boot_old, boot_new = "spsel=1", "spsel=0"
    ctlr_other = 0x51 if scenario.ctlr == 0x52 else 0x52
    rows = [
        ("the boot line's spsel read back as 0", 0,
         boot_old, boot_new),
        ("the action line's ctlr", 1,
         f"ctlr={scenario.ctlr:#x}", f"ctlr={ctlr_other:#x}"),
        ("the action line's row name", 1,
         f"row {scenario.row}", f"row {scenario.row}-other"),
    ]
    fields = [
        ("kind", str(scenario.armed_kind),
         str(scenario.armed_kind + 1)),
        ("spsr", f"{scenario.spsr:#x}", f"{scenario.spsr ^ 1:#x}"),
        ("elr", f"{site + scenario.elr_bias:#x}",
         f"{site + scenario.elr_bias + 4:#x}"),
        ("intid", str(scenario.armed_intid), str(scenario.armed_intid + 1)),
    ]
    for field, old, new in fields:
        rows.append((f"the banner's {field}", 2, f"{field}={old}",
                     f"{field}={new}"))
    for name, index, old, new in rows:
        if old not in expected[index]:
            errors.append(f"oracle mutation {name!r}: {old!r} is not in line "
                          f"{index + 1}")
            continue
        mutated = list(expected)
        mutated[index] = expected[index].replace(old, new, 1)
        if mutated[index] == expected[index]:
            errors.append(f"oracle mutation {name!r} did not change anything")
            continue
        state, reason = judge(mutated, expected)
        if state != "forbidden" or reason is None or \
                "settled serial line" not in reason:
            errors.append(f"oracle mutation {name!r} was not refused as a settled "
                          f"line ({state}: {reason})")
    state, reason = judge(concrete + [BOOT_LINE], expected)
    if state != "forbidden" or reason is None or \
            "unexpected complete line" not in reason:
        errors.append(f"an extra fifth line was not refused ({state}: {reason})")
    return errors


def image_mutation_rows(elf, scenario, found):
    """The artifact defects this build's audit must refuse."""
    fail_stop = found.get("m2bf_unexpected")
    recoverable = found.get("__m2bf_spx_sync_handler")
    probe = found.get("__m2bv_probe")
    capture = found.get("__m2bv_gate_capture")
    site = found.get("__m2bv_site")
    if fail_stop is None or recoverable is None or probe is None \
            or capture is None or site is None:
        return None
    try:
        _, zero_blocks = clean.instruction_blocks(elf, zeroes=True)
    except rust_tools.ToolProblem:
        return None
    site_block = zero_blocks.get("__m2bv_site") or []
    site_instructions = (2 if scenario.site_kind in ("svc-loop", "a32-svc-loop")
                         else 1)
    # A `nop` is not `udf #0x0` padding, and the filtered sequence would lose
    # it, so the audit must read the site block's own words. A row whose site
    # block has no padding word (the lower-EL loop rows, whose next function
    # starts at site+4) has nothing to plant it in, so the same defect is the
    # one that shape can carry: the site's own branch replaced by the `nop`.
    if len(site_block) > site_instructions:
        nop_row = ("a nop planted in the first padding word past the site",
                   site + 4 * site_instructions, 0xd503_201f,
                   "non-padding instruction")
    else:
        nop_row = ("the site's branch replaced by a nop", site, 0xd503_201f,
                   "the site instruction")
    # Retarget the slot at the +0x200 handler: any other branch is a defect.
    branch = 0x1400_0000 | (((recoverable - (VECTORS_ADDR + 0x284)) >> 2)
                            & 0x03ff_ffff)
    return [
        # The scenario's own slot forwards the next kind.
        (f"the {scenario.row} slot forwards kind {scenario.kind_expected + 1}",
         VECTORS_ADDR + scenario.slot_offset,
         0xd280_0000 | ((scenario.kind_expected + 1) << 5),
         "slot "),
        # A slot no scenario of this build uses is still pinned. The SError
        # slot is the one no row enters - the three IRQ/FIQ rows now enter
        # +0x680 and +0x700, and +0x780 is unprovokable on this machine.
        ("the +0x780 lower-AArch32 SError slot forwards the next kind",
         VECTORS_ADDR + 0x780,
         0xd280_0000 | ((clean.VECTOR_KINDS["lower_a32_serror"] + 1) << 5),
         "slot lower_a32_serror"),
        # The +0x280 slot must keep its branch to the fail-stop.
        ("the +0x280 slot branches to the recoverable handler", VECTORS_ADDR + 0x284,
         branch, "does not branch to the fail-stop"),
        # The prologue's last instruction becomes a `msr DAIFClr, #0x4`: a
        # wrong unmask for a current-EL row, and a wrong instruction for a
        # lower-EL row, which contains no DAIFClr at all.
        ("the prologue's last instruction becomes DAIFClr #4",
         probe + 4 * (len(scenario.prologue) - 1), 0xd503_44ff,
         "prologue instruction"),
        # The site block's own words, not the nop-filtered sequence.
        nop_row,
        # The gate acknowledges the wrong group.
        ("the gate acknowledges with IAR0 instead of IAR1", capture + 0x14,
         0xd538_c800, "gate capture instruction 5"),
    ]


def declaration_mutation_rows(scenario):
    """The declaration checks, moved instead of an image word.

    No patch to the built image can reach these: they compare the row's
    declaration with what its own prologue encodes, so the defect is a
    declaration that disagrees with the artifact, not a byte inside it. The
    row's declaration is moved instead, which is the same refusal a row would
    meet if the declaration and the artifact had drifted apart before a build.
    `check_image` runs on the pristine image for each moved declaration.
    """
    rows = []
    # Only a lower-EL row's prologue writes `SPSR_EL1`; a current-EL row's word
    # is the readback of the entry, so there is no `movz` to move.
    if any(encoding == MOV_SPSR for encoding, _text in scenario.prologue):
        def moved(bit):
            row = copy.copy(scenario)
            row.spsr = scenario.spsr ^ bit
            row.spsr_expected = row.spsr ^ row.spsr_bias
            return row
        # The derived `movz`: one bit of the declared word moves, the image
        # does not, so the derived encoding and operand stop matching it. The
        # bit is the A/abort mask, which leaves the mode and the machine alone,
        # so this row is refused by that derivation and not by the two below.
        abort_row = moved(0x100)
        rows.append((f"the row's declared SPSR moved to {abort_row.spsr:#x}",
                     abort_row, f"mov x1, #{abort_row.spsr:#x}"))
        # One of `M[3:0]` moved: the word names a mode that is not EL0.
        mode_row = moved(0x4)
        rows.append((f"the row's declared SPSR {mode_row.spsr:#x} names a "
                     "non-EL0 mode", mode_row, "not EL0"))
        # `nRW` moved: the word names the other instruction set than the site
        # at `__m2bv_site` is encoded in.
        machine_row = moved(0x10)
        site_machine = ("AArch32" if scenario.site_kind in A32_SITE_SHAPES
                        else "AArch64")
        rows.append((f"the row's declared SPSR {machine_row.spsr:#x} names the "
                     "other machine", machine_row,
                     f"site is {site_machine}"))
    other = ("a32-loop" if scenario.site_kind == "a32-svc-loop"
             else "a32-svc-loop" if scenario.site_kind == "a32-loop"
             else "loop" if scenario.site_kind != "loop" else "svc-loop")
    kind_row = copy.copy(scenario)
    kind_row.site_kind = other
    # The derived offset: the row declares the other site shape.
    rows.append((f"the row declares a {other!r} site instead",
                 kind_row, f"whose ELR_EL1 offset is {SITE_KINDS[other]:#x}"))
    return rows


def declaration_mutation_errors(elf, scenario):
    """Each moved declaration must be refused for its stated reason."""
    errors = []
    for name, mutated, phrase in declaration_mutation_rows(scenario):
        problems = check_image(elf, mutated)[0]
        if not problems:
            errors.append(f"declaration mutation {name!r} was ACCEPTED - the "
                          "image check does not refuse this defect")
        elif not any(phrase in problem for problem in problems):
            errors.append(f"declaration mutation {name!r} was refused, but not "
                          f"for the stated reason ({phrase!r}); first problem: "
                          f"{problems[0]}")
    return errors


def image_mutation_errors(elf, found, scenario, args):
    """Each patched artifact must be refused for its stated reason."""
    errors = []
    with open(elf, "rb") as handle:
        image = handle.read()
    loads = clean.load_segments(image)
    rows = image_mutation_rows(elf, scenario, found)
    if rows is None:
        return ["the mutation base image lacks a symbol it needs"]
    directory = os.path.join(args.log_dir, "mutations")
    os.makedirs(directory, exist_ok=True)
    for index, (name, vaddr, word, phrase) in enumerate(rows):
        try:
            mutated = clean.patch_word(image, loads, vaddr, word)
        except ValueError as error:
            errors.append(f"image mutation {name!r}: {error}")
            continue
        path = os.path.join(directory, f"{scenario.name}-{index}.elf")
        with open(path, "wb") as handle:
            handle.write(mutated)
        problems = check_image(path, scenario)[0]
        if not problems:
            errors.append(f"image mutation {name!r} was ACCEPTED - the image check "
                          "does not refuse this defect")
        elif not any(phrase in problem for problem in problems):
            errors.append(f"image mutation {name!r} was refused, but not for the "
                          f"stated reason ({phrase!r}); first problem: "
                          f"{problems[0]}")
    return errors


# --- Entry point ------------------------------------------------------------

def main(argv):
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(line_buffering=True)
    parser = Parser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", help="QEMU executable (default: PATH or $QEMU)")
    parser.add_argument("--timeout", type=float, default=30.0,
                        help="seconds to wait for the expected lines (default 30)")
    parser.add_argument("--settle", type=float, default=1.0,
                        help="seconds to allow guest shutdown after serial evidence "
                             "(default 1)")
    parser.add_argument("--no-build", action="store_true",
                        help="reuse the existing images instead of building")
    parser.add_argument("--build-root",
                        help="root under which each scenario gets its own cargo "
                             f"target directory, <root>/<scenario> "
                             f"(default {DEFAULT_BUILD_ROOT})")
    parser.add_argument("--log-dir", default=os.path.join("target", "m2b-vector-gate"),
                        help="where serial logs are written "
                             "(default target/m2b-vector-gate)")
    parser.add_argument("--mutations", action="store_true",
                        help="also show the gate refusing each planted defect")
    parser.add_argument("--run", action="store_true",
                        help="interactive boot of the first row: serial on stdio, "
                             "no timeout")
    args = parser.parse_args(argv)
    if not math.isfinite(args.timeout):
        parser.error("--timeout must be a finite number of seconds")
    if args.timeout <= 0 and not args.run:
        parser.error("--timeout must be positive")
    if not math.isfinite(args.settle) or args.settle <= 0:
        parser.error("--settle must be positive and finite")
    if not os.path.isabs(args.log_dir):
        args.log_dir = os.path.join(REPO, args.log_dir)

    qemu = smoke.find_qemu(args.qemu)
    if not clean.machine_available(qemu):
        raise SystemExit(env_problem(
            f"this QEMU does not implement the pinned machine type "
            f"\"{MACHINE.split(',')[0]}\""))
    version_line, release = qemu_release(qemu)
    print(f"qemu: {qemu}")
    print(f"      {version_line or 'unknown version'}")
    if release != QEMU_VERSION:
        raise SystemExit(env_problem(
            f"this QEMU reports version {release!r}, but the pinned profile "
            f"requires {QEMU_VERSION}"))
    rustc_line, rustc_source = rust_tools.compiler_version()
    print(f"rustc: {rustc_line}")
    if rustc_source is not None:
        print(f"       from {rustc_source}")
    print(f"machine: -M {MACHINE} -accel tcg,thread=single -cpu {CPU} -smp {SMP} "
          f"-m {RAM_MIB}")

    if args.run:
        return run_interactive(qemu, SCENARIOS[0], args)

    exit_code = EXIT_OK
    for scenario in SCENARIOS:
        print(f"-- {scenario.name} ({scenario.features})")
        elf = None
        if args.mutations:
            # The artifact rows patch the image the gate is about to boot, so the
            # audit runs first and the boot still happens afterwards.
            elf = build(args, scenario)
            if elf is None or not os.path.exists(elf):
                print(f"m2b-vector-gate: build failed for {scenario.name}",
                      file=sys.stderr)
                return EXIT_FAIL
            errors, found = check_image(elf, scenario)
            if errors:
                for error in errors:
                    print(f"m2b-vector-gate: image check: {error}", file=sys.stderr)
                return EXIT_FAIL
            site = found.get("__m2bv_site")
            if site is None:
                print("m2b-vector-gate: image check: no __m2bv_site symbol",
                      file=sys.stderr)
                return EXIT_FAIL
            problems = (oracle_mutation_errors(scenario, site)
                        + image_mutation_errors(elf, found, scenario, args)
                        + declaration_mutation_errors(elf, scenario)
                        + clean.word_mutation_errors(
                            elf, args, lambda path: check_image(path, scenario),
                            section=EXEC_SECTION))
            if problems:
                for problem in problems:
                    print(f"m2b-vector-gate: mutation: {problem}", file=sys.stderr)
                return EXIT_FAIL
            print(f"  mutations: 8 oracle, "
                  f"{len(image_mutation_rows(elf, scenario, found))} artifact, "
                  f"{len(declaration_mutation_rows(scenario))} declaration and "
                  f"{len(clean.WORD_MUTATIONS)} word defects refused for the "
                  "stated reason")
        result = run_once(qemu, scenario, args, elf)
        if result != EXIT_OK:
            exit_code = result
            break

    if exit_code == EXIT_OK:
        print(f"m2b-vector-gate: PASS ({len(SCENARIOS)} scenarios)")
    elif exit_code == EXIT_TIMEOUT:
        print("m2b-vector-gate: FAIL (timeout)")
    else:
        print("m2b-vector-gate: FAIL")
    return exit_code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
