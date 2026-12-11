#!/usr/bin/env python3
"""Audit and boot the M2b terminal-slot panic image once.

`docs/m2b-frame-pool.md` section 10 is the normative text; this script is the
gate. It is the second half of the M2b frame-pool evidence and it shares
nothing with the clean image's oracle:

    python3 terminal_smoke.py               # build, audit, boot, compare
    python3 terminal_smoke.py --mutations   # ... plus the rejection evidence
    python3 terminal_smoke.py --run         # interactive boot, no gate

What it gates
-------------
The image is `kernel/m2b-frame-probe`'s second bin (`--features panic-image`),
built into `target/m2b-frame-terminal/build`. It does not enable the MMU: it
installs the same sixteen-slot vector table the clean image installs, switches
to `SP_EL0`, executes one pinned `svc #0`, and must be taken through the
current-EL SP_EL0 synchronous slot at `VBAR_EL1 + 0x000`, which is
`mov x0, #0; b m2bf_unexpected`. From there it must print the banner carrying
`kind=0`, `ESR_EL1 = 0x5600_0000`, `ELR_EL1` at the instruction after the pinned
`svc`, and the EL1t `SPSR_EL1`, and the machine must stop.

Statically, before anything boots:

* exactly three PT_LOADs at the pinned addresses and sizes, no duplicate
  virtual address, the record `SHT_NOBITS` at 0x4009_3000 of size 0x120, the
  stack a 64 KiB NOBITS window, and no tables arena at all (this image has no
  regime, so a `.m2bf_tables` section would mean the wrong image);
* this probe's marker in the image and neither the clean image's marker nor
  another milestone's, so the clean image cannot be booted as evidence here and
  this image cannot be booted as evidence there;
* `_start`, `__image_start`, `__image_end`, the stack symbols, both record
  symbols and all sixteen vector slot labels at their contractual addresses;
* all sixteen slot bodies through `frame_smoke.vector_slot_errors`: fifteen
  `mov x0, #kind; b m2bf_unexpected`, and the `+0x200` slot one branch to the
  recoverable handler (the same table the clean image links, unchanged);
* the linked recoverable handler through `frame_smoke.handler_errors` and
  `__m2bf_probe_read` through the clean image's pinned two instructions: the
  fragments the terminal path depends on are checked instruction for
  instruction. The rest of `vectors.s` (`__m2bf_enable_mmu`, linked but never
  run here, and `m2bf_mmu_already_on`) is covered by the enforced digest and by
  symbol presence, not by an instruction audit;
* `__m2bf_sp0_sync_probe` is exactly `msr SP_EL0, x0; msr SPSel, #0; msr NZCV,
  xzr; isb; svc #0; mov x0, #0xff; b m2bf_unexpected`, `__m2bf_sp0_svc` names
  the `svc` itself, and the image contains no atomic RMW from the three
  families the clean image's scan enumerates - over every 4-byte unit of its own
  executable section, with its `.word` data words decoded back to instructions
  (`clean.executable_word_errors`, the same scan and the same closed list). This
  image's section is pinned by its own `EXEC_SECTION`, `.m2bfp_rx` at
  `0x4008_0000` for `0x8000` bytes, and the vector-table rule uses this image's
  `VECTORS_ADDR`; a `.word` the pinned disassembler cannot decode must be named
  by an instruction of the same section, as in the clean image. So this image's
  literal pool is matched too, and its extent is its own pin rather than the
  clean image's;
* the image's SHA-256 is the reviewed value, checked before boot. A rebuilt or
  patched image fails the gate instead of quietly redefining what "the exact
  lines" mean.

On the serial side the oracle is exact: the boot line, the `SP_EL0` switch
line, the banner and the location line, in that order, once each, with nothing
else, on a settled log, and a clean PSCI power-off. Two fields are relations,
not addresses:

* `elr=` is this image's `__m2bf_sp0_svc` symbol plus four bytes - the
  architecture's preferred return address for an SVC is the instruction after
  it - and the static audit pins that the symbol sits on the `svc` and that the
  word after it is the pinned fall-through;
* the location line is matched as a pattern, because the line and column move
  with any edit to `panic_image.rs`; only the file is pinned.

The `esr=` field is a decoded constant (EC 0x15, IL 1, ISS 0), the `spsr=` field
is the EL1t mode with DAIF masked and NZCV cleared by the image, and `kind=0`
is the `+0x000` slot's own immediate. Section 10 of the contract states the
boundary:
this exercises one of the fifteen terminal slots, not the other fourteen, not
the regime (the MMU stays off), and not a general exception handler.

Exit codes
----------
  0  the probe produced its exact lines in order and powered off cleanly
  1  a check failed (image check, wrong or missing line, build, mutation)
  2  the boot timed out waiting for its lines
  3  the environment is unusable (no QEMU, other QEMU version, pinned machine)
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
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(REPO, "scripts"))
sys.path.insert(0, HERE)
import rust_tools  # noqa: E402  (the shared compiler/tool choice lives here)
import smoke  # noqa: E402  (the shared QEMU/ELF helpers live here)
import frame_smoke as clean  # noqa: E402  (the clean image's reviewed checks)

# --- Pinned probe profile (must match docs/m2b-frame-pool.md section 10) -----
# The machine, CPU and QEMU release are the clean probe's; the two images differ
# in layout and scenario, not in the platform they are pinned to.
QEMU_VERSION = clean.QEMU_VERSION
MACHINE = clean.MACHINE
CPU = clean.CPU
SMP = clean.SMP
RAM_MIB = clean.RAM_MIB

TARGET_TRIPLE = clean.TARGET_TRIPLE
PACKAGE = clean.PACKAGE
FEATURE = "panic-image"
BIN = "m2b-frame-panic-probe"
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", BIN)
DEFAULT_TARGET_DIR = os.path.join(REPO, "target", "m2b-frame-terminal", "build")

# The three-LOAD envelope `linker-panic.ld` asserts. The RX window, the vector
# page, the record address and the stack are the clean image's numbers; there
# is no tables arena and no fourth LOAD.
IMAGE_BASE = 0x4008_0000
TEXT_END = 0x4008_8000
# This image's own executable section: `linker-panic.ld` gives it a different
# name from the clean image's, so the atomic scan is pinned to `m2bfp_rx` here
# rather than inheriting the clean image's pin.
EXEC_SECTION = (".m2bfp_rx", IMAGE_BASE, TEXT_END - IMAGE_BASE)
VECTORS_ADDR = 0x4008_1000
RO_BASE = 0x4008_8000
RW_LO = 0x4008_C000
STACK_LO = 0x4009_4000
IMAGE_END = 0x400A_4000
RECORD_ADDR = 0x4009_3000
RECORD_BYTES = 0x120
RECORD_END = RECORD_ADDR + RECORD_BYTES

# The image installs the top of its own boot stack, which `linker-panic.ld`
# places at IMAGE_END.
SP_EL0_PLANTED = IMAGE_END

VECTOR_SLOTS = clean.VECTOR_SLOTS

# Build markers in .rodata. This probe's marker is never printed; it is what
# binds the booted file to this script, and requiring the clean image's marker
# to be absent is what keeps the two images' evidence apart.
PROBE_MARKER = b"M2b frame-pool terminal-slot panic probe"
FOREIGN_MARKERS = (clean.PROBE_MARKER, *clean.FOREIGN_MARKERS)

PREFIX = "M2B FRAME PANIC: "
BOOT_LINE = PREFIX + "boot ok, el=1 spsel=1 daif_masked=yes aff0=0 mmu_off=yes"
SVC_LINE = (PREFIX + "selecting SP_EL0 and issuing svc #0, "
            f"sp_el0={SP_EL0_PLANTED:#x}")
BANNER = "\u00a1AY KERUBA! "

# The syndrome the architecture forces for this exception, and the mode it forces
# for the captured PSTATE. Section 10 decodes both:
#   ESR_EL1  = EC 0x15 (SVC in AArch64) << 26 | IL 1 << 25 | ISS 0
#            = 0x5600_0000
#   SPSR_EL1 = NZCV 0 (the image clears PSTATE.NZCV before the SVC)
#            | DAIF 0x3c0 (masked by `_start` and never unmasked)
#            | M 0b0100 (EL1t: SPSel was 0 when the exception was taken)
#            = 0x0000_03c4
ESR_AT_SVC = 0x5600_0000
SPSR_AT_SVC = 0x0000_03C4
PROBE_KIND = 0

# The location line the panic formatter appends. Only the file is pinned: the
# line and column move with any edit above the `panic!` in `panic_image.rs`.
LOCATION_RE = re.compile(
    r"^  at kernel/m2b-frame-probe/src/panic_image\.rs:[0-9]+:[0-9]+$")
# One line the pattern accepts, used to show the comparator accepts a real set of
# expected lines. It is a sample, never the booted log's line.
LOCATION_SAMPLE = "  at kernel/m2b-frame-probe/src/panic_image.rs:1:1"

# `__m2bf_sp0_sync_probe`, as the linked image must contain it. The last
# instruction branches to the fail-stop and its displacement is the linker's, so
# it is checked by target instead of by encoding.
SP0_PROBE_INSTRUCTIONS = [
    ("d5184100", "msr SP_EL0, x0"),
    ("d50040bf", "msr SPSel, #0x0"),
    ("d51b421f", "msr NZCV, xzr"),
    ("d5033fdf", "isb"),
    ("d4000001", "svc #0"),
    ("d2801fe0", "mov x0, #0xff"),
]
# Index of the `svc` inside that sequence; `__m2bf_sp0_svc` must name it, and
# `ELR_EL1` on the exception must be four bytes past it.
SVC_INDEX = 4
SVC_TO_NEXT = 4

# The reviewed artifact. `run_once` refuses any other digest, so a compiler or
# code change that moves one byte of the image fails the gate instead of
# quietly redefining what "the exact lines" mean. Update it only with review.
EXPECTED_IMAGE_SHA256 = (
    "d15d9983a304feab9cbcbb2d4d3cebea43d2841699c4c8a22fc052488aced5bd"
)

EXIT_OK, EXIT_FAIL, EXIT_TIMEOUT, EXIT_ENV = 0, 1, 2, 3
EXIT_USAGE = 4


class Parser(argparse.ArgumentParser):
    """A usage error must not be reported as the timeout exit code (2)."""

    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: error: {message}", file=sys.stderr)
        raise SystemExit(EXIT_USAGE)


def env_problem(message):
    print(f"m2b-terminal-smoke: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


# --- Static audit -----------------------------------------------------------

def probe_errors(blocks, found):
    """The seven-instruction probe, its `svc` label and the ELR relation."""
    errors = []
    head = blocks.get("__m2bf_sp0_sync_probe")
    tail = blocks.get("__m2bf_sp0_svc")
    if not head:
        return ["no disassembly block for __m2bf_sp0_sync_probe"]
    if not tail:
        return ["no disassembly block for __m2bf_sp0_svc"]
    # `instruction_blocks` starts a new block at every label, so the probe is
    # split in two at its own `svc` label. Re-join the halves, and require the
    # second to continue exactly where the first ends, so the label cannot hide
    # an instruction between them.
    head_addresses = [entry[0] for entry in head if entry[2] != "nop"]
    tail_addresses = [entry[0] for entry in tail if entry[2] != "nop"]
    if head_addresses and tail_addresses and \
            tail_addresses[0] != head_addresses[-1] + 4:
        errors.append(f"__m2bf_sp0_svc starts at {tail_addresses[0]:#x}, not at the "
                      f"instruction after __m2bf_sp0_sync_probe's end "
                      f"{head_addresses[-1] + 4:#x}")
    actual = clean.instruction_sequence(head) + clean.instruction_sequence(tail)
    pinned = len(SP0_PROBE_INSTRUCTIONS) + 1
    if len(actual) != pinned:
        errors.append(f"the probe is {len(actual)} instructions, not the {pinned} "
                      f"pinned ones")
    # Check every pinned instruction that is there: a length error above must not
    # mask which instruction moved.
    for index, (encoding, text) in enumerate(SP0_PROBE_INSTRUCTIONS):
        if index >= len(actual):
            errors.append(f"probe instruction {index} is missing")
        elif actual[index] != (encoding, text):
            errors.append(f"probe instruction {index} is {actual[index]!r}, not "
                          f"{(encoding, text)!r}")
    fail_stop = found.get("m2bf_unexpected")
    if not actual:
        errors.append("the probe has no instructions")
    else:
        match = clean.TARGET_AT.search(actual[-1][1])
        if (not actual[-1][1].startswith("b ") or fail_stop is None or not match
                or int(match.group(1), 16) != fail_stop
                or match.group(2) != "m2bf_unexpected"):
            errors.append(f"the probe's last instruction is {actual[-1][1]!r}, not a "
                          f"branch to the fail-stop at {fail_stop!r}")
    svc = found.get("__m2bf_sp0_svc")
    entry = found.get("__m2bf_sp0_sync_probe")
    if svc is None or entry is None:
        errors.append("the probe's entry or svc label is missing")
    else:
        want = entry + 4 * SVC_INDEX
        if svc != want:
            errors.append(f"__m2bf_sp0_svc is at {svc:#x}, not at the pinned svc "
                          f"instruction {want:#x}")
    return errors


def check_image(path):
    """Static ELF, layout, provenance and disassembly checks for the image.

    Returns `(errors, symbols)`; the symbols are the read the caller builds the
    expected `elr=` field from, so the oracle and the audit agree.
    """
    errors = list(smoke.verify_elf(path))
    found = {}
    with open(path, "rb") as handle:
        image = handle.read()
    if errors:
        return errors, found

    # --- Provenance. -------------------------------------------------------
    if PROBE_MARKER not in image:
        errors.append(f"{path}: lacks {PROBE_MARKER!r}, so it is not the M2b "
                      "terminal-slot panic image")
    for foreign in FOREIGN_MARKERS:
        if foreign in image:
            errors.append(f"{path}: contains {foreign!r}, so it is another image")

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
        errors.append(f"{path}: has a .m2bf_tables section, so it is a "
                      "regime image, not this one")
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
    for name in ("__m2bf_sp0_sync_probe", "__m2bf_sp0_svc", "m2bf_unexpected",
                 "keruba_kernel_main", "__m2bf_spx_sync_handler",
                 "__m2bf_enable_mmu", "m2bf_mmu_already_on", "__m2bf_probe_read"):
        if name not in found:
            errors.append(f"{path}: symbol {name!r} is missing")

    # --- Disassembly: the shared fragment, then this image's own code. ------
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
    errors.extend(f"{path}: {problem}" for problem in probe_errors(blocks, found))
    return errors, found


# --- Serial oracle ----------------------------------------------------------

def expected_lines(svc):
    """The four expected lines, with the ELR relation built from the symbol."""
    return (
        BOOT_LINE,
        SVC_LINE,
        f"{BANNER}kernel panic: M2b frame panic: unexpected exception "
        f"kind={PROBE_KIND} esr={ESR_AT_SVC:#x} "
        f"elr={svc + SVC_TO_NEXT:#x} spsr={SPSR_AT_SVC:#x}",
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


def target_dir(args):
    return args.target_dir or DEFAULT_TARGET_DIR


def elf_path(args):
    return os.path.join(target_dir(args), BUILD_TRIPLE_DIR)


def build(args):
    """Build the image; return its path or None on failure."""
    elf = elf_path(args)
    if args.no_build:
        return elf
    argv = ["cargo", "build", "--release", "--locked", "--offline",
            "-p", PACKAGE, "--features", FEATURE]
    env = dict(os.environ)
    # Isolated build directory: never the clean image's, never `target/`.
    env["CARGO_TARGET_DIR"] = target_dir(args)
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    if completed.returncode != 0:
        print(completed.stdout)
        print("m2b-terminal-smoke: build failed", file=sys.stderr)
        return None
    return elf


def run_once(qemu, args):
    elf = build(args)
    if elf is None:
        return EXIT_FAIL
    if not os.path.exists(elf):
        print(f"m2b-terminal-smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    errors, found = check_image(elf)
    if errors:
        for error in errors:
            print(f"m2b-terminal-smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL
    svc = found.get("__m2bf_sp0_svc")
    if svc is None:
        print("m2b-terminal-smoke: image check: no __m2bf_sp0_svc symbol",
              file=sys.stderr)
        return EXIT_FAIL
    expected = expected_lines(svc)
    digest = smoke.sha256(elf)
    if digest != EXPECTED_IMAGE_SHA256:
        print(f"m2b-terminal-smoke: image hash: {elf} is {digest}, not the "
              f"reviewed {EXPECTED_IMAGE_SHA256}; the oracle pins this exact "
              f"artifact (see docs/m2b-frame-pool.md section 10)", file=sys.stderr)
        return EXIT_FAIL
    print("  image: layout, markers, slot bodies, handler and probe OK")
    print(f"  image sha256: {digest} (the reviewed artifact)")

    os.makedirs(args.log_dir, exist_ok=True)
    log_path = os.path.join(args.log_dir, "terminal.serial.log")
    err_path = os.path.join(args.log_dir, "terminal.qemu.stderr")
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
        print("  probe: OK (exact lines in order, machine stopped cleanly)")
        return EXIT_OK
    if status == "timeout":
        print("m2b-terminal-smoke: TIMEOUT", file=sys.stderr)
        return EXIT_TIMEOUT
    if status == "forbidden":
        print(f"m2b-terminal-smoke: FAILED ({bad!r})", file=sys.stderr)
        return EXIT_FAIL
    print(f"m2b-terminal-smoke: FAILED (qemu {status})", file=sys.stderr)
    return EXIT_FAIL


def run_interactive(qemu, args):
    elf = build(args)
    if elf is None:
        return EXIT_FAIL
    argv = clean.qemu_argv(qemu, elf, interactive=True)
    print(f"$ {' '.join(shlex.quote(a) for a in argv)}")
    print("(QEMU: Ctrl-A then X to quit)")
    return subprocess.call(argv, cwd=REPO)


# --- Rejection evidence -----------------------------------------------------
# Each row is one deliberate defect the gate must refuse for a stated reason.
# The image rows patch the built artifact (so they need no second build and no
# second boot); the oracle rows perturb the expected lines in process, which is
# how an exact comparison is shown to be exact rather than a prefix match.

ORACLE_MUTATIONS = [
    ("kind 1 instead of the +0x000 slot's kind", 2, "kind=0", "kind=1",
     "settled serial line 3"),
    ("ESR without the IL bit", 2, "esr=0x56000000", "esr=0x54000000",
     "settled serial line 3"),
    ("ELR at the svc instead of the instruction after it", 2, None, None,
     "settled serial line 3"),
    ("EL1h SPSR instead of EL1t", 2, "spsr=0x3c4", "spsr=0x3c5",
     "settled serial line 3"),
    ("the boot line's spsel read back as 0", 0, "spsel=1", "spsel=0",
     "settled serial line 1"),
]


def oracle_mutation_errors(svc):
    """Show the comparator accepts the real lines and refuses each perturbation."""
    errors = []
    expected = list(expected_lines(svc))
    # The oracle's input is serial text, so the self-acceptance check runs on a
    # concrete rendering of the location line; the pattern itself is exercised by
    # `line_matches` for that sample.
    concrete = [LOCATION_SAMPLE if isinstance(item, re.Pattern) else item
                for item in expected]
    state, reason = judge(concrete, expected)
    if state != "ok":
        errors.append(f"the oracle refuses its own expected lines ({state}: {reason})")
    for name, index, old, new, phrase in ORACLE_MUTATIONS:
        mutated = list(expected)
        if old is None:
            # The ELR row: rebuild the banner so the field points at the svc.
            mutated[index] = expected[index].replace(
                f"elr={svc + SVC_TO_NEXT:#x}", f"elr={svc:#x}")
        else:
            if old not in expected[index]:
                errors.append(f"oracle mutation {name!r}: {old!r} is not in line "
                              f"{index + 1}")
                continue
            mutated[index] = expected[index].replace(old, new)
        if mutated[index] == expected[index]:
            errors.append(f"oracle mutation {name!r} did not change anything")
            continue
        state, reason = judge(mutated, expected)
        if state != "forbidden" or reason is None or phrase not in reason:
            errors.append(f"oracle mutation {name!r} was not refused as {phrase!r} "
                          f"({state}: {reason})")
    # One extra line after the four: the settled log must be nothing else.
    state, reason = judge(concrete + [BOOT_LINE], expected)
    if state != "forbidden" or reason is None or "unexpected complete line" not in reason:
        errors.append(f"an extra fifth line was not refused ({state}: {reason})")
    return errors


IMAGE_MUTATIONS = [
    ("the +0x000 slot takes kind 1", VECTORS_ADDR, 0xd2800020, "slot sp0_sync"),
    (
        "the +0x000 slot branches to the recoverable handler",
        VECTORS_ADDR + 4,
        None,
        "does not branch to the fail-stop",
    ),
    ("the svc immediate changes from 0 to 1", None, 0xd4000021, "probe instruction 4"),
    ("SPSel is selected instead of SP_EL0", None, 0xd50041bf, "probe instruction 1"),
    ("PSTATE.NZCV is not cleared", None, 0xd503201f, "probe instruction 2"),
]


def image_mutation_errors(elf, found, args):
    """Each patched artifact must be refused for its stated reason."""
    errors = []
    with open(elf, "rb") as handle:
        image = handle.read()
    loads = clean.load_segments(image)
    probe = found.get("__m2bf_sp0_sync_probe")
    handler = found.get("__m2bf_spx_sync_handler")
    svc = found.get("__m2bf_sp0_svc")
    if probe is None or handler is None or svc is None:
        return ["the mutation base image lacks a symbol it needs"]
    for name, vaddr, word, phrase in IMAGE_MUTATIONS:
        if vaddr is None:
            # The probe rows name an instruction by index, not by address.
            index = int(phrase.rsplit(" ", 1)[1])
            vaddr = probe + 4 * index
        if word is None:
            # Retarget the slot's branch at the recoverable handler.
            displacement = (handler - (vaddr + 0x4)) >> 2
            word = 0x1400_0000 | (displacement & 0x03ff_ffff)
        try:
            mutated = clean.patch_word(image, loads, vaddr, word)
        except ValueError as error:
            errors.append(f"image mutation {name!r}: {error}")
            continue
        directory = os.path.join(args.log_dir, "mutations")
        os.makedirs(directory, exist_ok=True)
        path = os.path.join(directory, "mutated.elf")
        with open(path, "wb") as handle:
            handle.write(mutated)
        problems = check_image(path)[0]
        if not problems:
            errors.append(f"image mutation {name!r} was ACCEPTED - the image check "
                          "does not refuse this defect")
        elif not any(phrase in problem for problem in problems):
            errors.append(f"image mutation {name!r} was refused, but not for the "
                          f"stated reason ({phrase!r}); first problem: {problems[0]}")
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
                        help="reuse the existing image instead of building")
    parser.add_argument("--target-dir",
                        help=f"Cargo target directory (default {DEFAULT_TARGET_DIR})")
    parser.add_argument("--log-dir", default=os.path.join("target", "m2b-frame-terminal"),
                        help="where serial logs are written "
                             "(default target/m2b-frame-terminal)")
    parser.add_argument("--mutations", action="store_true",
                        help="also show the gate refusing each planted defect")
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
        return run_interactive(qemu, args)

    if args.mutations:
        # The image rows patch the artifact the gate is about to boot, so the
        # audit runs first and the boot still happens afterwards.
        elf = build(args)
        if elf is None or not os.path.exists(elf):
            print("m2b-terminal-smoke: build failed", file=sys.stderr)
            return EXIT_FAIL
        errors, found = check_image(elf)
        if errors:
            for error in errors:
                print(f"m2b-terminal-smoke: image check: {error}", file=sys.stderr)
            return EXIT_FAIL
        svc = found.get("__m2bf_sp0_svc")
        if svc is None:
            print("m2b-terminal-smoke: image check: no __m2bf_sp0_svc symbol",
                  file=sys.stderr)
            return EXIT_FAIL
        problems = (oracle_mutation_errors(svc)
                    + image_mutation_errors(elf, found, args)
                    + clean.word_mutation_errors(elf, args, check_image,
                                                section=EXEC_SECTION))
        if problems:
            for problem in problems:
                print(f"m2b-terminal-smoke: mutation: {problem}", file=sys.stderr)
            return EXIT_FAIL
        print(f"  mutations: {len(ORACLE_MUTATIONS) + 1} oracle and "
              f"{len(IMAGE_MUTATIONS) + len(clean.WORD_MUTATIONS)} image defects "
              "refused for the stated reason")

    exit_code = run_once(qemu, args)
    if exit_code == EXIT_OK:
        print("m2b-terminal-smoke: PASS")
    elif exit_code == EXIT_TIMEOUT:
        print("m2b-terminal-smoke: FAIL (timeout)")
    else:
        print("m2b-terminal-smoke: FAIL")
    return exit_code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
