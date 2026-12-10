#!/usr/bin/env python3
"""Keruba M2b scratch frame-pool probe smoke test.

Builds the opt-in `m2b-frame-probe` image, checks its static layout, boots it on
the pinned machine and requires the exact serial lines of `docs/m2b-platform.md`
section 4 in order, then a clean PSCI power-off.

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

It does not prove anything about scheduling, multiple windows or spaces, DMA,
concurrency, cache maintenance beyond the pinned sequences, silicon, or
verification. The host `frame-pool` crate is tested separately; this script is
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
* The disassembly of `__m2bf_publish_leaf` and `__m2bf_withdraw_leaf` is exactly
  the reviewed instructions, matched on mnemonic, operands and encoding, and the
  whole image contains no atomic RMW from the three enumerated families: the
  exclusive-monitor load/store, the ARMv8.1 LSE atomic memory instructions, and
  the ARMv8.7 FEAT_LS64 single-copy-atomic accesses (`ld64b`, `st64b`, `st64bv`,
  `st64bv0`). The scan matches disassembled instruction text only, so a word the
  objdump renders as `.word` (a literal-pool slot) is not matched.

The symbol reader and disassembler are the ones installed beside the compiler
cargo would run - `RUSTC` or `CARGO_BUILD_RUSTC` when either is set, otherwise
`rustc` on PATH - selected by `scripts/rust_tools.py`. Under
`crates/frame-pool/check.sh` the pin is held by its own `RUSTUP_TOOLCHAIN` and
`rustc --version` check; run directly, this script does not check the compiler
against `rust-toolchain.toml`
(`scripts/x86_smoke.py` is the smoke with the pin guard).

The serial oracle is exact, not a substring match: every complete line must be
one of the expected lines, in order. On top of that an explicit discriminator
check rejects A's marker anywhere except A's own fill line and requires B's
remap line to load B's marker.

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
VECTORS_ADDR = 0x4008_1000
RO_BASE = 0x4008_8000
RW_LO = 0x4008_C000
STACK_LO = 0x4009_4000
IMAGE_END = 0x400A_4000
TABLES_LO = 0x4020_0000
TABLES_SIZE = 0x5000
TABLES_ARENA_HI = 0x4021_0000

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


def sections(image):
    """{name: (sh_type, sh_addr, sh_size)} from the section header table."""
    header = smoke.ELF_HEADER.unpack_from(image, 16)
    e_shoff, e_shentsize, e_shnum = header[5], header[10], header[11]
    e_shstrndx = header[12]
    found = {}
    if e_shoff == 0 or e_shnum == 0:
        return found
    raw = [SECTION_HEADER.unpack_from(image, e_shoff + index * e_shentsize)
           for index in range(e_shnum)]
    if e_shstrndx >= len(raw):
        return found
    names_offset = raw[e_shstrndx][4]
    for fields in raw:
        sh_name, sh_type, _flags, sh_addr = fields[:4]
        sh_size = fields[5]
        end = image.find(b"\0", names_offset + sh_name)
        name = image[names_offset + sh_name:end].decode("ascii", "replace")
        found[name] = (sh_type, sh_addr, sh_size)
    return found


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


def instruction_blocks(elf):
    """Disassembly grouped by symbol label.

    Same tool selection and failure rule as `symbols`: the `llvm-objdump` of the
    compiler cargo would run, and `rust_tools.ToolProblem` when it cannot answer.
    """
    disassembly = rust_tools.llvm_tool_output("llvm-objdump", ["-d", elf])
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
    """(encoding, "mnemonic operands") with `nop` padding removed."""
    found = []
    for _addr, encoding, mnemonic, operands in instructions:
        if mnemonic == "nop":
            continue
        text = " ".join(operands.split())
        found.append((encoding, f"{mnemonic} {text}" if text else mnemonic))
    return found


def check_image(path):
    """Static ELF, layout, provenance and disassembly checks for the image."""
    errors = list(smoke.verify_elf(path))
    with open(path, "rb") as handle:
        image = handle.read()
    if errors:
        return errors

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
    for name in (".m2bf_bss", ".m2bf_stack"):
        section = sections(image).get(name)
        if section is None or section[0] != SHT_NOBITS:
            errors.append(f"{path}: {name} is not a NOBITS section")
    if TABLES_LO + TABLES_SIZE > TABLES_ARENA_HI:
        errors.append(f"{path}: the tables leave the arena below {TABLES_ARENA_HI:#x}")

    # --- Symbols at their contractual addresses. ---------------------------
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
    for name in ("__m2bf_publish_leaf", "__m2bf_withdraw_leaf",
                 "__m2bf_enable_mmu", "keruba_kernel_main", "m2bf_unexpected",
                 "m2bf_mmu_already_on"):
        if name not in found:
            errors.append(f"{path}: symbol {name!r} is missing")

    # --- Disassembly: the reviewed leaf sequences, no atomic RMW. ----------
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

    for name, expected in (("__m2bf_publish_leaf", PUBLISH_INSTRUCTIONS),
                           ("__m2bf_withdraw_leaf", WITHDRAW_INSTRUCTIONS)):
        instructions = blocks.get(name)
        if not instructions:
            errors.append(f"{path}: no disassembly block for {name}")
            continue
        found = instruction_sequence(instructions)
        if found != expected:
            errors.append(f"{path}: {name} is {found!r}, expected {expected!r}")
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


def wait_for_scenario(process, log_path, timeout_s):
    """Poll until the ordered lines appear, a forbidden line does, or timeout."""
    deadline = time.monotonic() + timeout_s
    while True:
        lines = smoke.read_lines(log_path)
        bad = forbidden(lines, EXPECTED_LINES)
        if bad:
            return "forbidden", lines, bad
        if ordered_complete(lines, EXPECTED_LINES):
            return "ok", lines, []
        exit_code = process.poll()
        if exit_code is not None:
            lines = smoke.read_lines(log_path)
            bad = forbidden(lines, EXPECTED_LINES)
            if bad:
                return "forbidden", lines, bad
            if ordered_complete(lines, EXPECTED_LINES):
                return "ok", lines, []
            return f"exited ({exit_code})", lines, []
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return "timeout", smoke.read_lines(log_path), []
        time.sleep(min(0.02, remaining))


def settle(process, log_path, seconds):
    """Require clean guest stop and inspect the final log before cleanup."""
    try:
        exit_code = process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        return "did not stop after the expected lines", smoke.read_lines(log_path), []
    lines = smoke.read_lines(log_path)
    bad = forbidden(lines, EXPECTED_LINES)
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
    errors = check_image(elf)
    if errors:
        for error in errors:
            print(f"m2b-frame-smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL
    print("  image: layout, symbols, leaf sequences OK")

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
            status, lines, bad = wait_for_scenario(process, log_path, args.timeout)
            if status == "ok":
                status, lines, bad = settle(process, log_path, args.settle)
        finally:
            smoke.terminate(process)

    print(f"  serial log: {log_path}")
    print(f"  image sha256: {smoke.sha256(elf)}")
    print(f"  serial lines: {lines!r}")
    if status == "ok":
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
