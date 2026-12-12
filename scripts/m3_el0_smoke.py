#!/usr/bin/env python3
"""Keruba M3 EL0 execution-probe smoke test.

Boots the opt-in `m3-el0-probe` image on the pinned machine, watches the serial
log for exact lines in order, and always tears the emulator down again.

What this demonstrates and what it does not
-------------------------------------------
It demonstrates that, on this machine and CPU, the composed image installs the fixed
4 KiB identity regime (one Device block for the PL011, user pages at the pinned
virtual addresses), executes one pinned EL0 program that reads the read-only
page and traps on `svc #0` from the compiled site, and (in the refused-write
scenario) reports the EL0 store to the read-only page as a permission fault
instead of hanging or resuming, after a control store to the program's own
stack page succeeded and was read back. In the rejection scenario the same
image enters an EL0 program that issues `svc #1`: the immediate is part of the
admitted event, so the handler must refuse the near-miss and the route must
fail-stop at the panic banner rather than resume. In the wrong-site scenario
the same program traps one word early, so its syndrome matches the admitted
one and only the return address differs; the handler must reject it on that
comparison alone. It does not prove anything about scheduling,
multiple processes, memory ownership, Linux ABI compatibility, silicon, or
verification; `docs/m3-el0-probe.md` is the normative text.

Static image checks go beyond the runtime lines: the ELF must keep the pinned
segment layout, every exported vector slot and EL0 label must have its
contractual address, the EL0 code and read-only pages must hold exactly the
reviewed instruction words, and the disassembly must show the hand-written
MMU-enable/trap-return/EL0-entry sequences with no atomic RMW instructions.

Toolchain
---------
The compiler whose target libdir locates `llvm-nm` and `llvm-objdump` is the one
cargo would run - `RUSTC` or `CARGO_BUILD_RUSTC` when either is set, otherwise
`rustc` on PATH - so a compiler override cannot build the image and leave a
different compiler's tools checking it (`scripts/rust_tools.py`). This script
does not check that compiler against `rust-toolchain.toml`;
`scripts/x86_smoke.py` is the smoke that carries the pin guard. The `rustc:` line
it prints is informational: no check here is decided by a compiler version. A
set `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` is
refused as an environment problem (exit 3): it chooses or wraps the compiler, so
the compiler whose tools check the image cannot be identified.

Build isolation
---------------
Each scenario uses its own Cargo target directory
(`target/m3-el0-smoke/build/<scenario>`), so it never overwrites the M1 image
at `target/<triple>/release/kernel` or another scenario's build. Each image is
checked for its build marker before boot, so one scenario cannot pass using
another build's binary.

Exit codes
----------
  0  every scenario produced its exact lines
  1  a scenario failed (wrong, missing or forbidden line, failed image check,
     build failure)
  2  a scenario timed out waiting for its lines
  3  the environment is unusable (no QEMU, other QEMU version, pinned machine
     unavailable, or a compiler wrapper leaves the compiler unidentifiable)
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
import time

import rust_tools
import smoke

REPO = smoke.REPO

# --- Pinned EL0 probe profile (must match docs/m3-el0-probe.md) -------------
# The emulator version is part of the pinned profile in `docs/m3-el0-probe.md`:
# the observed syndromes and the QEMU behaviours this probe relies on were
# reviewed for exactly this release, so any other version is an environment
# error rather than quietly different evidence.
QEMU_VERSION = "11.1.4"
MACHINE = "virt-10.0,gic-version=3,virtualization=off,secure=off"
CPU = "cortex-a72"
SMP = "1"
RAM_MIB = "128"

# Where a Cargo target directory keeps this image on this triple. Kept local:
# the M1 and M2 runners have their own (different) paths.
TARGET_TRIPLE = "aarch64-unknown-none-softfloat"
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", "m3-el0-probe")
PACKAGE = "m3-el0-probe"

# Static layout the linker script asserts and the image checks re-derive.
IMAGE_BASE = 0x4008_0000
TEXT_END = 0x4008_8000
VECTORS_ADDR = 0x4008_1000
EL0_CODE = 0x4008_8000
EL0_RODATA = 0x4008_9000
RO_END = 0x4008_C000
IMAGE_END = 0x400A_4000

# Vector slot labels in architectural order; `check_vector_layout` in the image
# compares the same table before VBAR_EL1 is written.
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

# Build markers in .rodata: one common to both modes and one per mode.
COMMON_MARKER = b"M3 EL0: probe complete"
POSITIVE_MARKER = b"M3 EL0 positive probe"
REFUSED_MARKER = b"M3 EL0 refused-write probe"
REJECT_MARKER = b"M3 EL0 reject probe"
WRONG_SITE_MARKER = b"M3 EL0 wrong-site probe"
# Another milestone's image must never serve as evidence here.
M1_PANIC_MARKER = b"M1 panic-path probe"
M2_ENTRY_MARKER = b"M2 entry: probe complete"

# The reviewed EL0 program, as exact little-endian words at code-page offsets.
# Everything else in the page is zero. `el0_user.s` holds the same words.
EL0_CODE_WORDS = {
    0x00: 0xD2A4_0001, 0x04: 0xF282_0001,  # movz/movk x1, 0x2000_1000
    0x08: 0xB940_0020,                     # ldr w0, [x1]
    0x0C: 0xD2A9_68A2, 0x10: 0xF28A_4AA2,  # movz/movk x2, 0x4b45_5255
    0x14: 0x4A02_0003,                     # eor w3, w0, w2
    0x18: 0x3500_0083,                     # cbnz w3, fail
    0x1C: 0xD503_201F,                     # nop
    0x20: 0xD400_0001,                     # svc #0 (the SVC site)
    0x24: 0x1400_0000,                     # b . (never reached)
    0x28: 0xD420_0020,                     # brk #1 (fail path)
    0x40: 0xD2A4_0001, 0x44: 0xF284_0001,  # refused-write entry: x1 = 0x2000_2000
    0x48: 0xD2A9_68A2, 0x4C: 0xF28A_4AA2,  # movz/movk x2, 0x4b45_5255
    0x50: 0xF900_0022,                     # str x2, [x1] (control store)
    0x54: 0xF282_0001,                     # movk x1, #0x1000: the RO page
    0x58: 0xF900_0022,                     # str x2, [x1] (the store site)
    0x5C: 0xD420_0EE0,                     # brk #0x77 (must not run)
    0x60: 0x1400_0000,                     # b . (must not run)
    0x80: 0xD400_0021,                     # svc #1 (the rejection entry)
    0x84: 0x1400_0000,                     # b . (must not run)
}
# The `wrong-site` payload is the same page with the `nop` at 0x1c replaced by a
# second `svc #0`, so the trap is one word before the compiled site.
WRONG_SITE_CODE_WORDS = {**EL0_CODE_WORDS, 0x1C: 0xD400_0001}
EL0_RODATA_WORD = 0x4B45_5255            # "KERU"

# Hand-written assembly sequences, checked in the disassembly. `nop` padding is
# filtered out and `adrp` may be relaxed to `adr`, so those are normalized.
ENTER_TOKENS = (["stp"] * 6 + ["msr"] * 3 + ["ic", "dsb", "isb", "eret"])
RESUME_TOKENS = ["ldp"] * 6 + ["ret"]
# Route: save the frame, call the Rust half, and only on acceptance install the
# EL1h return state and ERET; anything else jumps to the fail-stop.
ROUTE_TOKENS = (["sub", "stp", "mov", "bl", "add", "cbz", "adr", "msr",
                 "mov", "msr", "isb", "eret", "mov", "b"])
MMU_TOKENS = ["mrs", "tbnz", "dsb", "tlbi", "dsb", "isb",
              "msr", "msr", "msr", "msr", "dsb", "isb",
              "mrs", "mov", "movk", "bic", "mov", "movk", "orr",
              "msr", "isb", "dsb", "tlbi", "dsb", "isb", "ret"]
# The masks are contract, not just the mnemonics: `bic` clears A|SA|SA0 (bits 1,
# 3, 4) and EE|UCI (bits 25, 26) -- bit 24 is E0E, which this mask leaves
# alone -- and `orr` sets M|C|I (bits 0, 2, 12) and WXN (bit 19). These follow
# the second `SCTLR_EL1` read.
MMU_MASK_SEQUENCE = (
    ("mov", "x4, #0x1a"),
    ("movk", "x4, #0x600, lsl #16"),
    ("bic", "x3, x3, x4"),
    ("mov", "x5, #0x1005"),
    ("movk", "x5, #0x8, lsl #16"),
    ("orr", "x3, x3, x5"),
    ("msr", "SCTLR_EL1, x3"),
)

# Atomic RMW lowers to an exclusive-monitor retry loop on AArch64; the handler
# deliberately uses load/check/store publication instead.
# Both forms count: the exclusive-monitor loads/stores and the LSE atomics
# (which are single instructions that modify memory and so are also RMW).
# Mnemonics are matched whole, so `ldr`/`str` are not caught by the prefixes.
_LSE_BASE = ("cas", "swp", "ldadd", "ldclr", "ldeor", "ldset", "ldsmax",
             "ldsmin", "ldumax", "ldumin", "stadd", "stclr", "steor",
             "stset", "stsmax", "stsmin", "stumax", "stumin")
# LSE mnemonics are base + optional P (CAS/CASP pairs) + optional ordering
# (A/L/AL) + optional size (B/H), e.g. `caspal`, `ldaddalb`, `swpl`.
_LSE_SUFFIX = r"p?(?:a|al|l)?[bh]?"
EXCLUSIVE_RE = re.compile(
    r"\b(?:"
    r"ldaxr[hb]?|stlxr[hb]?|ldxr[hb]?|stxr[hb]?|ldaxp|ldxp|stlxp|stxp"
    r"|" + "|".join(f"{base}{_LSE_SUFFIX}" for base in _LSE_BASE) +
    r")\b")
INSN_RE = re.compile(r"^([0-9a-f]+):\s+[0-9a-f]{8}\s+(\S+)(.*)$")
LABEL_RE = re.compile(r"^([0-9a-f]+) <(\S+)>:$")

PANIC_BANNER = "\u00a1AY KERUBA!"

PRELUDE_POSITIVE = (
    "M3 EL0: boot ok, el=1 daif_masked=yes aff0=0",
    "M3 EL0: tables active, mair_ok=yes tcr_ok=yes ttbr0_ok=yes "
    "ttbr1_zero=yes mmu_on=yes wxn_set=yes",
    "M3 EL0: user pages mapped, code=0x20000000 code_word=0x4b455255 "
    "rodata=0x20001000 stack=0x20002000 sp=0x20003000",
    "M3 EL0: entering el0, pc=0x20000000 sp=0x20003000 spsr=0x3c0",
    "M3 EL0: returned to el1 current_el=1 sp_el0=0x20003000",
)
PRELUDE_REFUSED = PRELUDE_POSITIVE[:3] + (
    "M3 EL0: entering el0, pc=0x20000040 sp=0x20003000 spsr=0x3c0",
    PRELUDE_POSITIVE[4],
)
SVC_LINES = PRELUDE_POSITIVE + (
    "M3 EL0: svc trapped ec=0x15 imm=0 elr=0x20000024 elr_matches=yes "
    "spsr=0x3c0 sp_el0=0x20003000 x0=0x4b455255",
    "M3 EL0: el0 observed 0x4b455255 matches=yes el1_read=0x4b455255",
    "M3 EL0: probe complete, outcome=svc",
)
REFUSED_LINES = PRELUDE_REFUSED + (
    "M3 EL0: el0 write refused ec=0x24 dfsc=0xf wnr=yes far=0x20001000 "
    "far_matches=yes elr=0x20000058 elr_matches=yes spsr=0x3c0 "
    "sp_el0=0x20003000 x0=0x20000040 stack_word=0x4b455255",
    "M3 EL0: probe complete, outcome=refused-write",
)
# The rejection scenario never reports a completed probe: its evidence is that
# the near-miss trap reached the fail-stop (kind 0x400, the route's rejection
# sentinel) with the captured ESR/ELR/SPSR of the unadmitted `svc #1`.
REJECT_LINES = PRELUDE_POSITIVE[:3] + (
    "M3 EL0: entering el0, pc=0x20000080 sp=0x20003000 spsr=0x3c0",
    "\u00a1AY KERUBA! kernel panic: M3 EL0: unexpected exception kind=1024 "
    "esr=0x56000001 elr=0x20000084 spsr=0x3c0",
)
# The wrong-site build enters the same payload at 0x00 and traps at 0x1c. Its
# syndrome is the positive build's (EC 0x15, IL, imm 0), so only the return
# address differs: ELR_EL1 is the compiled site 0x2000_0020, not site + 4. The
# handler must reject on that comparison alone and the route must fail-stop.
WRONG_SITE_LINES = PRELUDE_POSITIVE[:3] + (
    "M3 EL0: entering el0, pc=0x20000000 sp=0x20003000 spsr=0x3c0",
    "\u00a1AY KERUBA! kernel panic: M3 EL0: unexpected exception kind=1024 "
    "esr=0x56000000 elr=0x20000020 spsr=0x3c0",
)

# Lines that must never appear: any M3 EL0 line the scenario does not expect,
# and the panic banner unless the scenario requires that exact line (only the
# rejection scenario does, because the fail-stop is its evidence).
FORBIDDEN_PREFIXES = (
    "M3 EL0: unexpected exception kind=",
)

EXIT_OK, EXIT_FAIL, EXIT_TIMEOUT, EXIT_ENV = 0, 1, 2, 3
EXIT_USAGE = 4


class Parser(argparse.ArgumentParser):
    """A usage error must not be reported as the timeout exit code (2)."""

    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: error: {message}", file=sys.stderr)
        raise SystemExit(EXIT_USAGE)


class Scenario:
    """One build configuration, its own target directory and exact lines."""

    def __init__(self, name, features, expected, marker, code_words=None):
        self.name = name
        self.features = tuple(features)
        self.expected = tuple(expected)
        self.marker = marker
        # Every build but `wrong-site` links the same code page.
        self.code_words = EL0_CODE_WORDS if code_words is None else code_words

    def target_dir(self):
        # Per-scenario Cargo target directory. Never the M1 default `target/`.
        return os.path.join(REPO, "target", "m3-el0-smoke", "build", self.name)

    def elf_path(self):
        return os.path.join(self.target_dir(), BUILD_TRIPLE_DIR)


SCENARIOS = (
    Scenario("positive", ("image",), SVC_LINES, POSITIVE_MARKER),
    Scenario("refused-write", ("image", "refused-write-probe"),
             REFUSED_LINES, REFUSED_MARKER),
    Scenario("reject", ("image", "reject-probe"), REJECT_LINES, REJECT_MARKER),
    Scenario("wrong-site", ("image", "wrong-site-probe"), WRONG_SITE_LINES,
             WRONG_SITE_MARKER, code_words=WRONG_SITE_CODE_WORDS),
)


def env_problem(message):
    print(f"m3-el0-smoke: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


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


def build(scenario, no_build):
    """Build the image for one scenario; return its path or None on failure."""
    elf = scenario.elf_path()
    if no_build:
        return elf
    argv = ["cargo", "build", "--release", "--locked", "--offline",
            "-p", PACKAGE, "--features", ",".join(scenario.features)]
    env = dict(os.environ)
    env["CARGO_TARGET_DIR"] = scenario.target_dir()
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    if completed.returncode != 0:
        print(completed.stdout)
        print(f"m3-el0-smoke: build failed for scenario {scenario.name!r}",
              file=sys.stderr)
        return None
    return elf


def load_segments(image):
    """PT_LOAD (vaddr, filesz, memsz) triples of an already-read ELF."""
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


def read_va(image, loads, va, size):
    """File bytes backing a virtual-address range, or None if not file-backed."""
    for vaddr, filesz, _memsz, offset in loads:
        if vaddr <= va and va + size <= vaddr + filesz:
            start = offset + (va - vaddr)
            return image[start:start + size]
    return None


def symbols(elf):
    """Defined symbols as {name: address}; duplicate definitions are errors.

    `llvm-nm` is the one installed beside the compiler cargo would run, chosen
    by `scripts/rust_tools.py`; a lookup or a run that cannot answer raises
    `rust_tools.ToolProblem` rather than returning nothing.
    """
    output = rust_tools.llvm_tool_output("llvm-nm", [elf])
    found = {}
    duplicates = set()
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


def instruction_blocks(elf):
    """Disassembly grouped by symbol label: {name: [(addr, mnemonic, operands)]}.

    Same tool selection and failure rule as `symbols`: the `llvm-objdump` of the
    compiler cargo would run, and `rust_tools.ToolProblem` when it cannot answer.
    """
    disassembly = rust_tools.llvm_tool_output("llvm-objdump", ["-d", elf])
    blocks = {}
    current = None
    for line in disassembly.splitlines():
        label = LABEL_RE.match(line)
        if label:
            current = label.group(2)
            blocks[current] = []
            continue
        insn = INSN_RE.match(line)
        if insn and current is not None:
            blocks[current].append((int(insn.group(1), 16),
                                    insn.group(2), insn.group(3)))
    return disassembly, blocks


def instruction_text(instructions):
    """(mnemonic, operands) with padding filtered and comments stripped.

    `llvm-objdump` prints a `movz` as `mov` plus a trailing `// =N` comment, so
    the comment is cut before the operands are compared.
    """
    text = []
    for _addr, mnemonic, operands in instructions:
        if mnemonic == "nop":
            continue
        if mnemonic == "adrp":
            mnemonic = "adr"
        elif mnemonic == "movz":
            mnemonic = "mov"
        operands = operands.split("//")[0]
        text.append((mnemonic, " ".join(operands.split())))
    return text


def token_sequence(instructions):
    """Mnemonics with padding/relaxation noise removed."""
    return [mnemonic for mnemonic, _operands in instruction_text(instructions)]


def check_image(path, scenario):
    """Static ELF, layout, byte-content and disassembly checks for one image."""
    errors = list(smoke.verify_elf(path))
    with open(path, "rb") as handle:
        image = handle.read()

    # --- ELF identity bytes. -----------------------------------------------
    # The shared `smoke.verify_elf` checks the header fields that name the
    # machine, not these; a 32-bit or big-endian file would otherwise be read
    # with this profile's field layout.
    for index, name, expected, meaning in (
            (4, "EI_CLASS", 2, "ELFCLASS64"),
            (5, "EI_DATA", 1, "ELFDATA2LSB"),
            (6, "EI_VERSION", 1, "EV_CURRENT")):
        if image[index] != expected:
            errors.append(f"{path}: {name} is {image[index]}, expected "
                          f"{expected} ({meaning})")
    if errors:
        # Every later check reads the file with this profile's field layout.
        return errors

    # --- Provenance: this file is the build it claims to be. ----------------
    if COMMON_MARKER not in image:
        errors.append(f"{path}: lacks {COMMON_MARKER!r}, so it is not an "
                      "M3 EL0 probe image")
    if scenario.marker not in image:
        errors.append(f"{path}: lacks {scenario.marker!r}, so it is not the "
                      f"{scenario.name!r} build")
    for other in SCENARIOS:
        if other.name != scenario.name and other.marker in image:
            errors.append(f"{path}: contains {other.marker!r}, so it is the "
                          f"{other.name!r} build")
    for foreign in (M1_PANIC_MARKER, M2_ENTRY_MARKER):
        if foreign in image:
            errors.append(f"{path}: contains {foreign!r}, so it is another "
                          "milestone's image")

    # --- Pinned segment layout. ---------------------------------------------
    loads = load_segments(image)
    # (vaddr, filesz or None, memsz). The RW segment is zero-initialised here,
    # so its file size is not part of the contract while its memory size is;
    # `None` accepts any file size that fits inside the memory size.
    expected_segments = [
        (IMAGE_BASE, TEXT_END - IMAGE_BASE, TEXT_END - IMAGE_BASE),
        (EL0_CODE, RO_END - EL0_CODE, RO_END - EL0_CODE),
        (RO_END, None, IMAGE_END - RO_END),
    ]
    # The per-vaddr checks below cannot see a second entry for a pinned vaddr,
    # so the entry count is part of the contract too.
    if len(loads) != len(expected_segments):
        errors.append(f"{path}: has {len(loads)} PT_LOAD entries, expected "
                      f"{len(expected_segments)}")
    by_vaddr = {vaddr: (filesz, memsz) for vaddr, filesz, memsz, _off in loads}
    for vaddr, filesz, memsz in expected_segments:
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
    for vaddr in sorted(set(by_vaddr) - {segment[0] for segment in expected_segments}):
        errors.append(f"{path}: unexpected PT_LOAD at {vaddr:#x}")
    first = min(by_vaddr) if by_vaddr else None
    if first != IMAGE_BASE:
        errors.append(f"{path}: first PT_LOAD is {first!r}, expected the image "
                      f"base {IMAGE_BASE:#x}")

    # --- Symbols at their contractual addresses. ----------------------------
    try:
        found, duplicates = symbols(path)
    except rust_tools.ToolProblem as problem:
        errors.append(f"{path}: cannot read symbols using the compiler's LLVM "
                      f"tools: {problem}")
        return errors
    for name in duplicates:
        errors.append(f"{path}: symbol {name!r} is defined more than once")

    def want(name, address):
        actual = found.get(name)
        if actual != address:
            errors.append(f"{path}: {name} is {actual!r}, expected {address:#x}")

    want("__m3_vectors", VECTORS_ADDR)
    for offset, slot in VECTOR_SLOTS:
        want(f"__m3_vector_{slot}", VECTORS_ADDR + offset)
    want("__m3_el0_code", EL0_CODE)
    want("__m3_el0_svc_site", EL0_CODE + 0x20)
    want("__m3_el0_refused", EL0_CODE + 0x40)
    want("__m3_el0_reject", EL0_CODE + 0x80)
    want("__m3_el0_store_site", EL0_CODE + 0x58)
    want("__m3_el0_rodata", EL0_RODATA)
    want("__image_start", IMAGE_BASE)
    want("__stack_top", IMAGE_END)
    want("__image_end", IMAGE_END)
    resume = found.get("__m3_el0_resume")
    if resume is None or not IMAGE_BASE <= resume < TEXT_END or resume & 3:
        errors.append(f"{path}: __m3_el0_resume is {resume!r}, not an aligned "
                      f"symbol inside [{IMAGE_BASE:#x}, {TEXT_END:#x})")
    for name in ("__m3_el0_enter", "__m3_enable_mmu", "m3_el0_trap",
                 "m3_el0_unexpected"):
        if name not in found:
            errors.append(f"{path}: symbol {name!r} is missing")

    # --- The EL0 program bytes are exactly the reviewed words. --------------
    code = read_va(image, loads, EL0_CODE, 0x1000)
    if code is None:
        errors.append(f"{path}: the EL0 code page is not file-backed")
    else:
        for offset in range(0, 0x1000, 4):
            expected = scenario.code_words.get(offset, 0)
            actual = struct.unpack_from("<I", code, offset)[0]
            if actual != expected:
                errors.append(f"{path}: EL0 code word at +{offset:#x} is "
                              f"{actual:#010x}, expected {expected:#010x}")
                break
    rodata = read_va(image, loads, EL0_RODATA, 0x1000)
    if rodata is None:
        errors.append(f"{path}: the EL0 read-only page is not file-backed")
    else:
        word = struct.unpack_from("<I", rodata, 0)[0]
        if word != EL0_RODATA_WORD:
            errors.append(f"{path}: EL0 read-only word is {word:#010x}, "
                          f"expected {EL0_RODATA_WORD:#010x}")
        for offset in range(4, 0x1000, 4):
            if struct.unpack_from("<I", rodata, offset)[0] != 0:
                errors.append(f"{path}: EL0 read-only page is not zero at "
                              f"+{offset:#x}")
                break

    # --- Disassembly: reviewed sequences, no atomic RMW. --------------------
    try:
        disassembly, blocks = instruction_blocks(path)
    except rust_tools.ToolProblem as problem:
        errors.append(f"{path}: cannot disassemble using the compiler's LLVM "
                      f"tools: {problem}")
        return errors

    exclusive = [line.strip() for line in disassembly.splitlines()
                 if EXCLUSIVE_RE.search(line)]
    if exclusive:
        errors.append(f"{path}: contains atomic RMW/exclusive instructions: "
                      f"{exclusive[:3]!r}")

    def block(name):
        instructions = blocks.get(name)
        if not instructions:
            errors.append(f"{path}: no disassembly block for {name}")
            return []
        return instructions

    enter = block("__m3_el0_enter")
    if token_sequence(enter) != ENTER_TOKENS:
        errors.append(f"{path}: __m3_el0_enter is "
                      f"{token_sequence(enter)!r}, expected {ENTER_TOKENS!r}")
    if not any(m == "ic" and "iallu" in o for _a, m, o in enter):
        errors.append(f"{path}: __m3_el0_enter does not invalidate the I-cache")
    enter_msr = [o for _a, m, o in enter if m == "msr"]
    for register in ("ELR_EL1", "SP_EL0", "SPSR_EL1"):
        if not any(register in o for o in enter_msr):
            errors.append(f"{path}: __m3_el0_enter does not write {register}")

    resume_block = block("__m3_el0_resume")
    if token_sequence(resume_block) != RESUME_TOKENS:
        errors.append(f"{path}: __m3_el0_resume is "
                      f"{token_sequence(resume_block)!r}, expected "
                      f"{RESUME_TOKENS!r}")

    route = block("__m3_vector_lower_a64_sync")
    if token_sequence(route) != ROUTE_TOKENS:
        errors.append(f"{path}: the lower-EL AArch64 sync route is "
                      f"{token_sequence(route)!r}, expected {ROUTE_TOKENS!r}")
    route_eret = [i for i, (_a, m, _o) in enumerate(route) if m == "eret"]
    if len(route_eret) != 1:
        errors.append(f"{path}: the sync route has {len(route_eret)} ERETs, "
                      "expected exactly one")
    route_msr = [o for _a, m, o in route if m == "msr"]
    if not any("ELR_EL1" in o for o in route_msr):
        errors.append(f"{path}: the sync route never installs ELR_EL1")
    if not any("SPSR_EL1" in o for o in route_msr):
        errors.append(f"{path}: the sync route never installs SPSR_EL1")
    if not any(m == "mov" and "0x3c5" in o for _a, m, o in route):
        errors.append(f"{path}: the sync route does not set SPSR to 0x3c5")

    mmu = block("__m3_enable_mmu")
    mmu_tokens = token_sequence(mmu)
    if mmu_tokens[:len(MMU_TOKENS)] != MMU_TOKENS:
        errors.append(f"{path}: __m3_enable_mmu is {mmu_tokens!r} (prefix "
                      f"expected {MMU_TOKENS!r})")
    if sum(1 for _a, m, o in mmu if m == "mrs" and "SCTLR_EL1" in o) != 2:
        errors.append(f"{path}: __m3_enable_mmu does not read SCTLR_EL1 twice")
    if sum(1 for _a, m, o in mmu if m == "msr" and "SCTLR_EL1" in o) != 1:
        errors.append(f"{path}: __m3_enable_mmu does not write SCTLR_EL1 once")
    if sum(m == "tlbi" and "vmalle1" in o for _a, m, o in mmu) != 2:
        errors.append(f"{path}: __m3_enable_mmu does not contain the two "
                      "TLBI VMALLE1 barriers")
    # The read-modify-write masks, after the second SCTLR_EL1 read.
    mmu_text = instruction_text(mmu)
    reads = [index for index, (mnemonic, operands) in enumerate(mmu_text)
             if mnemonic == "mrs" and "SCTLR_EL1" in operands]
    if len(reads) != 2:
        errors.append(f"{path}: __m3_enable_mmu has {len(reads)} SCTLR_EL1 "
                      "reads, expected two")
    else:
        start = reads[1] + 1
        found = tuple(mmu_text[start:start + len(MMU_MASK_SEQUENCE)])
        if found != MMU_MASK_SEQUENCE:
            errors.append(f"{path}: __m3_enable_mmu BIC/ORR masks are "
                          f"{list(found)!r}, expected {list(MMU_MASK_SEQUENCE)!r}")
    return errors


def ordered_complete(lines, expected):
    """Has every expected line appeared, each one after the previous?"""
    position = 0
    for line in lines:
        if position < len(expected) and line == expected[position]:
            position += 1
    return position == len(expected)


def forbidden(lines, expected):
    """Serial lines that contradict the scenario's contract."""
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
        elif any(line.startswith(prefix) for prefix in FORBIDDEN_PREFIXES):
            bad.append(line)
        elif line.startswith("M3 EL0:"):
            bad.append(line)
    return bad


