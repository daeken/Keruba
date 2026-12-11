#!/usr/bin/env python3
"""Keruba M2b scratch frame-pool probe smoke test.

Builds the opt-in `m2b-frame-probe` image, checks its static layout, boots it on
the pinned machine and requires the exact serial lines of `docs/m2b-platform.md`
section 4 and `docs/m2b-frame-pool.md` section 6 in order, then a clean PSCI
power-off.

What this demonstrates and what it does not
--------------------------------------------
It demonstrates that, on this machine and CPU, one composed image installs the
fixed 4 KiB identity regime (pool block invalid, one invalid scratch leaf), and
that over two real pool pages and one managed VA the A/B discriminator
reproduces section 4: B's seed is read, A is filled and loaded, A's authority is
revoked and both stale paths are refused, A's mapping is withdrawn and a fresh
read-only mapping of B loads B's marker again (not A's, not zero, no fault),
then A is scrubbed over all 4096 bytes and reallocated with a fresh incarnation
and lease, and a fresh read sees zeroes.

After that, the negative phase withdraws the final read-only mapping through the
same reviewed sequence, clears four special slots of the pinned record, reads
the withdrawn window VA through the pinned two-instruction loader, and requires
the recoverable current-EL synchronous vector to record exactly ESR 0x9600_0007,
FAR 0x5000_0000, the ELR of the pinned fault site and an EL1h SPSR, and to
resume at ELR_EL1 + 4. The two lines it prints are section 6's; the fifteen A/B
lines keep their historical position as an exact prefix.

It does not prove anything about scheduling, multiple windows or spaces, DMA,
concurrency, cache maintenance beyond the pinned sequences, silicon, or
verification. The recoverable vector is not a general exception handler, a task
return, or evidence that any other fault is recoverable: it admits exactly one
syndrome from one pinned instruction, and every other synchronous exception is
a fail-stop. The host `frame-pool` crate is tested separately; this script is
not its proof. `docs/m2b-frame-pool.md` is the normative text. The image's own
checks are guest self-report; the static checks below are what independent of
it.

Static checks
-------------
* Exactly four PT_LOADs, counted as four, each at one pinned address with the
  pinned file and memory sizes and no duplicate address, with the tables
  segment zero-file-backed (`SHT_NOBITS`, five pages).
* The image carries this probe's marker and no other milestone's marker.
* `_start`/`__image_start`/`__stack_*`/`__m2bf_tables*` and all sixteen vector
  slot labels have their contractual addresses.
* `.m2bf_record` is one `SHT_NOBITS` 0x120-byte object at 0x4009_3000, below the
  stack, and `__m2bf_exception_record`/`__m2bf_record` name its base.
* `__m2bf_probe_read` is exactly `ldr x0, [x0]; ret`; fifteen vector slots are
  the two-instruction `mov x0, #kind; b m2bf_unexpected` fail-stop, and the
  current-EL SP_ELx synchronous slot is one branch to
  `__m2bf_spx_sync_handler`.
* The linked handler is the exact 75-instruction capture/gate/resume sequence:
  the 0x120-byte frame stores, the five special-register records, the three gate
  comparisons (ESR 0x9600_0007, FAR 0x5000_0000, ELR `__m2bf_probe_read`), the
  ELR_EL1 + 4 fixup, the full GPR restore, one `eret`, and the two-instruction
  fail-stop block. `crates/frame-pool/handler_check.py` audits the same source
  as a standalone `ET_REL` object and rejects twelve mutated sources.
* The built image's SHA-256 is the reviewed value: a rebuild that moves a byte
  fails here rather than silently redefining the oracle.
* The disassembly of `__m2bf_publish_leaf` and `__m2bf_withdraw_leaf` is exactly
  the reviewed instructions, matched on mnemonic, operands and encoding, and the
  whole executable section contains no atomic RMW from the three enumerated
  families: the exclusive-monitor load/store, the ARMv8.1 LSE atomic memory
  instructions, and the ARMv8.7 FEAT_LS64 single-copy-atomic accesses (`ld64b`,
  `st64b`, `st64bv`, `st64bv0`). The scan covers every 4-byte unit of the image's
  one pinned executable section (`.m2bf_rx` at 0x4008_0000 for 0x8000 bytes; a
  second one, or a different name, address or size, is an error), not the
  instructions the disassembler chose to print: each `.word` unit - this image's
  literal pool is 1004 of them at 0x4008_0050..0x4008_1000 - is decoded back to
  an instruction by the same pinned `llvm-objdump` and matched the same way. No unit is exempt and no word
  is claimed unreachable: control flow here includes the 32 `br`/`blr` through
  addresses this tooling cannot resolve, so a word that decodes to an atomic
  encoding is refused rather than suppressed (docs/m2b-frame-pool.md section 6).
* Every direct branch (`b`, `bl`, `b.<cond>`, `cbz`, `cbnz`, `tbz`, `tbnz`) lands
  on a rendered instruction, so a branch into a `.word` - data treated as code -
  is refused; no `.word` may sit inside the 2 KiB vector table; a `.word` the
  pinned disassembler cannot decode must be named by an instruction of the same
  section (an unaccounted one is refused, and `<unknown>` is a stated limit, not a
  classification as data); and no relocation section may exist, so no unit is
  rebound after the scan.

`--mutations` replays that evidence: on scratch copies of the built artifact it
plants three atomic encodings, one from each family, one undecodable word no
instruction names, and one direct branch into this image's own non-instruction
words, and requires the image check to refuse each for the stated reason. `crates/frame-pool/check.sh` runs it, so the
decoded-word scan is demonstrated rather than asserted. No row changes the built
image: the digest below still pins the same artifact.

The symbol reader and disassembler are the ones installed beside the compiler
cargo would run - `RUSTC` or `CARGO_BUILD_RUSTC` when either is set, otherwise
`rustc` on PATH - selected by `scripts/rust_tools.py`. Under
`crates/frame-pool/check.sh` the pin is held by its own `RUSTUP_TOOLCHAIN` and
`rustc --version` check; run directly, this script does not check the compiler
against `rust-toolchain.toml`
(`scripts/x86_smoke.py` is the smoke with the pin guard).

The serial oracle is exact, not a substring match: every complete line must be
one of the expected lines, in order, and the settled log must be exactly those
seventeen lines once each with nothing else. While the guest is still writing,
a torn final line is not counted; after the machine stops, the log is compared
line for line. The `elr=` field of the last line is built from this image's
`__m2bf_probe_read` symbol, so it pins the relation, not an address. On top of
that an explicit discriminator check rejects A's marker anywhere except A's own
fill line and requires B's remap line to load B's marker.

Build isolation
---------------
The image is built into `target/m2b-frame-smoke/build`, never over the M1 image
at `target/<triple>/release/kernel`.

Exit codes
----------
  0  the probe produced its exact lines in order and powered off cleanly
  1  a check failed (wrong, missing or forbidden line, image check, build)
  2  the boot timed out waiting for its lines
  3  the environment is unusable (no QEMU, other QEMU version, pinned machine
     unavailable)
  4  this script was called wrongly
"""

from __future__ import annotations

import argparse
import math
import os
import re
import shlex
import struct
import subprocess
import sys
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO, "scripts"))
import rust_tools  # noqa: E402  (the shared compiler/tool choice lives here)
import smoke  # noqa: E402  (the shared QEMU/ELF helpers live here)

# --- Pinned probe profile (must match docs/m2b-frame-pool.md) ---------------
# The QEMU release is part of the pinned profile: the sequences and the
# behaviours this probe relies on were reviewed for exactly this release.
QEMU_VERSION = "11.1.4"
MACHINE = "virt-10.0,gic-version=3,virtualization=off,secure=off"
CPU = "cortex-a72"
SMP = "1"
RAM_MIB = "128"

TARGET_TRIPLE = "aarch64-unknown-none-softfloat"
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", "m2b-frame-probe")
PACKAGE = "m2b-frame-probe"

# Static layout the linker script asserts and this script re-derives.
IMAGE_BASE = 0x4008_0000
TEXT_END = 0x4008_8000
# The one executable section `linker.ld` places, pinned as `(name, address,
# size)`. The scan compares this against the section table, so code cannot leave
# the scan by clearing `SHF_EXECINSTR`, by adding a second executable section, or
# by moving or resizing this one: each of those is an image-check error.
EXEC_SECTION = (".m2bf_rx", IMAGE_BASE, TEXT_END - IMAGE_BASE)
VECTORS_ADDR = 0x4008_1000
RO_BASE = 0x4008_8000
RW_LO = 0x4008_C000
STACK_LO = 0x4009_4000
IMAGE_END = 0x400A_4000
TABLES_LO = 0x4020_0000
TABLES_SIZE = 0x5000
TABLES_ARENA_HI = 0x4021_0000