def wait_for_scenario(process, log_path, expected, timeout_s):
    """Poll the serial log until the ordered lines appear, QEMU dies, or timeout."""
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


def settle(process, log_path, expected, seconds):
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


def qemu_release(qemu):
    """(version line, release) as printed by `qemu --version`, either may be None."""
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
    return any(line.split()[:1] == [name] for line in listed.splitlines() if line.strip())


def run_scenario(scenario, qemu, args):
    elf = build(scenario, args.no_build)
    if elf is None:
        return EXIT_FAIL
    if not os.path.exists(elf):
        print(f"m3-el0-smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    errors = check_image(elf, scenario)
    if errors:
        for error in errors:
            print(f"m3-el0-smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL
    print("  image: layout, symbols, EL0 words and reviewed sequences OK")

    os.makedirs(args.log_dir, exist_ok=True)
    log_path = os.path.join(args.log_dir, f"{scenario.name}.serial.log")
    err_path = os.path.join(args.log_dir, f"{scenario.name}.qemu.stderr")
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
                                                   scenario.expected, args.timeout)
            if status == "ok":
                status, lines, bad = settle(process, log_path, scenario.expected, args.settle)
        finally:
            smoke.terminate(process)

    print(f"  serial log: {log_path}")
    print(f"  image sha256: {smoke.sha256(elf)}")
    print(f"  expected lines: {list(scenario.expected)}")
    print(f"  serial lines: {lines!r}")
    if status == "ok":
        print(f"  scenario {scenario.name}: OK (exact lines in order)")
        return EXIT_OK
    if status == "timeout":
        print(f"  scenario {scenario.name}: TIMEOUT", file=sys.stderr)
        return EXIT_TIMEOUT
    if status == "forbidden":
        print(f"  scenario {scenario.name}: FAILED (forbidden lines {bad!r})",
              file=sys.stderr)
        return EXIT_FAIL
    print(f"  scenario {scenario.name}: FAILED (qemu {status})", file=sys.stderr)
    return EXIT_FAIL


def run_interactive(qemu, args):
    elf = build(SCENARIOS[0], args.no_build)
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
    parser.add_argument("--settle", type=float, default=0.5,
                        help="seconds to allow guest shutdown after serial evidence "
                             "(default 0.5)")
    parser.add_argument("--no-build", action="store_true",
                        help="reuse the existing images instead of building")
    parser.add_argument("--log-dir", default=os.path.join("target", "m3-el0-smoke"),
                        help="where serial logs are written "
                             "(default target/m3-el0-smoke)")
    parser.add_argument("--scenario", action="append",
                        choices=[scenario.name for scenario in SCENARIOS],
                        help="run only this scenario (repeatable)")
    parser.add_argument("--run", action="store_true",
                        help="interactive boot: serial on stdio, no timeout")
    args = parser.parse_args(argv)
    # NaN or infinity would make the deadline comparison never expire.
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
    wrapped = rust_tools.wrapper_problem()
    if wrapped is not None:
        raise SystemExit(env_problem(wrapped))
    rustc_line, rustc_source = rust_tools.compiler_version()
    print(f"rustc: {rustc_line}")
    if rustc_source is not None:
        print(f"       from {rustc_source}")
    print(f"machine: -M {MACHINE} -accel tcg,thread=single -cpu {CPU} -smp {SMP} "
          f"-m {RAM_MIB}")

    if args.run:
        return run_interactive(qemu, args)

    selected = [s for s in SCENARIOS if not args.scenario or s.name in args.scenario]
    exit_code = EXIT_OK
    for scenario in selected:
        print(f"scenario: {scenario.name}")
        # worst case wins: timeout (2) > failure (1) > ok (0)
        exit_code = max(exit_code, run_scenario(scenario, qemu, args))
    if exit_code == EXIT_OK:
        print("m3-el0-smoke: PASS")
    elif exit_code == EXIT_TIMEOUT:
        print("m3-el0-smoke: FAIL (timeout)")
    else:
        print("m3-el0-smoke: FAIL")
    return exit_code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