# The pinned exception record, placed by `linker.ld` below the stack. It holds
# the five captured special registers in the capture.S layout; the scenario
# reads them back after the recovered fault.
RECORD_ADDR = 0x4009_3000
RECORD_BYTES = 0x120
RECORD_END = RECORD_ADDR + RECORD_BYTES

VECTOR_SLOTS = (
    (0x000, "sp0_sync"), (0x080, "sp0_irq"),
    (0x100, "sp0_fiq"), (0x180, "sp0_serror"),
    (0x200, "spx_sync"), (0x280, "spx_irq"),
    (0x300, "spx_fiq"), (0x380, "spx_serror"),
    (0x400, "lower_a64_sync"), (0x480, "lower_a64_irq"),
    (0x500, "lower_a64_fiq"), (0x580, "lower_a64_serror"),
    (0x600, "lower_a32_sync"), (0x680, "lower_a32_irq"),
    (0x700, "lower_a32_fiq"), (0x780, "lower_a32_serror"),
)

# Build markers in .rodata. This probe's marker is never printed; it is what
# binds the booted file to this script.
PROBE_MARKER = b"M2b frame-pool scratch probe"
FOREIGN_MARKERS = (
    b"M1 panic-path probe",
    b"M2 entry: probe complete",
    b"M3 EL0: probe complete",
    b"M3 EL0 positive probe",
    b"M2b activation",
)

A_MARKER = "0x4141414141414141"
B_MARKER = "0x4242424242424242"

PREFIX = "M2B FRAME: "
EXPECTED_LINES = (
    PREFIX + "boot ok, el=1 daif_masked=yes aff0=0",
    PREFIX + "regime active, mair_ok=yes tcr_ok=yes ttbr0_ok=yes "
             "ttbr1_zero=yes mmu_on=yes wxn_set=yes pool_unmapped=yes "
             "scratch_leaf_invalid=yes",
    PREFIX + "init A pa=0x44000000 va=0x50000000 inc=2 lease=1 zero=yes",
    PREFIX + "init B pa=0x44001000 va=0x50000000 inc=2 lease=2 zero=yes",
    PREFIX + "step1 B seed pa=0x44001000 va=0x50000000 rev=1 "
             "word=0x4242424242424242 load=0x4242424242424242",
    PREFIX + "step1 B retired rev=1",
    PREFIX + "step1 A fill pa=0x44000000 va=0x50000000 rev=2 byte=0x41 "
             "page=yes load=0x4141414141414141",
    PREFIX + "step2 A revoked lease=1 stale_reserve=StaleGrant "
             "stale_read=StaleGrant",
    PREFIX + "step2 A withdrawn rev=2 ack=yes",
    PREFIX + "step2 B remap pa=0x44001000 va=0x50000000 rev=3 perms=ro "
             "load=0x4242424242424242",
    PREFIX + "step3 B unmapped rev=3 lease=2",
    PREFIX + "step3 A scrub pa=0x44000000 bytes=4096 zero=yes",
    PREFIX + "step3 A reallocate inc=3 lease=3 old_inc=2 old_lease=1 "
             "old_revoke=StaleGrant old_receipt=UnknownReceipt "
             "old_read=NotMapped",
    PREFIX + "step3 A zero read pa=0x44000000 va=0x50000000 rev=4 perms=ro "
             "words=512 zero=yes",
    PREFIX + "probe complete, outcome=ab",
    PREFIX + "fault access withdrawn va=0x50000000 spsel=1",
)

# The seventeenth line is built by `expected_lines` because its `elr=` field is
# this image's `__m2bf_probe_read` address, read from the same ELF: the claim is
# that the recorded ELR is that label, not that the label sits at one fixed
# address. The full SPSR is pinned, flags included (see the contract's section
# 6): 0x6000_03c5 is N=0 Z=1 C=1 V=0 plus DAIF masked and EL1h, as observed.
SPSR_AT_FAULT = 0x6000_03c5

# The reviewed artifact. `run_once` refuses any other digest, so a compiler or
# code change that moves one byte of the image fails the gate instead of
# quietly redefining what "the exact lines" mean. Update it only with review.
EXPECTED_IMAGE_SHA256 = (
    "70deffeeecd0c3fcb712d56151cbabac3c27058e9d48dd65e2873054cf652666"
)


def expected_lines(probe):
    """The exact seventeen lines, with the fault ELR taken from this image."""
    return EXPECTED_LINES + (
        PREFIX + f"fault recovered esr=0x96000007 far=0x50000000 "
                 f"elr={probe:#x} spsr={SPSR_AT_FAULT:#x}",
    )
A_FILL_LINE = EXPECTED_LINES[6]
B_REMAP_LINE = EXPECTED_LINES[9]

PANIC_BANNER = "\u00a1AY KERUBA!"

# The two hand-written leaf operations, as the compiled instructions. Each
# entry is (encoding, text): the encoding pins the operands exactly, and the
# text makes a failure legible. `nop` padding is filtered; no other relaxation
# applies to these four/seven instructions.
PUBLISH_INSTRUCTIONS = [
    ("f9000001", "str x1, [x0]"),
    ("d5033a9f", "dsb ishst"),
    ("d5033fdf", "isb"),
    ("d65f03c0", "ret"),
]
WITHDRAW_INSTRUCTIONS = [
    ("d5033b9f", "dsb ish"),
    ("f900001f", "str xzr, [x0]"),
    ("d5033a9f", "dsb ishst"),
    ("d508871f", "tlbi vmalle1"),
    ("d5033b9f", "dsb ish"),
    ("d5033fdf", "isb"),
    ("d65f03c0", "ret"),
]

# The one pinned faulting instruction. ELR_EL1 is this label on the deliberate
# fault, so the handler's ELR gate and its ELR_EL1 + 4 resume both name it.
PROBE_READ_INSTRUCTIONS = [
    ("f9400000", "ldr x0, [x0]"),
    ("d65f03c0", "ret"),
]

# Atomic and single-copy-atomic memory instructions: the exclusive-monitor
# loads/stores (single and pair forms, byte/halfword variants), the LSE atomic
# memory operations of ARMv8.1 (including the byte and halfword forms of LD*,
# ST*, SWP and CAS), and the FEAT_LS64 64-byte accesses LD64B, ST64B, ST64BV
# and ST64BV0. The image uses none of them; the A/B discriminator is a single-PE
# barrier argument, not an atomic one.
EXCLUSIVE_RE = re.compile(
    r"\b(?:"
    r"ld(?:a)?x(?:p|r[bh]?)|st(?:l)?x(?:p|r[bh]?)|"
    r"ld(?:add|clr|eor|set|smax|smin|umax|umin)(?:a|al|l)?[bh]?|"
    r"st(?:add|clr|eor|set|smax|smin|umax|umin)(?:a|al|l)?[bh]?|"
    r"swp(?:a|al|l)?[bh]?|casp?(?:a|al|l)?[bh]?|ld64b|st64b(?:v0?)?"
    r")\b")
INSN_RE = re.compile(r"^([0-9a-f]+):\s+([0-9a-f]{8})\s+(\S+)(.*)$")
LABEL_RE = re.compile(r"^([0-9a-f]+) <(\S+)>:$|^([0-9a-f]+) <(\S+)>:")

EXIT_OK, EXIT_FAIL, EXIT_TIMEOUT, EXIT_ENV = 0, 1, 2, 3
EXIT_USAGE = 4


class Parser(argparse.ArgumentParser):
    """A usage error must not be reported as the timeout exit code (2)."""

    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: error: {message}", file=sys.stderr)
        raise SystemExit(EXIT_USAGE)


def env_problem(message):
    print(f"m2b-frame-smoke: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


# --- ELF and disassembly helpers -------------------------------------------

SECTION_HEADER = struct.Struct("<IIQQQQIIQQ")
SHT_NOBITS = 8


def load_segments(image):
    """PT_LOAD (vaddr, filesz, memsz, offset) tuples of an already-read ELF."""
    header = smoke.ELF_HEADER.unpack_from(image, 16)
    e_phoff, e_phentsize, e_phnum = header[4], header[8], header[9]
    loads = []
    for index in range(e_phnum):
        fields = smoke.PROGRAM_HEADER.unpack_from(
            image, e_phoff + index * e_phentsize)
        p_type, p_offset, p_vaddr = fields[0], fields[2], fields[3]
        p_filesz, p_memsz = fields[5], fields[6]
        if p_type == smoke.PT_LOAD:
            loads.append((p_vaddr, p_filesz, p_memsz, p_offset))
    return loads


def section_records(image):
    """[(name, type, flags, address, offset, size)] from the section headers.

    `sections` keeps the three fields its callers ask for; the executable-unit
    scan also needs `sh_flags`, to know which sections are code.
    """
    header = smoke.ELF_HEADER.unpack_from(image, 16)
    e_shoff, e_shentsize, e_shnum = header[5], header[10], header[11]
    e_shstrndx = header[12]
    if e_shoff == 0 or e_shnum == 0:
        return []
    raw = [SECTION_HEADER.unpack_from(image, e_shoff + index * e_shentsize)
           for index in range(e_shnum)]
    if e_shstrndx >= len(raw):
        return []
    names_offset = raw[e_shstrndx][4]
    records = []
    for fields in raw:
        sh_name, sh_type, sh_flags, sh_addr, sh_offset = fields[:5]
        sh_size = fields[5]
        end = image.find(b"\0", names_offset + sh_name)
        name = image[names_offset + sh_name:end].decode("ascii", "replace")
        records.append((name, sh_type, sh_flags, sh_addr, sh_offset, sh_size))
    return records


def sections(image):
    """{name: (sh_type, sh_addr, sh_size)} from the section header table."""
    return {name: (kind, addr, size)
            for name, kind, _flags, addr, _offset, size in section_records(image)}


# --- Every executable unit, decoded -----------------------------------------
#
# The atomic scan covers the image's pinned executable section. In the clean
# image that section is exactly the executable extent (only PAGE_KERNEL_TEXT
# clears PXN); the panic image runs with the MMU off, where the whole loaded
# image is executable - a boundary docs/m2b-frame-pool.md section 6 states. A
# linked image can hold data inside its executable section: this one's literal
# pool is what `llvm-objdump` renders as `.word` at 0x4008_0050..0x4008_1000. So
# the scan enumerates every 4-byte unit of the pinned section the section table
# must agree with, not the disassembler's choice of what to print as an
# instruction - and decodes each `.word` back to an
# instruction before matching it. No unit is exempt, and nothing here claims one
# unreachable: control flow in these images includes `br`/`blr` through addresses
# held in `.data` and `.rodata`, which this tooling cannot resolve (see
# docs/m2b-frame-pool.md section 6 for why that argument is not available).

SHT_PROGBITS = 1
SHT_REL, SHT_RELA = 9, 4
SHF_EXECINSTR = 0x4
VECTOR_TABLE_BYTES = 0x800

# One rendered unit: address, then either an 8-digit instruction encoding or the
# four space-separated bytes of a data directive, then the mnemonic or directive
# and its operands. `llvm-objdump` right-aligns the address column of a small
# object, so leading whitespace is normal and not a defect.
UNIT_RE = re.compile(
    r"^\s*([0-9a-f]+):\s+([0-9a-f]{8}|(?:[0-9a-f]{2} ){3}[0-9a-f]{2})"
    r"\s+(\S+)(?:\s+(.*))?$")

# Mnemonics whose operand names a control-flow destination. `br`, `blr`, `ret`
# take the target from a register, and `adr`/`adrp` do not transfer control, so
# none of those is a direct branch here.
DIRECT_BRANCHES = ("b", "bl", "cbz", "cbnz", "tbz", "tbnz")

# A direct branch's destination is the last operand `llvm-objdump` prints:
# `0x4008_0050` or, when it can name one, `0x4008_0050 <symbol+0x4>`. Anchoring
# at the end of the operand string keeps a bit number such as `#0x3` in a `tbz`
# out of the match, and does not depend on the symbol annotation being present.
BRANCH_TARGET_RE = re.compile(r"(0x[0-9a-f]+)(?: <[^>]*>)?$")


def direct_branch(mnemonic):
    """Does this mnemonic name its branch destination as an operand?"""
    return mnemonic in DIRECT_BRANCHES or mnemonic.startswith("b.")


def executable_units(elf, image, expected=EXEC_SECTION):
    """Every 4-byte unit of the image's one pinned executable section.

    Returns `(instructions, words, problems)`: `instructions` maps an address to
    its `(mnemonic, operands)`, `words` is the address-ordered list of
    `(address, value)` for the units `llvm-objdump` renders as `.word` (data
    inside the executable section), and `problems` names every coverage failure.

    `expected` is the `(name, address, size)` the linker script places, and the
    executable sections in the table must be exactly that one. Otherwise the
    scan would follow whatever claims `SHF_EXECINSTR`: clearing the flag would
    shrink what "every unit" means, and a second section would widen it, with no
    check noticing either.

    That section's whole 4-byte grid has to be rendered exactly once. A unit the
    disassembler elides as `...` (which the `-z` this asks for disables), a
    missing or repeated unit, a unit rendered outside the section, a section that
    is not file-backed or not a whole number of units, a relocation section and
    any directive other than `.word` are problems: a unit must not be able to
    leave this scan by being rendered as something the matcher does not read, and
    a rendered unit the scan cannot place is refused rather than dropped.
    """
    try:
        records = section_records(image)
    except (struct.error, IndexError) as error:
        return {}, [], [f"cannot read section headers: {error}"]
    executable = [(name, addr, size) for name, kind, flags, addr, _offset, size
                  in records if kind == SHT_PROGBITS and flags & SHF_EXECINSTR]
    if not executable:
        return {}, [], ["no SHT_PROGBITS executable section to scan"]
    problems = []
    if expected is not None and [expected] != executable:
        name, addr, size = expected
        found = ", ".join(f"({found_name!r}, {found_addr:#x}, {found_size:#x})"
                          for found_name, found_addr, found_size in executable)
        problems.append(f"the executable sections are [{found}], not the "
                        f"pinned {name!r} at {addr:#x} of {size:#x} bytes")
    for name, kind, _flags, _addr, _offset, _size in records:
        if kind in (SHT_REL, SHT_RELA):
            problems.append(
                f"section {name!r} holds relocations, so an executable unit "
                "could be rebound after this scan")
    loads = load_segments(image)
    for _name, addr, size in executable:
        if size % 4:
            problems.append(f"the executable section at {addr:#x} is {size:#x} "
                            "bytes, not a whole number of 4-byte units")
        if not any(base <= addr and addr + size <= base + filesz
                   for base, filesz, _memsz, _offset in loads):
            problems.append(f"the executable section at {addr:#x} is not "
                            "file-backed, so the bytes on disk are not the ones "
                            "that load")

    output = rust_tools.llvm_tool_output("llvm-objdump", ["-d", "-z", elf])
    if any(line.strip() == "..." for line in output.splitlines()):
        problems.append("the disassembly elides units as `...`, so the "
                        "executable section is not fully rendered")
    rendered = {}
    for line in output.splitlines():
        unit = UNIT_RE.match(line)
        if unit is None:
            continue
        address = int(unit.group(1), 16)
        if address in rendered:
            problems.append(f"unit {address:#x} is rendered more than once")
            continue
        rendered[address] = (unit.group(2), unit.group(3),
                             " ".join((unit.group(4) or "").split()))
    for _name, addr, size in executable:
        missing = [addr + offset for offset in range(0, size, 4)
                   if addr + offset not in rendered]
        if missing:
            shown = ", ".join(f"{address:#x}" for address in missing[:3])
            problems.append(f"executable section at {addr:#x}: {len(missing)} of "
                            f"{size // 4} units are not rendered ({shown})")

    inside = [(addr, addr + size) for _name, addr, size in executable]
    outside = {address for address in rendered
               if not any(lo <= address < hi for lo, hi in inside)}
    if outside:
        shown = ", ".join(f"{address:#x}" for address in sorted(outside)[:3])
        problems.append(f"{len(outside)} rendered units lie outside the "
                        f"executable section ({shown}), so this scan cannot "
                        "classify them")

    instructions, words = {}, []
    for address in sorted(rendered):
        if address in outside:
            continue
        encoding, mnemonic, operands = rendered[address]
        if mnemonic == ".word":
            try:
                value = int(operands, 16)
            except ValueError:
                problems.append(f"{address:#x}: `.word` operand {operands!r} is "
                                "not a hexadecimal value")
                continue
            if struct.pack("<I", value).hex() != encoding.replace(" ", ""):
                problems.append(f"{address:#x}: the rendered bytes {encoding!r} "
                                f"disagree with the value {value:#010x}")
                continue
            words.append((address, value))
        elif mnemonic.startswith("."):
            problems.append(f"{address:#x}: directive {mnemonic} is not a unit "
                            "this scan can classify")
        else:
            instructions[address] = (mnemonic, operands)
    return instructions, words, problems


def decode_words(values):
    """`(mnemonic, operands)` for each 32-bit value, decoded as instructions.

    The pinned `llvm-objcopy` turns the values into a bare object whose `.text`
    is exactly those bytes, and the pinned `llvm-objdump -d -z` decodes it, so a
    data word is read by the same disassembler and matched by the same pattern
    as an instruction. The answer must be one instruction per value, in order:
    a short or shifted decode raises rather than leaving words unmatched.
    """
    if not values:
        return []
    objcopy, problem = rust_tools.llvm_tool("llvm-objcopy")
    if problem is not None:
        raise rust_tools.ToolProblem(problem)
    with tempfile.TemporaryDirectory() as scratch:
        blob = os.path.join(scratch, "words.bin")
        obj = os.path.join(scratch, "words.o")
        with open(blob, "wb") as handle:
            handle.write(b"".join(value.to_bytes(4, "little") for value in values))
        _output, problem = rust_tools.tool_stdout(objcopy, [
            "--input-target=binary", "--output-target=elf64-littleaarch64",
            "--rename-section=.data=.text,code", blob, obj])
        if problem is not None:
            raise rust_tools.ToolProblem(f"`llvm-objcopy`: {problem}")
        dump = rust_tools.llvm_tool_output("llvm-objdump", ["-d", "-z", obj])
    decoded = []
    for line in dump.splitlines():
        unit = UNIT_RE.match(line)
        if unit is None:
            continue
        if int(unit.group(1), 16) != 4 * len(decoded):
            raise ValueError("the decoded words are not at four-byte strides")
        decoded.append((unit.group(3), " ".join((unit.group(4) or "").split())))
    if len(decoded) != len(values):
        raise ValueError(f"decoded {len(decoded)} instructions for "
                         f"{len(values)} words")
    return decoded


def named_by(instructions, address):
    """Addresses of instructions that name `address` as an operand, not branches.

    `llvm-objdump` prints a literal load's target in full - this image's
    `ldr x1, 0x40080050 <_start+0x50>` - so the address appears as written. A
    direct branch also names its destination and is excluded here, because
    branching to a word is its own, separate error.
    """
    token = re.compile(rf"(?<![0-9a-f]){address:#x}(?![0-9a-f])")
    return [source for source, (mnemonic, operands)
            in sorted(instructions.items())
            if not direct_branch(mnemonic) and token.search(operands)]


def executable_word_errors(elf, image, vectors_addr=VECTORS_ADDR,
                           section=EXEC_SECTION):
    """The whole executable section, decoded: no atomic RMW, no stray data.

    Holds as one place for both images, which link the same literal pool:

    * every instruction unit and every decoded `.word` is matched against the
      three closed atomic families `EXCLUSIVE_RE` enumerates;
    * every direct branch (`b`, `bl`, `b.<cond>`, `cbz`, `cbnz`, `tbz`, `tbnz`)
      must land on a rendered instruction, so a branch into a `.word` is refused;
    * no `.word` may sit inside the 2 KiB vector table, whose units are slot code
      and nothing else;
    * a word the pinned disassembler cannot decode (`<unknown>`) must be named as
      an operand by an instruction of the same section - this image's `ldr`
      literals - so an undecodable word nothing in the image accounts for is
      refused instead of being passed as "data";
    * `section` pins the extent this scan covers and `executable_units`' coverage
      problems stand as they are; docs/m2b-frame-pool.md section 6 states where
      that extent equals executable memory and where it does not.

    `<unknown>` is not a classification. The disassembler's ignorance says
    nothing about the bits, so such a word passes only when some instruction
    names it, and even then the closed family list is what was checked: an
    encoding newer than the pinned toolchain decodes to `<unknown>` and would
    pass, exactly as an instruction the same toolchain does not know would. A
    word that decodes to `udf` is different - that is a valid encoding, so it is
    an instruction that the family list says is not atomic.
    """
    instructions, words, problems = executable_units(elf, image, expected=section)
    problems = list(problems)
    for address in sorted(instructions):
        mnemonic, operands = instructions[address]
        text = f"{mnemonic} {operands}".strip()
        if EXCLUSIVE_RE.match(text):
            problems.append(f"instruction at {address:#x} is {text!r}, an "
                            "atomic RMW encoding")
    table_lo, table_hi = vectors_addr, vectors_addr + VECTOR_TABLE_BYTES
    for address, _value in words:
        if table_lo <= address < table_hi:
            problems.append(f"non-instruction word at {address:#x} is inside "
                            f"the vector table at {table_lo:#x}")
    if words:
        try:
            decoded = decode_words([value for _address, value in words])
        except (rust_tools.ToolProblem, ValueError) as error:
            problems.append(f"the non-instruction words cannot be decoded: {error}")
        else:
            for (address, _value), (mnemonic, operands) in zip(words, decoded):
                text = f"{mnemonic} {operands}".strip()
                if EXCLUSIVE_RE.match(text):
                    problems.append(f"non-instruction word at {address:#x} "
                                    f"decodes as atomic RMW {text!r}")
                elif mnemonic == "<unknown>" and not named_by(instructions, address):
                    problems.append(
                        f"non-instruction word at {address:#x} decodes as "
                        "<unknown>, and no instruction names it, so nothing in "
                        "the image accounts for it as a literal")
    word_addresses = {address for address, _value in words}
    for address in sorted(instructions):
        mnemonic, operands = instructions[address]
        if not direct_branch(mnemonic):
            continue
        target = BRANCH_TARGET_RE.search(operands)
        if target is None:
            problems.append(f"instruction at {address:#x} is {mnemonic} with no "
                            f"destination operand ({operands!r})")
            continue
        destination = int(target.group(1), 16)
        if destination in word_addresses:
            problems.append(f"instruction at {address:#x} branches to "
                            f"{destination:#x}, a non-instruction word")
        elif destination not in instructions:
            problems.append(f"instruction at {address:#x} branches to "
                            f"{destination:#x}, which is not a rendered unit")
    return problems


def symbols(elf):
    """Defined symbols as {name: address}; duplicates reported separately.

    `llvm-nm` is the one installed beside the compiler cargo would run, chosen
    by `scripts/rust_tools.py`; a lookup or a run that cannot answer raises
    `rust_tools.ToolProblem` rather than returning nothing.
    """
    output = rust_tools.llvm_tool_output("llvm-nm", [elf])
    found, duplicates = {}, set()
    for line in output.splitlines():
        fields = line.split()
        if len(fields) != 3:
            continue
        address, kind, name = fields
        if kind.lower() not in ("t", "d", "b", "r", "o", "f", "g"):
            continue
        try:
            value = int(address, 16)
        except ValueError:
            continue
        if name in found:
            duplicates.add(name)
        found[name] = value
    return found, duplicates


def instruction_blocks(elf, zeroes=False):
    """Disassembly grouped by symbol label.

    Same tool selection and failure rule as `symbols`: the `llvm-objdump` of the
    compiler cargo would run, and `rust_tools.ToolProblem` when it cannot answer.

    `zeroes` adds `-z`, which stops `llvm-objdump` collapsing a run of zero bytes
    into `...`. The image's alignment words are zero bytes, so a check that needs
    to see them (rather than merely not see any instruction there) must ask for
    them; without `-z` they are invisible and a padding rule is vacuous.
    """
    disassembly = rust_tools.llvm_tool_output(
        "llvm-objdump", ["-d", "-z", elf] if zeroes else ["-d", elf])
    blocks, current = {}, None
    for line in disassembly.splitlines():
        label = LABEL_RE.match(line)
        if label:
            current = label.group(2) or label.group(4)
            blocks.setdefault(current, [])
            continue
        insn = INSN_RE.match(line)
        if insn and current is not None:
            blocks[current].append((int(insn.group(1), 16), insn.group(2),
                                    insn.group(3), insn.group(4)))
    return disassembly, blocks


def instruction_sequence(instructions):
    """(encoding, "mnemonic operands") with `nop` padding removed.

    `llvm-objdump` appends a `// =value` comment to some `mov`/`movk` lines; it
    is a rendering, not an operand, so it is dropped before comparison.
    """
    found = []
    for _addr, encoding, mnemonic, operands in instructions:
        if mnemonic == "nop":
            continue
        text = " ".join(operands.split("//")[0].split())
        found.append((encoding, f"{mnemonic} {text}" if text else mnemonic))
    return found


# The stored/restored GPR encodings of the handler's 0x120-byte frame. They are
# constant because the frame layout is, independent of where the image links.
STP_SAVE = ("a90007e0", "a9010fe2", "a90217e4", "a9031fe6", "a90427e8",
            "a9052fea", "a90637ec", "a9073fee", "a90847f0", "a9094ff2",
            "a90a57f4", "a90b5ff6", "a90c67f8", "a90d6ffa", "a90e77fc")
LDP_RESTORE = ("a94007e0", "a9410fe2", "a94217e4", "a9431fe6", "a94427e8",
               "a9452fea", "a94637ec", "a9473fee", "a94847f0", "a9494ff2",
               "a94a57f4", "a94b5ff6", "a94c67f8", "a94d6ffa", "a94e77fc")
SPECIAL_SAVE = (("d5384100", "mrs x0, SP_EL0", "f9007fe0", "str x0, [sp, #0xf8]"),
                ("d5384020", "mrs x0, ELR_EL1", "f90083e0", "str x0, [sp, #0x100]"),
                ("d5384000", "mrs x0, SPSR_EL1", "f90087e0", "str x0, [sp, #0x108]"),
                ("d5385200", "mrs x0, ESR_EL1", "f9008be0", "str x0, [sp, #0x110]"),
                ("d5386000", "mrs x0, FAR_EL1", "f9008fe0", "str x0, [sp, #0x118]"))
RECORD_SAVE = (("f9407fe0", "ldr x0, [sp, #0xf8]", "f9007c20", "str x0, [x1, #0xf8]"),
               ("f94083e0", "ldr x0, [sp, #0x100]", "f9008020", "str x0, [x1, #0x100]"),
               ("f94087e0", "ldr x0, [sp, #0x108]", "f9008420", "str x0, [x1, #0x108]"),
               ("f9408be0", "ldr x0, [sp, #0x110]", "f9008820", "str x0, [x1, #0x110]"),
               ("f9408fe0", "ldr x0, [sp, #0x118]", "f9008c20", "str x0, [x1, #0x118]"))

# The exception kind each terminal slot hands to `m2bf_unexpected`; the
# current-EL SP_ELx synchronous slot is the one recoverable route.
VECTOR_KINDS = {slot: kind for _offset, slot, kind in (
    (0x000, "sp0_sync", 0), (0x080, "sp0_irq", 1),
    (0x100, "sp0_fiq", 2), (0x180, "sp0_serror", 3),
    (0x280, "spx_irq", 5), (0x300, "spx_fiq", 6), (0x380, "spx_serror", 7),
    (0x400, "lower_a64_sync", 8), (0x480, "lower_a64_irq", 9),
    (0x500, "lower_a64_fiq", 10), (0x580, "lower_a64_serror", 11),
    (0x600, "lower_a32_sync", 12), (0x680, "lower_a32_irq", 13),
    (0x700, "lower_a32_fiq", 14), (0x780, "lower_a32_serror", 15))}


def expected_linked_handler():
    """The recoverable handler as the linked image must contain it.

    Entries are `(encoding, "mnemonic operands")`; `None` marks a value the
    linker decides (the `adr`/branch displacements depend on the final layout),
    and the indices of those instructions are returned so the caller can check
    their targets by address. The gate constants and the frame offsets are
    pinned here, not read from the image.
    """
    sequence = [("d10483ff", "sub sp, sp, #0x120")]
    for pair, encoding in enumerate(STP_SAVE):
        low = 2 * pair
        text = "stp x%d, x%d, [sp%s]" % (
            low, low + 1, "" if low == 0 else ", #0x%x" % (8 * low))
        sequence.append((encoding, text))
    sequence.append(("f9007bfe", "str x30, [sp, #0xf0]"))
    for mrs_encoding, mrs_text, str_encoding, str_text in SPECIAL_SAVE:
        sequence.append((mrs_encoding, mrs_text))
        sequence.append((str_encoding, str_text))
    adr_record = len(sequence)
    sequence.append((None, None))
    for ldr_encoding, ldr_text, str_encoding, str_text in RECORD_SAVE:
        sequence.append((ldr_encoding, ldr_text))
        sequence.append((str_encoding, str_text))
    sequence += [("d28000e0", "mov x0, #0x7"),
                 ("f2b2c000", "movk x0, #0x9600, lsl #16"),
                 ("d5385202", "mrs x2, ESR_EL1"),
                 ("eb00005f", "cmp x2, x0"),
                 ("54000401", None)]
    sequence += [("d2800000", "mov x0, #0x0"),
                 ("f2aa0000", "movk x0, #0x5000, lsl #16"),
                 ("d5386002", "mrs x2, FAR_EL1"),
                 ("eb00005f", "cmp x2, x0"),
                 ("54000361", None)]
    adr_probe = len(sequence)
    sequence.append((None, None))
    sequence += [("d5384020", "mrs x0, ELR_EL1"),
                 ("eb02001f", "cmp x0, x2"),
                 ("540002c1", None)]
    sequence += [("d5384020", "mrs x0, ELR_EL1"),
                 ("91001000", "add x0, x0, #0x4"),
                 ("d5184020", "msr ELR_EL1, x0")]
    for pair, encoding in enumerate(LDP_RESTORE):
        low = 2 * pair
        text = "ldp x%d, x%d, [sp%s]" % (
            low, low + 1, "" if low == 0 else ", #0x%x" % (8 * low))
        sequence.append((encoding, text))
    sequence += [("f9407bfe", "ldr x30, [sp, #0xf0]"),
                 ("910483ff", "add sp, sp, #0x120"),
                 ("d69f03e0", "eret"),
                 ("d2800200", "mov x0, #0x10"),
                 (None, None)]
    return sequence, {"adr_record": adr_record, "adr_probe": adr_probe}


TARGET_AT = re.compile(r"(0x[0-9a-f]+) <(\S+)>$")


def vector_slot_errors(blocks, found):
    """Every slot is the fail-stop, except one branch at 0x200."""
    errors = []
    fail_stop = found.get("m2bf_unexpected")
    handler = found.get("__m2bf_spx_sync_handler")
    for offset, slot in VECTOR_SLOTS:
        block = blocks.get(f"__m2bf_vector_{slot}")
        if not block:
            errors.append(f"no disassembly block for vector slot {slot}")
            continue
        sequence = instruction_sequence(block)
        if offset == 0x200:
            if len(sequence) != 1 or not sequence[0][1].startswith("b "):
                errors.append(f"vector slot {slot} is {sequence!r}, not one branch")
                continue
            if handler is None:
                errors.append("the handler symbol is missing")
                continue
            match = TARGET_AT.search(sequence[0][1])
            if (not match or int(match.group(1), 16) != handler
                    or match.group(2) != "__m2bf_spx_sync_handler"):
                errors.append(f"vector slot {slot} is {sequence[0][1]!r}, not a branch "
                              f"to the handler at {handler:#x}")
            continue
        kind = VECTOR_KINDS[slot]
        expected = (f"{(0xd2800000 | kind << 5):08x}", f"mov x0, #{kind:#x}")
        if len(sequence) != 2 or not sequence[1][1].startswith("b "):
            errors.append(f"vector slot {slot} is {sequence!r}, not 'mov; b'")
            continue
        if sequence[0] != expected:
            errors.append(f"vector slot {slot} starts with {sequence[0]!r}, not {expected!r}")
        match = TARGET_AT.search(sequence[1][1])
        if (fail_stop is None or not match or int(match.group(1), 16) != fail_stop
                or match.group(2) != "m2bf_unexpected"):
            errors.append(f"vector slot {slot} does not branch to the fail-stop")
    return errors


def handler_errors(blocks, found):
    """The linked recoverable handler is exactly the capture/gate/resume sequence."""
    errors = []
    block = blocks.get("__m2bf_spx_sync_handler")
    if not block:
        return ["no disassembly block for __m2bf_spx_sync_handler"]
    actual = instruction_sequence(block)
    expected, special = expected_linked_handler()
    if len(actual) != 75 or len(expected) != 75:
        errors.append(f"the handler is {len(actual)} instructions, not the 75 of the "
                      f"capture/gate/resume sequence ({len(expected)} pinned)")
    for index, (encoding, text) in enumerate(expected):
        if index >= len(actual):
            break
        if encoding is not None and actual[index][0] != encoding:
            errors.append(f"handler instruction {index} encodes {actual[index][0]}, not "
                          f"{encoding}")
        if text is not None and actual[index][1] != text:
            errors.append(f"handler instruction {index} is {actual[index][1]!r}, not {text!r}")
    addresses = [addr for addr, _encoding, mnemonic, _operands in block if mnemonic != "nop"]
    if len(addresses) != len(actual):
        # The target checks below address instructions by index, so a divergence
        # must fail loudly, not quietly disable them.
        errors.append(f"the handler block has {len(addresses)} addresses for "
                      f"{len(actual)} non-nop instructions; the branch-target "
                      f"checks cannot be indexed")
        addresses = None

    # The linker-decided instructions: the record base, the pinned fault site,
    # and the three gate branches plus the fail-stop that all leave for the
    # final two-instruction block.
    record = found.get("__m2bf_exception_record")
    probe = found.get("__m2bf_probe_read")
    for label, index in (("adr_record", special["adr_record"]),
                         ("adr_probe", special["adr_probe"])):
        if index >= len(actual):
            errors.append(f"the pinned {label} index {index} is outside the "
                          f"{len(actual)}-instruction handler")
    if record is not None and special["adr_record"] < len(actual):
        match = TARGET_AT.search(actual[special["adr_record"]][1])
        if (not match or int(match.group(1), 16) != RECORD_ADDR
                or match.group(2) not in ("__m2bf_record", "__m2bf_exception_record")):
            errors.append(f"the handler's record base is {actual[special['adr_record']]!r}, "
                          f"not the pinned {RECORD_ADDR:#x}")
    if probe is not None and special["adr_probe"] < len(actual):
        match = TARGET_AT.search(actual[special["adr_probe"]][1])
        if (not match or int(match.group(1), 16) != probe
                or match.group(2) != "__m2bf_probe_read"):
            errors.append(f"the handler's ELR gate compares against "
                          f"{actual[special['adr_probe']]!r}, not {probe!r}")
    if addresses is not None:
        fail_stop = addresses[-2]
        for index, (_encoding, text) in enumerate(actual):
            if text.startswith("b.ne"):
                match = TARGET_AT.search(text)
                if not match or int(match.group(1), 16) != fail_stop:
                    errors.append(f"handler instruction {index} ({text!r}) does not "
                                  f"branch to the fail-stop at {fail_stop:#x}")
        match = TARGET_AT.search(actual[-1][1])
        unexpected = found.get("m2bf_unexpected")
        if (unexpected is None or not match or int(match.group(1), 16) != unexpected
                or match.group(2) != "m2bf_unexpected"):
            errors.append("the handler does not end at the fail-stop branch")

    # Nothing else may be a return, a call, a software exception, an unknown
    # system-register write or SIMD/FP state.
    forbidden = {"ret", "bl", "blr", "br", "svc", "hvc", "smc", "brk", "sys", "sysl"}
    for index, (_encoding, text) in enumerate(actual):
        mnemonic = text.split(" ", 1)[0]
        if mnemonic in forbidden:
            errors.append(f"handler instruction {index} is {text!r}, which it must not contain")
        if mnemonic == "msr" and not text.startswith("msr ELR_EL1, x0"):
            errors.append(f"handler instruction {index} is {text!r}, not the one ELR fixup")
        if re.search(r"(?:^|[\s,])([qvds][0-9]+)\b", text):
            errors.append(f"handler instruction {index} touches a SIMD/FP register: {text!r}")
    erets = [index for index, (_encoding, text) in enumerate(actual) if text.startswith("eret")]
    if len(erets) != 1 or erets[0] != len(actual) - 3:
        errors.append(f"the handler's 'eret' positions are {erets}, not exactly one "
                      "before the fail-stop block")
    return errors


def check_image(path):
    """Static ELF, layout, provenance and disassembly checks for the image.

    Returns `(errors, symbols)`: the symbol map is the one the checks resolved,
    so the caller builds the fault-ELR oracle from the same read.
    """
    found = {}
    errors = list(smoke.verify_elf(path))
    with open(path, "rb") as handle:
        image = handle.read()
    if errors:
        return errors, found

    # --- Provenance. -------------------------------------------------------
    if PROBE_MARKER not in image:
        errors.append(f"{path}: lacks {PROBE_MARKER!r}, so it is not the M2b "
                      "frame-pool probe image")
    for foreign in FOREIGN_MARKERS:
        if foreign in image:
            errors.append(f"{path}: contains {foreign!r}, so it is another "
                          "milestone's image")

    # --- Pinned segment layout. --------------------------------------------
    loads = load_segments(image)
    if len(loads) != 4:
        errors.append(f"{path}: {len(loads)} PT_LOADs, expected exactly 4")
    # (vaddr, filesz or None, memsz). Both RW and tables segments are
    # zero-initialised, so file size is not part of their contract; the tables
    # segment is separately required to be SHT_NOBITS below.
    expected = [
        (IMAGE_BASE, TEXT_END - IMAGE_BASE, TEXT_END - IMAGE_BASE),
        (RO_BASE, RW_LO - RO_BASE, RW_LO - RO_BASE),
        (RW_LO, None, IMAGE_END - RW_LO),
        (TABLES_LO, 0, TABLES_SIZE),
    ]
    by_vaddr = {}
    for vaddr, filesz, memsz, _off in loads:
        if vaddr in by_vaddr:
            errors.append(f"{path}: duplicate PT_LOAD at {vaddr:#x}")
        by_vaddr[vaddr] = (filesz, memsz)
    for vaddr, filesz, memsz in expected:
        found = by_vaddr.get(vaddr)
        if found is None:
            errors.append(f"{path}: no PT_LOAD at {vaddr:#x} (found "
                          f"{sorted(by_vaddr)!r})")
            continue
        actual_filesz, actual_memsz = found
        if (actual_memsz != memsz or actual_filesz > actual_memsz
                or (filesz is not None and actual_filesz != filesz)):
            errors.append(f"{path}: PT_LOAD at {vaddr:#x} is {found!r} "
                          f"(filesz, memsz), expected ({filesz!r}, {memsz:#x})")
    for vaddr in sorted(set(by_vaddr) - {segment[0] for segment in expected}):
        errors.append(f"{path}: unexpected PT_LOAD at {vaddr:#x}")

    # --- The tables are a NOBITS five-page window in the arena. -------------
    try:
        table_section = sections(image).get(".m2bf_tables")
    except (struct.error, IndexError) as error:
        errors.append(f"{path}: cannot read section headers: {error}")
        table_section = None
    if table_section is None:
        errors.append(f"{path}: no .m2bf_tables section")
    else:
        sh_type, sh_addr, sh_size = table_section
        if (sh_type, sh_addr, sh_size) != (SHT_NOBITS, TABLES_LO, TABLES_SIZE):
            errors.append(f"{path}: .m2bf_tables is "
                          f"(type {sh_type}, {sh_addr:#x}, {sh_size:#x}), "
                          f"expected (SHT_NOBITS, {TABLES_LO:#x}, "
                          f"{TABLES_SIZE:#x})")
    # --- The executable section is the one the scan enumerates. -------------
    executable = sections(image).get(EXEC_SECTION[0])
    expected_executable = (SHT_PROGBITS, EXEC_SECTION[1], EXEC_SECTION[2])
    if executable != expected_executable:
        errors.append(f"{path}: {EXEC_SECTION[0]} is {executable!r}, expected "
                      f"{expected_executable!r} (PROGBITS, address, size)")
    for name in (".m2bf_bss", ".m2bf_stack"):
        section = sections(image).get(name)
        if section is None or section[0] != SHT_NOBITS:
            errors.append(f"{path}: {name} is not a NOBITS section")
    if TABLES_LO + TABLES_SIZE > TABLES_ARENA_HI:
        errors.append(f"{path}: the tables leave the arena below {TABLES_ARENA_HI:#x}")

    # --- The exception record is one pinned NOBITS object below the stack. --
    record_section = sections(image).get(".m2bf_record")
    if record_section is None:
        errors.append(f"{path}: no .m2bf_record section")
    elif record_section != (SHT_NOBITS, RECORD_ADDR, RECORD_BYTES):
        errors.append(f"{path}: .m2bf_record is {record_section!r}, expected "
                      f"(SHT_NOBITS, {RECORD_ADDR:#x}, {RECORD_BYTES:#x})")
    if RECORD_END > STACK_LO:
        errors.append(f"{path}: the exception record ends at {RECORD_END:#x}, "
                      f"past the stack at {STACK_LO:#x}")

    # --- Symbols at their contractual addresses. ---------------------------
    try:
        found, duplicates = symbols(path)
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
    want("__m2bf_tables", TABLES_LO)
    want("__m2bf_tables_end", TABLES_LO + TABLES_SIZE)
    want("__m2bf_record", RECORD_ADDR)
    want("__m2bf_record_end", RECORD_END)
    want("__m2bf_exception_record", RECORD_ADDR)
    for name in ("__m2bf_publish_leaf", "__m2bf_withdraw_leaf",
                 "__m2bf_enable_mmu", "keruba_kernel_main", "m2bf_unexpected",
                 "m2bf_mmu_already_on", "__m2bf_spx_sync_handler",
                 "__m2bf_probe_read"):
        if name not in found:
            errors.append(f"{path}: symbol {name!r} is missing")

    # --- Disassembly: the reviewed leaf sequences, no atomic RMW. ----------
    try:
        _, blocks = instruction_blocks(path)
    except rust_tools.ToolProblem as problem:
        errors.append(f"{path}: cannot disassemble using the compiler's LLVM "
                      f"tools: {problem}")
        return errors, found
    try:
        problems = executable_word_errors(path, image)
    except rust_tools.ToolProblem as problem:
        errors.append(f"{path}: cannot disassemble using the compiler's LLVM "
                      f"tools: {problem}")
        return errors, found
    except (ValueError, struct.error, IndexError) as error:
        problems = [f"cannot enumerate the executable units: {error}"]
    errors.extend(f"{path}: {problem}" for problem in problems)

    for name, wanted in (("__m2bf_publish_leaf", PUBLISH_INSTRUCTIONS),
                         ("__m2bf_withdraw_leaf", WITHDRAW_INSTRUCTIONS),
                         ("__m2bf_probe_read", PROBE_READ_INSTRUCTIONS)):
        instructions = blocks.get(name)
        if not instructions:
            errors.append(f"{path}: no disassembly block for {name}")
            continue
        sequence = instruction_sequence(instructions)
        if sequence != wanted:
            errors.append(f"{path}: {name} is {sequence!r}, expected {wanted!r}")

    # --- The vector table and the one recoverable handler. -----------------
    errors.extend(f"{path}: {problem}"
                  for problem in vector_slot_errors(blocks, found))
    errors.extend(f"{path}: {problem}"
                  for problem in handler_errors(blocks, found))
    return errors, found


# --- Rejection evidence -----------------------------------------------------
#
# Five planted defects in the executable section's data words: the units the
# scan used to skip because the disassembler rendered them as `.word`. Each row
# patches a scratch copy of the built artifact - no second build and no boot -
# and requires the image check to refuse it for the stated reason. The addresses
# are the image's own, read from the units it enumerates, so a row whose base
# image or layout no longer provides its unit is an error rather than a no-op.
# The last word row plants a value the pinned disassembler cannot decode in a
# word no instruction names, which is the `<unknown>` rule's own failing case.

WORD_MUTATIONS = [
    # (name, index into the word list, planted encoding, expected phrase)
    ("the LSE atomic `ldadd x1, x2, [x3]` in the stack-top word", 0,
     0xf821_0062, "decodes as atomic RMW"),
    ("the exclusive-monitor load `ldxr x2, [x3]` in the first zero word", 1,
     0xc85f_7c62, "decodes as atomic RMW"),
    ("the FEAT_LS64 load `ld64b x2, [x3]` in the BSS-start word", 2,
     0xf83f_d062, "decodes as atomic RMW"),
    ("the undecodable word `0xdeadbeef` in a word no instruction names", 3,
     0xdead_beef, "no instruction names it"),
    ("a direct branch into the stack-top word", None, None,
     "a non-instruction word"),
]


def patch_word(image, loads, vaddr, word):
    """`image` with the four bytes at `vaddr` replaced by `word`."""
    for base, filesz, _memsz, offset in loads:
        if base <= vaddr and vaddr + 4 <= base + filesz:
            at = offset + (vaddr - base)
            return image[:at] + word.to_bytes(4, "little") + image[at + 4:]
    raise ValueError(f"{vaddr:#x} is not file-backed")


def word_mutation_errors(elf, args, check=None, section=EXEC_SECTION):
    """Plant each word defect and require `check` to refuse it as stated.

    `check` is the audit under test: this module's `check_image` for the clean
    image, `terminal_smoke.check_image` for the panic image, which links the same
    literal pool but has its own contract and its own pinned `section`. A base
    image whose units are not clean has nothing to demonstrate; a row whose word
    or branch source is missing is a failure, so the evidence cannot decay into a
    silent pass.
    """
    errors = []
    check = check or check_image
    with open(elf, "rb") as handle:
        image = handle.read()
    loads = load_segments(image)
    try:
        instructions, words, problems = executable_units(elf, image,
                                                         expected=section)
    except rust_tools.ToolProblem as problem:
        return [f"cannot enumerate the base image's units: {problem}"]
    if problems:
        return [f"the base image's units are not clean: {problems[0]}"]
    if not words:
        return ["the image holds no non-instruction word to plant a defect in"]
    directory = os.path.join(args.log_dir, "mutations")
    os.makedirs(directory, exist_ok=True)
    for index, (name, word_index, planted, phrase) in enumerate(WORD_MUTATIONS):
        if word_index is None:
            # The branch row: the unit just before the first word becomes a `b`
            # to it - a one-instruction forward branch into the literal pool.
            address = words[0][0] - 4
            if address not in instructions:
                errors.append(f"word mutation {name!r}: {address:#x} is not an "
                              "instruction to branch from")
                continue
            planted = 0x1400_0000 | ((words[0][0] - address) >> 2)
        else:
            if word_index >= len(words):
                errors.append(f"word mutation {name!r}: the image has only "
                              f"{len(words)} non-instruction words")
                continue
            address = words[word_index][0]
        try:
            mutated = patch_word(image, loads, address, planted)
        except ValueError as error:
            errors.append(f"word mutation {name!r}: {error}")
            continue
        path = os.path.join(directory, f"word-{index}.elf")
        with open(path, "wb") as handle:
            handle.write(mutated)
        problems = check(path)[0]
        if not problems:
            errors.append(f"word mutation {name!r} was ACCEPTED - the image "
                          "check does not refuse this defect")
        elif not any(phrase in problem for problem in problems):
            errors.append(f"word mutation {name!r} was refused, but not for the "
                          f"stated reason ({phrase!r}); first problem: "
                          f"{problems[0]}")
    return errors


# --- Serial oracle ---------------------------------------------------------

def ordered_complete(lines, expected):
    """Has every expected line appeared, each one after the previous?"""
    position = 0
    for line in lines:
        if position < len(expected) and line == expected[position]:
            position += 1
    return position == len(expected)


def forbidden(lines, expected):
    """Serial lines that contradict the probe's contract."""
    allowed = set(expected)
    bad = []
    for line in lines:
        if line in allowed:
            continue
        if line and any(want.startswith(line) for want in expected):
            # A torn read: the guest is still writing this expected line.
            continue
        if line.startswith(PANIC_BANNER):
            bad.append(line)
        elif line.startswith(PREFIX):
            bad.append(line)
        elif line.strip():
            # Any other printed byte is not part of this probe's contract.
            bad.append(line)
    return bad


def discriminator_errors(lines):
    """A's marker may appear only on A's own fill line; B's remap must load B."""
    errors = []
    carriers = [line for line in lines if A_MARKER in line]
    if carriers != [A_FILL_LINE]:
        errors.append(f"A's marker {A_MARKER} appears on {carriers!r}, expected "
                      "exactly A's fill line")
    if B_REMAP_LINE not in lines:
        errors.append("the fresh B mapping line is missing, so the stale-window "
                      "discriminator did not run")
    elif not B_REMAP_LINE.endswith(f"load={B_MARKER}"):
        errors.append("the fresh B mapping does not load B's marker")
    return errors


def settled_lines(path):
    """Complete lines in the serial log; a trailing partial write is dropped."""
    with open(path, "rb") as handle:
        data = handle.read()
    # `split` on the terminator: the last element is either the empty string
    # after the final newline or a line the guest has not finished writing yet.
    # Neither is a complete line, so drop exactly that element.
    return [part.decode("utf-8", "replace") for part in data.split(b"\n")[:-1]]


def serial_sequence_errors(lines, expected):
    """The settled log must be exactly `expected`, once each, nothing else."""
    if lines == list(expected):
        return []
    if len(lines) != len(expected):
        return [f"the settled serial log has {len(lines)} complete lines, not "
                f"the exact {len(expected)}"]
    for index, (line, want) in enumerate(zip(lines, expected)):
        if line != want:
            return [f"settled serial line {index + 1} is {line!r}, not {want!r}"]
    return [f"the settled serial log is not the expected sequence"]


def wait_for_scenario(process, log_path, timeout_s, expected):
    """Poll until the ordered lines appear, a forbidden line does, or timeout."""
    deadline = time.monotonic() + timeout_s
    while True:
        lines = smoke.read_lines(log_path)
        bad = forbidden(lines, expected)
        if bad:
            return "forbidden", lines, bad
        if ordered_complete(lines, expected):
            return "ok", lines, []
        exit_code = process.poll()
        if exit_code is not None:
            lines = smoke.read_lines(log_path)
            bad = forbidden(lines, expected)
            if bad:
                return "forbidden", lines, bad
            if ordered_complete(lines, expected):
                return "ok", lines, []
            return f"exited ({exit_code})", lines, []
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return "timeout", smoke.read_lines(log_path), []
        time.sleep(min(0.02, remaining))


def settle(process, log_path, seconds, expected):
    """Require clean guest stop and inspect the final log before cleanup."""
    try:
        exit_code = process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        return "did not stop after the expected lines", smoke.read_lines(log_path), []
    lines = smoke.read_lines(log_path)
    bad = forbidden(lines, expected)
    if bad:
        return "forbidden", lines, bad
    return ("ok" if exit_code == 0 else f"exited ({exit_code})"), lines, []


# --- Environment and runner ------------------------------------------------

def qemu_release(qemu):
    """(version line, release) as printed by `qemu --version`."""
    output = subprocess.run([qemu, "--version"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True,
                            check=False).stdout
    lines = [line.strip() for line in output.splitlines() if line.strip()]
    for line in lines:
        match = re.search(r"\bversion\s+(\S+)", line)
        if match:
            return line, match.group(1)
    return (lines[0] if lines else None), None


def machine_available(qemu):
    """Is the pinned (versioned) machine type implemented by this QEMU?"""
    name = MACHINE.split(",")[0]
    listed = subprocess.run([qemu, "-M", "help"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True,
                            check=False).stdout
    return any(line.split()[:1] == [name] for line in listed.splitlines()
               if line.strip())


def qemu_argv(qemu, elf, serial=None, interactive=False):
    argv = [
        qemu,
        "-M", MACHINE,
        "-accel", "tcg,thread=single",
        "-cpu", CPU,
        "-smp", SMP,
        "-m", RAM_MIB,
        "-kernel", elf,
        "-display", "none",
        "-no-reboot",
    ]
    if interactive:
        argv += ["-serial", "mon:stdio"]
    else:
        argv += ["-monitor", "none", "-serial", serial]
    return argv


def target_dir(args):
    return os.path.join(REPO, "target", "m2b-frame-smoke", "build")


def elf_path(args):
    return os.path.join(target_dir(args), BUILD_TRIPLE_DIR)


def build(args):
    """Build the image; return its path or None on failure."""
    elf = elf_path(args)
    if args.no_build:
        return elf
    argv = ["cargo", "build", "--release", "--locked", "--offline",
            "-p", PACKAGE, "--features", "image"]
    env = dict(os.environ)
    # Isolated build directory: never the M1 default `target/`.
    env["CARGO_TARGET_DIR"] = target_dir(args)
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    if completed.returncode != 0:
        print(completed.stdout)
        print("m2b-frame-smoke: build failed", file=sys.stderr)
        return None
    return elf


def run_once(qemu, args):
    elf = build(args)
    if elf is None:
        return EXIT_FAIL
    if not os.path.exists(elf):
        print(f"m2b-frame-smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    errors, found = check_image(elf)
    if errors:
        for error in errors:
            print(f"m2b-frame-smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL
    probe = found.get("__m2bf_probe_read")
    if probe is None:
        print("m2b-frame-smoke: image check: no __m2bf_probe_read symbol",
              file=sys.stderr)
        return EXIT_FAIL
    expected = expected_lines(probe)
    digest = smoke.sha256(elf)
    if digest != EXPECTED_IMAGE_SHA256:
        print(f"m2b-frame-smoke: image hash: {elf} is {digest}, not the "
              f"reviewed {EXPECTED_IMAGE_SHA256}; the oracle pins this exact "
              f"artifact (see docs/m2b-frame-pool.md section 6)", file=sys.stderr)
        return EXIT_FAIL
    print("  image: layout, symbols, leaf sequences OK")
    print(f"  image sha256: {digest} (the reviewed artifact)")

    os.makedirs(args.log_dir, exist_ok=True)
    log_path = os.path.join(args.log_dir, "frame.serial.log")
    err_path = os.path.join(args.log_dir, "frame.qemu.stderr")
    open(log_path, "wb").close()

    argv = qemu_argv(qemu, elf, f"file:{log_path}")
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}  (timeout {args.timeout}s)")
    status, lines, bad = "not started", [], []
    with open(err_path, "wb") as stderr_file:
        process = subprocess.Popen(argv, cwd=REPO, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL,
                                   stderr=stderr_file, start_new_session=True)
        try:
            status, lines, bad = wait_for_scenario(process, log_path,
                                                   args.timeout, expected)
            if status == "ok":
                status, lines, bad = settle(process, log_path, args.settle,
                                            expected)
        finally:
            smoke.terminate(process)

    print(f"  serial log: {log_path}")
    print(f"  serial lines: {lines!r}")
    if status == "ok":
        sequence_errors = serial_sequence_errors(settled_lines(log_path), expected)
        if sequence_errors:
            for error in sequence_errors:
                print(f"m2b-frame-smoke: oracle: {error}", file=sys.stderr)
            return EXIT_FAIL
        marker_errors = discriminator_errors(lines)
        if marker_errors:
            for error in marker_errors:
                print(f"m2b-frame-smoke: discriminator: {error}", file=sys.stderr)
            return EXIT_FAIL
        print("  probe: OK (exact lines in order, A/B discriminator holds)")
        return EXIT_OK
    if status == "timeout":
        print("m2b-frame-smoke: TIMEOUT", file=sys.stderr)
        return EXIT_TIMEOUT
    if status == "forbidden":
        print(f"m2b-frame-smoke: FAILED (forbidden lines {bad!r})", file=sys.stderr)
        return EXIT_FAIL
    print(f"m2b-frame-smoke: FAILED (qemu {status})", file=sys.stderr)
    return EXIT_FAIL


def run_interactive(qemu, args):
    elf = build(args)
    if elf is None:
        return EXIT_FAIL
    argv = qemu_argv(qemu, elf, interactive=True)
    print(f"$ {' '.join(shlex.quote(a) for a in argv)}")
    print("(QEMU: Ctrl-A then X to quit)")
    return subprocess.call(argv, cwd=REPO)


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
                        help="reuse the existing image instead of building")
    parser.add_argument("--log-dir", default=os.path.join("target", "m2b-frame-smoke"),
                        help="where serial logs are written "
                             "(default target/m2b-frame-smoke)")
    parser.add_argument("--mutations", action="store_true",
                        help="also show the image check refusing each planted "
                             "defect in the executable section's data words")
    parser.add_argument("--run", action="store_true",
                        help="interactive boot: serial on stdio, no timeout")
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
    if not machine_available(qemu):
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
        return run_interactive(qemu, args)

    if args.mutations:
        # The rows patch the artifact the gate is about to boot, so the audit
        # runs first and the boot still happens afterwards.
        elf = build(args)
        if elf is None or not os.path.exists(elf):
            print("m2b-frame-smoke: build failed", file=sys.stderr)
            return EXIT_FAIL
        errors, _found = check_image(elf)
        if errors:
            for error in errors:
                print(f"m2b-frame-smoke: image check: {error}", file=sys.stderr)
            return EXIT_FAIL
        problems = word_mutation_errors(elf, args)
        if problems:
            for problem in problems:
                print(f"m2b-frame-smoke: mutation: {problem}", file=sys.stderr)
            return EXIT_FAIL
        print(f"  mutations: {len(WORD_MUTATIONS)} executable-section defects "
              "refused for the stated reason")

    exit_code = run_once(qemu, args)
    if exit_code == EXIT_OK:
        print("m2b-frame-smoke: PASS")
    elif exit_code == EXIT_TIMEOUT:
        print("m2b-frame-smoke: FAIL (timeout)")
    else:
        print("m2b-frame-smoke: FAIL")
    return exit_code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
