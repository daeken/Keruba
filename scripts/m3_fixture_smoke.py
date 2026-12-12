#!/usr/bin/env python3
"""Keruba M3 fixture probe smoke test.

Boots the opt-in `m3-fixture-probe` image on the pinned machine, watches the
serial log for the exact evidence lines, and always tears the emulator down.

What this demonstrates and what it does not
-------------------------------------------
On this pinned emulator, CPU and machine the composed image installs one fixed
4 KiB translation regime, copies the two generated pages into two static
frames, enters the frozen fixture's bytes at EL0 `0x400078` with the projected
`SP`/`SPSR` and a zeroed general-register file, and stops fail-closed at the
fixture's own first `svc #0`, which it never services. One scenario is the
frozen fixture and must produce the accepted stop line; six scenarios are the
discriminators the design names (a different `svc` immediate, an `svc` one word
early, two single-register mutants, a different entry `SP_EL0`, a different
entry `SPSR_EL1`) and must each be refused with exactly the captured vector
the runner derives for that scenario's own page, `SP_EL0` and `SPSR_EL1`.

It does not prove anything about scheduling, user-memory ownership, the real
C1/C4-C7 materialisation path, Linux ABI compatibility, silicon or
verification: the frames are probe statics, and `docs/m3-fixture-probe.md` is
the normative text with the non-claims.

Static image checks go far beyond the runtime lines. The ELF must keep the
pinned three-segment shape and its alloc-section addresses and sizes; the two
generated page symbols must each be 4096 bytes and alone in their own section;
the 72-byte gate vector must be alone in its section and equal to the vector
derived from the frozen fixture; no second object may embed either page or the
gate; the sixteen vector slots, the capture body, the terminal stop handler and
the transition leaf must match their reviewed instruction sequences; the stop
handler must read its nine scalars only from the captured frame and its nine
expected operands only from the gate symbol; every memory instruction in the
blocks those checks cover must carry an addressing mode the checks read, so a
post-index, pre-index, register-offset or literal-pool form is refused rather
than passed over; the image must hold exactly one
`eret` and exactly one `hvc`; the boot function must write the saved `SCTLR_EL1`
symbol once, before the copy, and take the sole EL0 edge through the leaf.
`--selftest` runs the negative set for the runtime analysis on the host, with no
build and no emulator: a synthetic log that is right in every field must pass,
and each of a tampered field, a different `sctlr` value, a missing `sctlr`
field, an extra field, an extra line and a planted addressing mode must be
refused.

Toolchain
---------
`llvm-nm` and `llvm-objdump` are chosen by `scripts/rust_tools.py` from the
compiler cargo would run, so a compiler override cannot build the image and
leave another compiler's tools checking it. The `rustc:` line printed here is
informational; `scripts/x86_smoke.py` carries the pin guard.

Exit codes
----------
  0  every scenario produced its exact lines
  1  a scenario failed (wrong, missing or forbidden line, failed image check,
     build failure)
  2  a scenario timed out waiting for its lines
  3  the environment is unusable (no QEMU, other QEMU version, pinned machine
     unavailable, an unidentifiable or unrunnable compiler, an LLVM tool that
     cannot run, or the committed fixture is missing)
  4  this script was called wrongly
"""

from __future__ import annotations

import argparse
import os
import re
import shlex
import struct
import subprocess
import sys
import time

import m3_fixture_package as package
import rust_tools
import smoke

REPO = smoke.REPO

# --- Pinned profile (must match docs/m3-fixture-probe.md) -------------------
QEMU_VERSION = "11.1.4"
MACHINE = "virt-10.0,gic-version=3,virtualization=off,secure=off"
CPU = "cortex-a72"
SMP = "1"
RAM_MIB = "128"

TARGET_TRIPLE = "aarch64-unknown-none-softfloat"
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", "m3-fixture-probe")
PACKAGE = "m3-fixture-probe"

# Static layout the linker script asserts and the checks below re-derive.
IMAGE_BASE = 0x4008_0000
RX_END = 0x4008_8000
RO_BASE = 0x4008_8000
RW_BASE = 0x4008_D000
RW_MEMSZ = 0x1_C000
VECTORS_ADDR = 0x4008_1000
GATE_ADDR = 0x4008_8000
CODE_ADDR = 0x4008_9000
STACK_ADDR = 0x4008_A000
RODATA_ADDR = 0x4008_B000
SCTLR_ADDR = 0x4008_D000
PAGE = 0x1000
GATE_WORDS = 9
GATE_BYTES = 8 * GATE_WORDS

SECTIONS = (
    # (name, address, size, sh_type, must-have flags, must-not-have flags)
    (".m3fp_rx", IMAGE_BASE, RX_END - IMAGE_BASE, 1, (0x2, 0x4), (0x1,)),
    (".m3fp_gate", GATE_ADDR, PAGE, 1, (0x2,), (0x4, 0x1)),
    (".m3fp_code", CODE_ADDR, PAGE, 1, (0x2,), (0x4, 0x1)),
    (".m3fp_stack", STACK_ADDR, PAGE, 1, (0x2,), (0x4, 0x1)),
    (".m3fp_ro", RODATA_ADDR, 2 * PAGE, 1, (0x2,), (0x4, 0x1)),
    (".m3fp_data", RW_BASE, 0, 1, (0x2,), (0x4, 0x1)),
    (".m3fp_bss", RW_BASE, 0xC000, 8, (0x2, 0x1), (0x4,)),
    (".m3fp_boot_stack", 0x4009_9000, 0x1_0000, 8, (0x2, 0x1), (0x4,)),
)
ALLOC_SET = {name for name, _a, _s, _t, _h, _n in SECTIONS}

VECTOR_SLOTS = (
    (0x000, "sp0_sync"),
    (0x080, "sp0_irq"),
    (0x100, "sp0_fiq"),
    (0x180, "sp0_serror"),
    (0x200, "spx_sync"),
    (0x280, "spx_irq"),
    (0x300, "spx_fiq"),
    (0x380, "spx_serror"),
    (0x400, "lower_a64_sync"),
    (0x480, "lower_a64_irq"),
    (0x500, "lower_a64_fiq"),
    (0x580, "lower_a64_serror"),
    (0x600, "lower_a32_sync"),
    (0x680, "lower_a32_irq"),
    (0x700, "lower_a32_fiq"),
    (0x780, "lower_a32_serror"),
)
LOWER_SYNC_SLOT = 0x400

CAPTURE = "m3f_lower_a64_capture"
PARK = "m3f_lower_a64_park"
LEAF = "m3f_entry_self_check"
REFUSED = "m3f_entry_refused"
STOP = "m3f_lower_a64_stop"
UNEXPECTED = "m3f_unexpected"
ENABLE_MMU = "m3f_enable_mmu"
COPY_PAGES = "m3f_copy_pages"
MAIN = "keruba_kernel_main"
REPORT = "arch_aarch64::emergency::report"

# Frame slots the stop handler may read, from the capture body's fixed layout.
FRAME_SLOTS = {
    "esr": 0x110,
    "elr": 0x100,
    "spsr": 0x108,
    "sp_el0": 0xF8,
    "x0": 0x00,
    "x1": 0x08,
    "x2": 0x10,
    "x8": 0x40,
    "x30": 0xF0,
}
FRAME_OFFSETS = sorted(FRAME_SLOTS.values())

# The nine gate words are read from the gate symbol, in this order.
GATE_ORDER = ("esr", "elr", "spsr", "sp_el0", "x0", "x1", "x2", "x8", "x30")

# Specials the capture body saves after the general registers.
SPECIALS = (
    ("SP_EL0", 0xF8),
    ("ELR_EL1", 0x100),
    ("SPSR_EL1", 0x108),
    ("ESR_EL1", 0x110),
    ("FAR_EL1", 0x118),
)

MARKER = "M3 fixture probe: "
FOREIGN_MARKERS = (
    b"M1 panic-path probe",
    b"M2 entry: probe complete",
    b"M2b frame-pool scratch probe",
    b"M3 EL0: probe complete",
)
PANIC_BANNER = "\u00a1AY KERUBA!"
PANIC_PREFIX = PANIC_BANNER + " kernel panic: "
EXPECTED_PREFIX = MARKER + "first svc from the fixture "
REFUSED_PREFIX = MARKER + "first svc refused "
PAYLOAD = bytes.fromhex("4b4552554241204d33000a")
PAYLOAD_HEX = "4b4552554241204d33000a"
# The three `svc` sites' next PCs in the frozen fixture. A log must never name
# another one: a stop build reports the first svc's, a refused service build the
# first svc's too, and a served build the second's, so the forbidden set is this
# one minus whichever the expected terminal line carries.
SVC_NEXT_PCS = ("elr=0x40008c", "elr=0x4000a0", "elr=0x4000ac")
# The service build's two terminal families. The served line carries the
# payload's hexadecimal form exactly once (it is the only place user bytes are
# ever rendered); the refusals never do.
SERVED_PREFIX = MARKER + "served write "
SERVICE_REFUSED_PREFIX = MARKER + "service refused "
# From the image's `SERVICE_CAPACITY`: the count refusal prints it, so it is
# pinned here the way `spsr=0x3c0` is rather than left to whatever is printed.
SERVICE_CAPACITY_TEXT = "0x40"
# The nine admission cases `m3f_check_admission` runs at boot, and the boot
# evidence line it prints after them.
ADMISSION_CASES = 9
ADMISSION_LINE = MARKER + "admission self-check ok cases=9"

# Symbols whose blocks must carry no return, no exception and no RMW.
SCANNED = tuple("__m3fp_vector_" + slot for _o, slot in VECTOR_SLOTS)
SCANNED = SCANNED + (CAPTURE, PARK, STOP)
# The blocks whose memory instructions must all be readable by `memory_operand`:
# the sixteen slots, the capture body, the park, the stop handler, the leaf, the
# copy loop and the enable sequence - the blocks the runner pins instruction by
# instruction, where an access the parser cannot see would be accepted instead
# of refused. `keruba_kernel_main` is not here: it is compiler-generated boot
# code containing register-offset forms (`[x21, x11, lsl #3]`), and no check
# claims to enumerate the boot function's memory accesses - its claims are the
# order of its three calls, the one modelled store of the SCTLR word and the
# def-use handover behind it.
PINNED_BLOCKS = SCANNED + (LEAF, COPY_PAGES, ENABLE_MMU)

# Atomic read-modify-write families: the exclusive pair forms, the LSE
# at/react/compare-and-swap forms in every width and ordering, and FEAT_LS64.
# Matched as mnemonic prefixes because objdump appends width and order suffixes
# (`stxrb`, `casal`, `swplh`, `ldaddb`, `st64bv`).
EXCLUSIVE_RE = re.compile(
    r"(?:cas|swp|ldadd|ldclr|ldeor|ldset|ldsmax|ldsmin|ldumax|ldumin"
    r"|ldxr|ldxp|ldaxr|ldaxp|stxr|stxp|stlxr|stlxp|ld64b|st64b)")
INSN_RE = re.compile(r"^([0-9a-f]+):\s+[0-9a-f]{8}\s+(\S+)(.*)$")
LABEL_RE = re.compile(r"^([0-9a-f]+) <(\S+)>:")
# `llvm-nm -S` columns: address, size, one-letter kind, then the name (a
# demangled name may contain spaces, so the name is the rest of the line).
SYMBOL_RE = re.compile(r"^([0-9a-f]+)\s+([0-9a-f]+)\s+(\S)\s+(.*\S)\s*$")
TARGET_RE = re.compile(r"^(?:0x)?([0-9a-f]+)(?:\s|<)")
# A single `[base]` or `[base, #imm]` operand, the only addressing mode these
# checks read. The immediate may be signed and in either base (`#-0x10`).
BRACKET_RE = re.compile(
    r"^\[\s*(x\d+|sp)(?:\s*,\s*#([+-]?(?:0x[0-9a-f]+|\d+)))?\s*\]$")
REGISTER_RE = re.compile(r"^(?:x\d+|w\d+|sp|wsp)$")
# A load whose destination is not an x-register reads fewer than eight bytes.
# Every field the stop handler loads - a frame slot, a gate word, the boot SCTLR
# word - is eight bytes, so each load must name an x-register and not merely use
# `ldr`: `ldr w9, [x0]` is the same mnemonic and the same offset as `ldr x9`.
X_REGISTER_RE = re.compile(r"^x\d+$")
# Mnemonics that write their first operand in the forms this image uses, used
# by the boot-SCTLR def-use rule. A writing form outside this list is not
# modelled, the same text-shaped limit as the rest of the disassembly checks.
DEST_MNEMONICS = frozenset((
    "mov", "movk", "movn", "mrs", "adr", "add", "adds", "sub", "subs",
    "and", "ands", "orr", "eor", "eors", "bic", "bics", "lsl", "lsr",
    "asr", "ror", "ubfx", "sbfx", "ubfiz", "sbfiz", "bfi", "bfxil",
    "csel", "csinc", "csinv", "csneg", "cset", "csetm", "ldr", "ldrb",
    "ldrh", "ldrsb", "ldrsh", "ldrsw", "ldur", "ldurb", "ldurh",
    "ldursb", "ldursh", "ldursw", "ldp",
))
# Mnemonics that address memory through a bracketed operand. `memory_operand`
# reads only `[base]` and `[base, #imm]`, so `check_addressing_modes` refuses
# every other form of these mnemonics in the blocks it walks: a post-index,
# pre-index, register-offset or literal-pool form would be invisible to the
# address checks rather than refused by them.
MEMORY_MNEMONICS = frozenset((
    "ldr", "ldrb", "ldrh", "ldrsb", "ldrsh", "ldrsw",
    "ldur", "ldurb", "ldurh", "ldursb", "ldursh", "ldursw",
    "str", "strb", "strh", "stur", "sturb", "sturh",
    "ldp", "stp",
))
# The store forms a handler may use on its own frame, with the bytes each one
# writes: `check_stop` needs the width to bound a write inside the 0x100 bytes.
STORE_WIDTHS = {"stp": 16, "str": 8, "stur": 8, "strh": 2, "sturh": 2,
                "strb": 1, "sturb": 1}
NAME_TOKENS = ("syscall", "dispatch", "pipe", "filedescriptor",
               "file_descriptor", "descriptor", "exitstatus", "exit_status",
               "errno")
# The symbols the reviewed panic path may reach: `core`'s formatter machinery
# and its trait implementations, the unwind entry, the report routine, and this
# crate's own terminal handlers. Nothing else is on that path.
ALLOWED_CALLEE_PREFIXES = (
    "core::", "<core::", "<u64 as ", "<usize as ", "<u32 as ", "<i32 as ",
    "<&str as ", "<&bool as ", "<bool as ",
    "__rustc::rust_begin_unwind", REPORT,
    REFUSED, UNEXPECTED, STOP,
)

EXIT_OK = 0
EXIT_FAIL = 1
EXIT_TIMEOUT = 2
EXIT_ENV = 3
EXIT_USAGE = 4

PAGE_SYMBOLS = ("M3FP_CODE_PAGE", "M3FP_STACK_PAGE")

# --- The service slice's fixed geometry and symbols --------------------------
#
# The fourteen-word service vector sits in the gate section, past the nine gate
# words, at a fixed offset the linker script asserts.
SERVICE_ADDR = GATE_ADDR + 0x80
SERVICE_WORDS = package.SERVICE_WORDS
SERVICE_BYTES = 8 * SERVICE_WORDS
# `Sink`: two 8-byte fields and a 0x40-byte copy; the static is one `.bss` item
# of this size and `m3f_check_sink` bounds its zero/readback loop by it.
SINK_BYTES = 0x50
ADMIT = "m3f_service_admit"
COPY_USER = "m3f_copy_user"
CHECK_SINK = "m3f_check_sink"
CHECK_ADMISSION = "m3f_check_admission"
SERVICE_BOOT = "m3f_service_boot"
SERVICE_RETURN = "m3f_service_return"
SERVICE_SERVED = "m3f_service_served"
SERVICE_REFUSED = "m3f_service_refused"
SERVICE_SYMBOLS = (ADMIT, COPY_USER, CHECK_SINK, CHECK_ADMISSION, SERVICE_BOOT,
                   SERVICE_RETURN, SERVICE_SERVED, SERVICE_REFUSED)
SERVICE_SINK = "M3FP_SINK"
SERVICE_VECTOR = "M3FP_SERVICE"
# The service handler's own callees. The four Rust functions demangle into this
# crate's module path; the three `extern "C"` ones are their own names. Only a
# service build adds these to the call graph's allowed set.
SERVICE_CALLEES = (
    "m3_fixture_probe::image::m3f_service_count",
    "m3_fixture_probe::image::m3f_service_pointer",
    "m3_fixture_probe::image::m3f_service_context",
    "m3_fixture_probe::image::m3f_service_served",
    ADMIT,
    COPY_USER,
    SERVICE_RETURN,
)
# The seven calls the service handler makes, each exactly once: the admission
# decision, the bounded copy, the three refusals, the served line and the return
# leaf. The suffix is matched against the defined symbol names, which end with
# the function name however the crate and module are mangled ahead of it.
SERVICE_CALLS = (
    ("admit", "m3f_service_admit"),
    ("copy user", "m3f_copy_user"),
    ("count refusal", "m3f_service_count"),
    ("pointer refusal", "m3f_service_pointer"),
    ("served line", "m3f_service_served"),
    ("context refusal", "m3f_service_context"),
    ("return leaf", "m3f_service_return"),
)


class Parser(argparse.ArgumentParser):
    """A usage error must not be reported as the timeout exit code (2)."""

    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: error: {message}", file=sys.stderr)
        raise SystemExit(EXIT_USAGE)


class Scenario:
    """One build configuration, its own target directory and exact lines."""

    def __init__(self, name, installed_sp, installed_spsr, accepted):
        self.name = name
        # A service build serves the fixture's `write` and stops at the exit that
        # follows it; the stop builds stop at the first `svc`. The name prefix is
        # the one place that distinction is made.
        self.service = name.startswith("service-")
        # Only the four discriminator scenarios run a mutated page; `sp-el0` and
        # `spsr-nzcv` run the frozen page with one installed literal changed.
        self.mutant = name if name in package.MUTANTS else None
        self.features = ("image",) if name == "fixture" else ("image", name)
        self.sp = installed_sp
        self.spsr = installed_spsr
        # `accepted` selects the stop build's line shape, accepted or refused.
        # It is inert for a service build: `expected_terminal` returns on the
        # `scenario.service` branch before reading it, and `SERVICE_REASONS` is
        # where a service scenario's served-or-refused outcome lives.
        self.accepted = accepted

    def target_dir(self):
        # Per-scenario Cargo target directory. Never the M1 default `target/`.
        return os.path.join(REPO, "target", "m3-fixture-smoke", "build", self.name)

    def elf_path(self):
        return os.path.join(self.target_dir(), BUILD_TRIPLE_DIR)


FROZEN_SP = package.ENTRY_SP
FROZEN_SPSR = package.ENTRY_SPSR

# The refusal line reports the emulator's pre-MMU boot `SCTLR_EL1`, read back
# through `M3FP_BOOT_SCTLR` rather than claimed. Its value is pinned to this
# profile (QEMU 11.1.4, `cortex-a72`) in the same way `spsr=0x3c0` is: a model
# whose reset state differs must refuse the line, not pass it silently.
BOOT_SCTLR_TEXT = "0xc50838"
SCENARIOS = (
    Scenario("fixture", FROZEN_SP, FROZEN_SPSR, True),
    Scenario("svc-imm", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("wrong-site", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("movz-x2", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("movz-x8", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("sp-el0", 0x0040_2F80, FROZEN_SPSR, False),
    Scenario("spsr-nzcv", FROZEN_SP, 0x8000_03C0, False),
    # The service slice: the first `svc` is served, the second one (the exit) is
    # the terminal observation. `service-write` is the positive; the other five
    # each move one word of the frozen page so exactly one gate or admission
    # branch refuses it.
    Scenario("service-write", FROZEN_SP, FROZEN_SPSR, True),
    Scenario("service-nr", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("service-guard", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("service-bigcount", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("service-zero", FROZEN_SP, FROZEN_SPSR, False),
    Scenario("service-exitcode", FROZEN_SP, FROZEN_SPSR, True),
)

# The refusal each service scenario must produce; `None` is the served line.
# The set is closed on the five mutants in `scripts/m3_fixture_package.py`.
SERVICE_REASONS = {
    "service-write": None,
    "service-exitcode": None,
    "service-nr": "context",
    "service-guard": "pointer",
    "service-bigcount": "count",
    "service-zero": "count",
}


def env_problem(message):
    print(f"m3-fixture-smoke: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


def toolchain_problem():
    """Why this run's compiler cannot be identified or run, or None.

    A set compiler wrapper, a compiler that cannot be executed and a compiler
    that prints no version line are all environment problems: nothing has been
    built or booted yet, so reporting them as a failed scenario would name the
    wrong thing.
    """
    problem = rust_tools.wrapper_problem()
    if problem is not None:
        return problem
    exe, source = rust_tools.rustc_program()
    stdout, problem = rust_tools.tool_stdout(exe, ["--version"])
    if problem is not None:
        return f"the compiler {source} cannot be run: {problem}"
    if rust_tools.version_line(stdout, "rustc") is None:
        return f"the compiler {source} printed no `rustc <version>` line"
    return None


# --- Expected evidence -----------------------------------------------------


def expected_page(scenario):
    """(code page, stack page) this scenario must carry and run."""
    return package.pages(FIXTURE, scenario.mutant)


def captured(scenario):
    """The capture vector this scenario's page and literals must produce."""
    code, _stack = expected_page(scenario)
    return package.Expected(FIXTURE).captured(code, scenario.spsr, scenario.sp)


def pre_entry_lines(scenario):
    lines = [
        "M3 fixture probe: tables active, mair_ok=yes tcr_ok=yes ttbr0_ok=yes "
        "ttbr1_zero=yes",
        "M3 fixture probe: pages read back, code=0x400000 stack=0x402000 "
        f"sp={scenario.sp:#x}",
    ]
    if scenario.service:
        # The boot self-check runs between the page readback and the entry.
        lines.append(ADMISSION_LINE)
    lines.append("M3 fixture probe: entering EL0 at 0x400078 "
                 f"sp={scenario.sp:#x} spsr={scenario.spsr:#x}")
    return tuple(lines)


def vector_fields(vector):
    gprs = vector["gprs"]
    return {
        "esr": vector["esr"],
        "elr": vector["elr"],
        "spsr": vector["spsr"],
        "sp_el0": vector["sp_el0"],
        "x0": gprs[0],
        "x1": gprs[1],
        "x2": gprs[2],
        "x8": gprs[8],
        "x30": gprs[30],
    }


def vector_text(fields, names):
    return " ".join(f"{name}={fields[name]:#x}" for name in names)


def service_model(scenario):
    """The fourteen-word service vector this scenario's page implies."""
    code, _stack = expected_page(scenario)
    return package.Service(code, scenario.spsr)


def service_line(scenario, sink):
    """The served line's fields, in the order `image.rs` prints them.

    `sink` is the `M3FP_SINK` address read from the built image: the line proves
    the recorded buffer is that static, and a pinned constant here would only
    prove the constant.
    """
    served = service_model(scenario).served(entry_sp=scenario.sp)
    return (f"buf={served['buf']:#x} count={served['count']:#x} "
            f"len={served['len']:#x} sink={sink:#x} data={PAYLOAD_HEX} "
            f"elr={served['elr']:#x} x0={served['x0']:#x} "
            f"x1={served['x1']:#x} x2={served['x2']:#x} x8={served['x8']:#x} "
            f"x30={served['x30']:#x} spsr={served['spsr']:#x} "
            f"sp_el0={served['sp_el0']:#x}")


def service_refusal(scenario):
    """The exact refusal fields this scenario's closed reason prints."""
    reason = SERVICE_REASONS[scenario.name]
    fields = vector_fields(captured(scenario))
    elr = f"elr={fields['elr']:#x}"
    if reason == "context":
        return "reason=context " + vector_text(fields, GATE_ORDER)
    if reason == "count":
        return (f"reason=count count={fields['x2']:#x} "
                f"capacity={SERVICE_CAPACITY_TEXT} {elr}")
    return (f"reason=pointer buf={fields['x1']:#x} "
            f"count={fields['x2']:#x} {elr}")


def expected_terminal(scenario, sink=None):
    """The exact banner line this scenario must print."""
    if scenario.service:
        if SERVICE_REASONS[scenario.name] is None:
            if sink is None:
                raise AssertionError("a served line needs the sink's address")
            return PANIC_PREFIX + SERVED_PREFIX + service_line(scenario, sink)
        return PANIC_PREFIX + SERVICE_REFUSED_PREFIX + service_refusal(scenario)
    prefix = EXPECTED_PREFIX if scenario.accepted else REFUSED_PREFIX
    text = PANIC_PREFIX + prefix + vector_text(vector_fields(captured(scenario)),
                                               GATE_ORDER)
    return text if scenario.accepted else text + " sctlr=" + BOOT_SCTLR_TEXT


# --- ELF reading -----------------------------------------------------------


def program_loads(image):
    """PT_LOAD (vaddr, filesz, memsz, flags) entries of an already-read ELF."""
    header = smoke.ELF_HEADER.unpack_from(image, 16)
    e_phoff, e_phentsize, e_phnum = header[4], header[8], header[9]
    loads = []
    for index in range(e_phnum):
        fields = smoke.PROGRAM_HEADER.unpack_from(
            image, e_phoff + index * e_phentsize)
        if fields[0] == smoke.PT_LOAD:
            loads.append((fields[3], fields[5], fields[6], fields[1]))
    return loads


def elf_sections(image):
    """All sections as dicts, with names resolved through .shstrtab."""
    header = smoke.ELF_HEADER.unpack_from(image, 16)
    e_shoff, e_shentsize = header[5], header[10]
    e_shnum, e_shstrndx = header[11], header[12]
    raw = []
    for index in range(e_shnum):
        fields = SECTION_HEADER.unpack_from(image, e_shoff + index * e_shentsize)
        raw.append(fields)
    names = b""
    if 0 <= e_shstrndx < len(raw):
        offset, size = raw[e_shstrndx][4], raw[e_shstrndx][5]
        names = image[offset:offset + size]
    sections = []
    for fields in raw:
        start = fields[0]
        end = names.find(b"\x00", start)
        name = names[start:end if end >= 0 else len(names)].decode("ascii", "replace")
        sections.append({
            "name": name,
            "type": fields[1],
            "flags": fields[2],
            "addr": fields[3],
            "offset": fields[4],
            "size": fields[5],
            "align": fields[8],
        })
    return sections


def section_bytes(image, section):
    return image[section["offset"]:section["offset"] + section["size"]]


def symbols(path):
    """Defined symbols as [(name, address, size, kind)] with duplicates named.

    `llvm-nm -S` is the tool `scripts/rust_tools.py` selects beside the compiler
    cargo would run, and names stay mangled here because this is the identity
    the address and duplicate checks need: two distinct crate instances can
    demangle to the same text, so a demangled name is not unique. The name guard
    reads demangled names separately (`demangled_names`). The line is parsed by
    nm's columns so a name may contain spaces. A lookup that cannot answer raises
    `ToolProblem`.
    """
    output = rust_tools.llvm_tool_output("llvm-nm", ["-S", "--defined-only", path])
    found = []
    seen = set()
    duplicates = set()
    for line in output.splitlines():
        match = SYMBOL_RE.match(line)
        if not match:
            continue
        address, size, kind, name = match.groups()
        if kind.lower() not in ("t", "d", "b", "r", "w", "v", "n", "o"):
            continue
        address = int(address, 16)
        size = int(size, 16)
        if name in seen:
            duplicates.add(name)
        seen.add(name)
        found.append((name, address, size, kind))
    return found, duplicates


def demangled_names(path):
    """Defined symbol names as the demangler renders them.

    The same `llvm-nm -S` output with `-C`, used only by the name guard: nm
    prints mangled names by default, so the `::` guard would skip every Rust
    symbol. A demangled name can contain spaces, which is why the line is parsed
    by nm's columns rather than split.
    """
    output = rust_tools.llvm_tool_output("llvm-nm",
                                         ["-S", "-C", "--defined-only", path])
    names = []
    for line in output.splitlines():
        match = SYMBOL_RE.match(line)
        if match:
            names.append(match.group(4))
    return names


def disassemble(path):
    """(full text, {label: [(addr, mnemonic, operands)]}) with demangled names."""
    output = rust_tools.llvm_tool_output("llvm-objdump", ["-d", "-C", path])
    blocks = {}
    current = None
    for line in output.splitlines():
        label = LABEL_RE.match(line)
        if label:
            current = label.group(2)
            blocks[current] = []
            continue
        insn = INSN_RE.match(line)
        if insn and current is not None:
            blocks[current].append((int(insn.group(1), 16), insn.group(2),
                                    insn.group(3)))
    return output, blocks


def operand_text(instruction):
    return " ".join(instruction[2].split("//")[0].split())


def target_of(instruction):
    """Absolute branch/call target address, or None."""
    match = TARGET_RE.match(operand_text(instruction))
    return int(match.group(1), 16) if match else None


def mnemonic_of(instruction):
    """The mnemonic the sequence checks compare, with two aliases folded in.

    The disassembler prints `movz` and `adrp` under their own names, so folding
    them here is what lets the boot-SCTLR def-use rule see both: `DEST_MNEMONICS`
    names `mov` and `adr`, not their aliases, and the rule would otherwise miss a
    `movz`/`movk` constant or an `adrp` page address entirely.
    """
    mnemonic = instruction[1]
    if mnemonic == "movz":
        return "mov"
    if mnemonic == "adrp":
        return "adr"
    return mnemonic


def bracket(operands):
    """(base register, offset) of a single memory operand, or None."""
    match = BRACKET_RE.match(operands.strip())
    if not match:
        return None
    base = match.group(1)
    raw = match.group(2)
    if raw is None:
        return base, 0
    try:
        return base, int(raw, 0)
    except ValueError:
        # `#08` and `#010` match the pattern but are not base-0 numbers. Such an
        # operand is unmodelled like any other, so it is refused by the
        # addressing-mode check instead of ending the run with a traceback.
        return None


def memory_operand(instruction):
    """(base, offset) when the instruction addresses memory, else None."""
    if mnemonic_of(instruction) not in MEMORY_MNEMONICS:
        return None
    operands = operand_text(instruction)
    at = operands.find("[")
    return bracket(operands[at:]) if at >= 0 else None


def first_register(instruction):
    """The first operand of a load or store: a destination or a source."""
    return operand_text(instruction).split(",")[0].strip()


def register_aliases(register):
    """A general register and its other-width view.

    A write to `w8` writes the low half of `x8`, so the def-use rule treats the
    two names as the same register; `sp` and `wsp` are paired the same way.
    """
    if register.startswith("x"):
        return {register, "w" + register[1:]}
    if register.startswith("w") and register != "wsp":
        return {register, "x" + register[1:]}
    if register == "sp":
        return {"sp", "wsp"}
    if register == "wsp":
        return {"wsp", "sp"}
    return {register}


def written_registers(instruction):
    """The registers this instruction writes, for the forms this image uses."""
    written = set()
    mnemonic = mnemonic_of(instruction)
    operands = operand_text(instruction)
    if mnemonic in DEST_MNEMONICS:
        first = operands.split(",")[0].strip()
        if REGISTER_RE.match(first):
            written.add(first)
    if mnemonic in ("ldr", "ldp", "str", "stp", "ldur") and "]" in operands:
        tail = operands.split("]", 1)[1].strip()
        pair = memory_operand(instruction)
        if tail.startswith(",") and pair is not None:
            written.add(pair[0])
    return written


def store_and_load_addresses(block):
    """Follow `adr`/`adrp` and `add` to resolve the addresses a block touches.

    Each entry is (instruction index, mnemonic, base register, offset, resolved
    address or None), so a caller can talk about order in the block as well as
    about the address.
    """
    known = {}
    touched = []
    for index, instruction in enumerate(block):
        mnemonic = mnemonic_of(instruction)
        operands = operand_text(instruction)
        if mnemonic == "adr":
            parts = [part.strip() for part in operands.split(",")]
            if len(parts) == 2:
                match = TARGET_RE.match(parts[1])
                if match:
                    known[parts[0]] = int(match.group(1), 16)
        elif mnemonic == "add":
            parts = [part.strip() for part in operands.split(",")]
            if len(parts) == 3 and parts[0] == parts[1] and parts[1] in known:
                try:
                    # The disassembler prints the immediate as `#0x13`.
                    known[parts[0]] = known[parts[1]] + int(
                        parts[2].lstrip("#"), 0)
                except ValueError:
                    pass
        pair = memory_operand(instruction)
        if pair is not None:
            base, offset = pair
            address = None if base not in known else known[base] + offset
            touched.append((index, mnemonic, base, offset, address))
    return touched


def frame_provenance(block):
    """Per instruction, which registers hold the captured frame and its slots.

    A *frame register* holds the captured frame's address: `x0` on entry, plus
    any register a `mov Rd, frame` copies it into, until something else writes
    it. The *slot map* records, for a register, the frame slot its value was
    loaded from (`ldr Rd, [frame, #slot]`) or copied from (`mov Rd, Rs`), which
    is how the served count and the buffer are tied to the captured x2/x1
    without pinning which registers the compiler chose.

    Returned as a list parallel to the block, each entry the state *before* that
    instruction executes, because an instruction may both read a base and
    overwrite it (`ldr x0, [x0, #0x110]` reads the frame and replaces x0).
    """
    bases = {"x0"}
    slots = {}
    out = []
    for instruction in block:
        before_bases = set(bases)
        before_slots = dict(slots)
        out.append((before_bases, before_slots))
        for register in written_registers(instruction):
            for alias in register_aliases(register):
                bases.discard(alias)
                slots.pop(alias, None)
        mnemonic = mnemonic_of(instruction)
        operands = [part.strip() for part in operand_text(instruction).split(",")]
        if mnemonic == "mov" and len(operands) == 2:
            destination, source = operands
            if REGISTER_RE.match(destination):
                if source in before_bases:
                    bases.add(destination)
                if source in before_slots:
                    slots[destination] = before_slots[source]
        pair = memory_operand(instruction)
        if (mnemonic == "ldr" and pair is not None and pair[0] in before_bases
                and pair[1] in FRAME_OFFSETS):
            slots[first_register(instruction)] = pair[1]
    return out


def check_addressing_modes(blocks, errors, names=PINNED_BLOCKS):
    """Refuse a memory instruction whose addressing mode is not modelled.

    Every address check in this runner walks `store_and_load_addresses`, which
    reads one `[base]` or `[base, #imm]` operand and skips everything else. A
    post-index, pre-index, register-offset or literal-pool form would therefore
    be invisible to those checks and accepted rather than refused, so the blocks
    those checks claim completeness over are walked here and every memory
    instruction must parse. A form this check does not model is named, not
    skipped.
    """
    for name in names:
        for instruction in blocks.get(name, []):
            if instruction[1] not in MEMORY_MNEMONICS:
                continue
            if memory_operand(instruction) is None:
                errors.append(f"{name} uses an addressing mode this check does "
                              f"not model: {instruction[1]} "
                              f"{operand_text(instruction)!r}")


# --- Static image checks ---------------------------------------------------


def check_shape(path, image, errors):
    loads = program_loads(image)
    expected = (
        (IMAGE_BASE, RX_END - IMAGE_BASE, RX_END - IMAGE_BASE, 5),
        (RO_BASE, 5 * PAGE, 5 * PAGE, 4),
        (RW_BASE, 0, RW_MEMSZ, 6),
    )
    if len(loads) != len(expected):
        errors.append(f"{path}: has {len(loads)} PT_LOAD entries, expected "
                      f"{len(expected)}")
    for want, found in zip(expected, sorted(loads)):
        if found != want:
            errors.append(f"{path}: PT_LOAD {found!r} (vaddr, filesz, memsz, "
                          f"flags), expected {want!r}")
    sections = {section["name"]: section for section in elf_sections(image)}
    for name, address, size, kind, must, must_not in SECTIONS:
        section = sections.get(name)
        if section is None:
            errors.append(f"{path}: section {name} is missing")
            continue
        if section["addr"] != address or section["size"] != size:
            errors.append(f"{path}: section {name} is "
                          f"{section['addr']:#x}+{section['size']:#x}, expected "
                          f"{address:#x}+{size:#x}")
        if section["type"] != kind:
            errors.append(f"{path}: section {name} type is {section['type']}, "
                          f"expected {kind}")
        for flag in must:
            if not section["flags"] & flag:
                errors.append(f"{path}: section {name} lacks flag {flag:#x}")
        for flag in must_not:
            if section["flags"] & flag:
                errors.append(f"{path}: section {name} has flag {flag:#x}")
    for name, section in sections.items():
        if name in ALLOC_SET or not section["flags"] & 0x2:
            continue
        errors.append(f"{path}: unexpected alloc section {name} at "
                      f"{section['addr']:#x}")
    return sections


def check_symbols(found, duplicates, errors, scenario):
    table = {name: (address, size, kind) for name, address, size, kind in found}
    for name in duplicates:
        errors.append(f"symbol {name!r} is defined more than once")

    def want(name, address=None, size=None, kinds=None):
        entry = table.get(name)
        if entry is None:
            errors.append(f"symbol {name!r} is missing")
            return None
        actual, actual_size, kind = entry
        if address is not None and actual != address:
            errors.append(f"{name} is {actual:#x}, expected {address:#x}")
        if size is not None and actual_size != size:
            errors.append(f"{name} is {actual_size:#x} bytes, expected {size:#x}")
        if kinds is not None and kind.lower() not in kinds:
            errors.append(f"{name} has kind {kind!r}, expected one of {kinds}")
        return actual, actual_size, kind

    if VECTORS_ADDR % 0x800:
        errors.append(f"the vector table base {VECTORS_ADDR:#x} is not 2 KiB "
                      "aligned")
    want("__m3fp_vectors", VECTORS_ADDR)
    for offset, slot in VECTOR_SLOTS:
        want(f"__m3fp_vector_{slot}", VECTORS_ADDR + offset)
    want("M3FP_GATE", GATE_ADDR, GATE_BYTES, ("r",))
    want("M3FP_CODE_PAGE", CODE_ADDR, PAGE, ("r",))
    want("M3FP_STACK_PAGE", STACK_ADDR, PAGE, ("r",))
    # The stop handler reads this word at a fixed address it resolves from the
    # symbol, so the address is part of the contract: pinned here rather than
    # left for `check_stop` to discover as an unresolvable load.
    want("M3FP_BOOT_SCTLR", SCTLR_ADDR, 8, ("b",))
    frames = []
    for name in ("M3FP_CODE_FRAME", "M3FP_STACK_FRAME"):
        entry = table.get(name)
        if entry is None:
            errors.append(f"symbol {name!r} is missing")
            continue
        address, size, kind = entry
        if size != PAGE:
            errors.append(f"{name} is {size:#x} bytes, expected {PAGE:#x}")
        if address % PAGE:
            errors.append(f"{name} is not 4 KiB aligned: {address:#x}")
        if not RW_BASE <= address < RW_BASE + RW_MEMSZ:
            errors.append(f"{name} at {address:#x} is outside the RW LOAD")
        if kind.lower() != "b":
            errors.append(f"{name} has kind {kind!r}, so it is file-backed")
        frames.append(address)
    if len(set(frames)) != len(frames):
        errors.append("the two copy-destination frames share an address")
    if frames and set(frames) & {CODE_ADDR, STACK_ADDR}:
        errors.append("a copy-destination frame is one of the generated pages")
    for name in (CAPTURE, PARK, LEAF, REFUSED, STOP, UNEXPECTED, ENABLE_MMU,
                 COPY_PAGES, MAIN):
        if name not in table:
            errors.append(f"symbol {name!r} is missing")
    if scenario.service:
        want(SERVICE_VECTOR, SERVICE_ADDR, SERVICE_BYTES, ("r",))
        sink = want(SERVICE_SINK, None, SINK_BYTES, ("b",))
        if sink is not None:
            address = sink[0]
            if address % 8:
                errors.append(f"{SERVICE_SINK} is not 8-byte aligned: "
                              f"{address:#x}")
            if not RW_BASE <= address < RW_BASE + RW_MEMSZ:
                errors.append(f"{SERVICE_SINK} at {address:#x} is outside the "
                              "RW LOAD")
            if address in frames or address == SCTLR_ADDR:
                errors.append(f"{SERVICE_SINK} at {address:#x} shares an address "
                              "with another .bss item")
        # The four Rust functions are mangled, so presence is decided by the
        # same suffix `SERVICE_CALLS` matches: a demangled name is not unique, so
        # an exact lookup would miss `m3_fixture_probe::image::m3f_service_served`.
        for name in SERVICE_SYMBOLS:
            if not any(entry[0].endswith(name) for entry in found):
                errors.append(f"symbol {name!r} is missing")
    else:
        # The seven stop scenarios keep exactly the code they shipped with: the
        # service slice is compiled out, symbol and all.
        for name in (SERVICE_VECTOR, SERVICE_SINK) + SERVICE_SYMBOLS:
            if any(entry[0].endswith(name) for entry in found):
                errors.append(f"the stop build defines {name!r}")
    return table


def check_aloneness(sections, found, errors, scenario):
    """Each generated symbol alone in its own one-page section."""
    gate = [("M3FP_GATE", GATE_ADDR)]
    gate_run = GATE_BYTES
    if scenario.service:
        # The service vector is the gate section's second occupant, at the fixed
        # offset the linker script asserts.
        gate.append((SERVICE_VECTOR, SERVICE_ADDR))
        gate_run = SERVICE_ADDR + SERVICE_BYTES - GATE_ADDR
    for name, section_name, address, allow in (
            ("M3FP_GATE", ".m3fp_gate", GATE_ADDR, gate_run),
            ("M3FP_CODE_PAGE", ".m3fp_code", CODE_ADDR, PAGE),
            ("M3FP_STACK_PAGE", ".m3fp_stack", STACK_ADDR, PAGE)):
        section = sections.get(section_name)
        if section is None:
            continue
        if section["addr"] != address:
            errors.append(f"section {section_name} starts at "
                          f"{section['addr']:#x}, not at {name} {address:#x}")
        inside = [(symbol, found_address) for symbol, found_address, _size, _kind
                  in found
                  if section["addr"] <= found_address
                  < section["addr"] + section["size"]]
        wanted = gate if section_name == ".m3fp_gate" else [(name, address)]
        if sorted(inside) != sorted(wanted):
            errors.append(f"section {section_name} does not hold {wanted!r} "
                          f"alone: {inside!r}")
        for symbol, _wanted in wanted:
            entry = [entry for entry in found if entry[0] == symbol]
            if entry and entry[0][2] > allow:
                errors.append(f"{symbol} is {entry[0][2]:#x} bytes, so it "
                              f"leaves its own section")


def check_pages(image, sections, scenario, errors):
    code_want, stack_want = expected_page(scenario)
    frozen_shas = {}
    for name, want, pinned in ((".m3fp_code", code_want, None),
                               (".m3fp_stack", stack_want, package.STACK_PAGE_SHA256)):
        section = sections.get(name)
        if section is None:
            continue
        blob = section_bytes(image, section)
        if blob != want:
            errors.append(f"{name} bytes differ from the expected page")
        frozen_shas[name] = package.sha256(blob)
    code_section = sections.get(".m3fp_code")
    if code_section is not None:
        blob = section_bytes(image, code_section)
        pinned = (package.CODE_PAGE_SHA256 if scenario.mutant is None
                  else package.MUTANT_CODE_PAGE_SHA256[scenario.mutant])
        if frozen_shas.get(".m3fp_code") != pinned:
            errors.append(f".m3fp_code is sha256 {frozen_shas.get('.m3fp_code')}, "
                          f"expected the pinned {pinned}")
        frozen = package.code_page(FIXTURE)
        declared = package.MUTANTS.get(scenario.mutant, {})
        differing = set()
        for offset in range(0, min(len(blob), len(frozen)), 4):
            if blob[offset:offset + 4] != frozen[offset:offset + 4]:
                differing.add(offset)
        if differing != set(declared):
            errors.append(f".m3fp_code differs from the frozen page at "
                          f"{sorted(hex(x) for x in differing)!r}, declared "
                          f"{sorted(hex(x) for x in declared)!r}")
    stack_section = sections.get(".m3fp_stack")
    if stack_section is not None:
        if frozen_shas.get(".m3fp_stack") != package.STACK_PAGE_SHA256:
            errors.append(f".m3fp_stack is sha256 "
                          f"{frozen_shas.get('.m3fp_stack')}, expected the pinned "
                          f"{package.STACK_PAGE_SHA256}")
    gate_section = sections.get(".m3fp_gate")
    if gate_section is not None:
        blob = section_bytes(image, gate_section)
        words = struct.unpack_from("<%dQ" % GATE_WORDS, blob, 0)
        wanted = package.Expected(FIXTURE).gate()
        if words != wanted:
            errors.append(f"M3FP_GATE is {tuple(hex(w) for w in words)!r}, "
                          f"expected the frozen gate vector "
                          f"{tuple(hex(w) for w in wanted)!r}")
        if scenario.service:
            if any(blob[GATE_BYTES:SERVICE_ADDR - GATE_ADDR]):
                errors.append("the bytes between the gate vector and the "
                              "service vector are not zero")
            service_words = struct.unpack_from(
                "<%dQ" % SERVICE_WORDS, blob, SERVICE_ADDR - GATE_ADDR)
            service_wanted = package.Service(
                expected_page(scenario)[0], scenario.spsr).vector()
            if service_words != service_wanted:
                errors.append(
                    f"M3FP_SERVICE is "
                    f"{tuple(hex(w) for w in service_words)!r}, expected the "
                    f"frozen service vector "
                    f"{tuple(hex(w) for w in service_wanted)!r}")
            rest = SERVICE_ADDR + SERVICE_BYTES - GATE_ADDR
            if any(blob[rest:]):
                errors.append("the rest of the gate section is not zero")
        elif any(blob[GATE_BYTES:]):
            errors.append("the rest of the gate section is not zero")


# The section header layout, used by `elf_sections`.
SECTION_HEADER = struct.Struct("<IIQQQQIIQQ")


def check_duplicates(image, sections, found, scenario, errors):
    code_want, stack_want = expected_page(scenario)
    blobs = []
    for name, section in sections.items():
        if not section["flags"] & 0x2 or section["type"] != 1:
            continue
        blobs.append((name, section_bytes(image, section)))
    file_backed = []
    for name, address, size, kind in found:
        if size == 0 or kind.lower() not in ("t", "d", "r"):
            continue
        for section in sections.values():
            if (section["type"] == 1 and section["addr"] <= address
                    and address + size <= section["addr"] + section["size"]):
                start = section["offset"] + (address - section["addr"])
                file_backed.append((name, image[start:start + size]))
                break
    for page, what in ((code_want, "code page"), (stack_want, "stack page")):
        try:
            package.check_no_duplicate(blobs, file_backed, page)
        except package.Refused as refusal:
            errors.append(f"the expected {what} is embedded twice: {refusal}")
    vectors = [("gate", struct.pack("<%dQ" % GATE_WORDS,
                                    *package.Expected(FIXTURE).gate()))]
    if scenario.service:
        service = package.Service(expected_page(scenario)[0], scenario.spsr)
        vectors.append(("service",
                        struct.pack("<%dQ" % SERVICE_WORDS, *service.vector())))
    for what, packed in vectors:
        for name, blob in blobs:
            if name == ".m3fp_gate":
                continue
            if blob.find(packed) >= 0:
                errors.append(f"the {what} vector appears a second time in {name}")
                break
        for name, blob in file_backed:
            if name in ("M3FP_GATE", SERVICE_VECTOR):
                continue
            if blob.find(packed) >= 0:
                errors.append(f"the {what} vector appears a second time in {name}")
                break


def check_vectors(blocks, errors):
    saw_capture = 0
    for offset, slot in VECTOR_SLOTS:
        name = "__m3fp_vector_" + slot
        block = blocks.get(name, [])
        if not block:
            errors.append(f"no disassembly block for {name}")
            continue
        if offset == LOWER_SYNC_SLOT:
            saw_capture += 1
            first = block[0]
            if mnemonic_of(first) != "b" or target_of(first) != blocks.get(CAPTURE, [(0,)])[0][0]:
                errors.append(f"the {name} slot is not one direct branch to the "
                              f"capture body: {block[0]!r}")
            continue
        if len(block) < 2:
            errors.append(f"the {name} slot is too short")
            continue
        if mnemonic_of(block[0]) != "mov" or "x0" not in operand_text(block[0]):
            errors.append(f"the {name} slot does not load its kind register: "
                          f"{block[0]!r}")
        if mnemonic_of(block[1]) != "b" or target_of(block[1]) != blocks.get(UNEXPECTED, [(0,)])[0][0]:
            errors.append(f"the {name} slot is not one branch to {UNEXPECTED}: "
                          f"{block[1]!r}")
    if saw_capture != 1:
        errors.append(f"the vector table has {saw_capture} capture routes, "
                      "expected one")


def check_capture(blocks, errors):
    block = blocks.get(CAPTURE, [])
    if not block:
        errors.append(f"no disassembly block for {CAPTURE}")
        return
    text = [mnemonic_of(instruction) for instruction in block]
    wanted = (["sub"] + ["str"] * 31 + ["mrs", "str"] * 5
              + ["mov", "bl", "b"])
    if text != wanted:
        errors.append(f"{CAPTURE} is {text!r}, expected {wanted!r}")
        return
    sub = operand_text(block[0])
    if sub != "sp, sp, #0x120":
        errors.append(f"{CAPTURE} adjusts the stack by {sub!r}, expected "
                      "'sp, sp, #0x120'")
    for index in range(31):
        instruction = block[1 + index]
        operands = operand_text(instruction)
        if not operands.startswith(f"x{index}, [sp"):
            errors.append(f"{CAPTURE} stores {operands!r} at slot {index}, "
                          f"expected x{index}")
            continue
        pair = bracket(operands.split(",", 1)[1].strip())
        if pair is None or pair[1] != 8 * index:
            errors.append(f"{CAPTURE} stores x{index} at {operands!r}, expected "
                          f"offset {8 * index:#x}")
    for index, (special, offset) in enumerate(SPECIALS):
        read = block[32 + 2 * index]
        store = block[33 + 2 * index]
        if mnemonic_of(read) != "mrs" or special not in operand_text(read):
            errors.append(f"{CAPTURE} does not read {special}: "
                          f"{operand_text(read)!r}")
        pair = bracket(operand_text(store).split(",", 1)[1].strip())
        if pair is None or pair[1] != offset:
            errors.append(f"{CAPTURE} does not store {special} at {offset:#x}: "
                          f"{operand_text(store)!r}")
    if operand_text(block[42]) != "x0, sp":
        errors.append(f"{CAPTURE} does not pass the frame address in x0: "
                      f"{operand_text(block[42])!r}")
    if target_of(block[43]) != blocks.get(STOP, [(0,)])[0][0]:
        errors.append(f"{CAPTURE} does not call {STOP}: {operand_text(block[43])!r}")
    park = blocks.get(PARK, [])
    if len(park) != 1 or mnemonic_of(park[0]) != "b" or target_of(park[0]) != park[0][0]:
        errors.append(f"{PARK} is not one stackless self-branch: {park!r}")
    if not park or target_of(block[44]) != park[0][0]:
        errors.append(f"{CAPTURE} does not fall into {PARK}")


def check_mmu(blocks, errors):
    """The fixed MMU-enable sequence: exact writes, exact masks, two TLBI."""
    block = blocks.get(ENABLE_MMU, [])
    if not block:
        errors.append(f"no disassembly block for {ENABLE_MMU}")
        return
    wanted = (["mrs", "tbnz", "dsb", "tlbi", "dsb", "isb"]
              + ["msr"] * 4 + ["dsb", "isb"]
              + ["mrs", "mov", "movk", "bic", "mov", "movk", "orr", "msr"]
              + ["isb", "dsb", "tlbi", "dsb", "isb", "ret"])
    text = [mnemonic_of(instruction) for instruction in block]
    if text[:len(wanted)] != wanted:
        errors.append(f"{ENABLE_MMU} is {text[:len(wanted)]!r}, expected "
                      f"{wanted!r}")
        return
    operands = [operand_text(instruction) for instruction in block]
    if operands[0] != "x3, SCTLR_EL1" or operands[12] != "x3, SCTLR_EL1":
        errors.append(f"{ENABLE_MMU} reads {operands[0]!r} and {operands[12]!r}, "
                      "expected two reads of SCTLR_EL1 into x3")
    for index, register in enumerate(("MAIR_EL1", "TCR_EL1", "TTBR0_EL1",
                                      "TTBR1_EL1"), start=6):
        if not operands[index].startswith(register + ","):
            errors.append(f"{ENABLE_MMU} installs {operands[index]!r}, expected "
                          f"{register}")
    masks = ("x4, #0x1a", "x4, #0x700, lsl #16", "x3, x3, x4",
             "x5, #0x1005", "x5, #0x8, lsl #16", "x3, x3, x5",
             "SCTLR_EL1, x3")
    for index, want in enumerate(masks, start=13):
        if operands[index] != want:
            errors.append(f"{ENABLE_MMU} step {index} is {operands[index]!r}, "
                          f"expected {want!r}")
    for index in (3, 22):
        if operands[index] != "vmalle1":
            errors.append(f"{ENABLE_MMU} invalidates {operands[index]!r}, "
                          "expected vmalle1")


def check_stop(blocks, errors):
    block = blocks.get(STOP, [])
    if not block:
        errors.append(f"no disassembly block for {STOP}")
        return
    for instruction in block:
        if instruction[1] == "mrs":
            errors.append(f"{STOP} reads a live system register: "
                          f"{operand_text(instruction)!r}")
        if instruction[1] == "ldp":
            errors.append(f"{STOP} uses a pair load: {operand_text(instruction)!r}")
    loaded = sorted(offset for instruction in block
                    if instruction[1] == "ldr"
                    and memory_operand(instruction)
                    and memory_operand(instruction)[0] == "x0"
                    for offset in [memory_operand(instruction)[1]])
    if loaded != FRAME_OFFSETS:
        errors.append(f"{STOP} loads frame offsets {[hex(x) for x in loaded]!r}, "
                      f"expected {[hex(x) for x in FRAME_OFFSETS]!r}")
    touched = store_and_load_addresses(block)
    # Every load here reads an eight-byte field and must name an x-register: a
    # `ldr w9, ...` is the same mnemonic and offset, and every value in these
    # fields fits in 32 bits (the largest is the ESR, 0x56000000), so a 32-bit
    # load prints the same number and only a width test can refuse it.
    gate = [(index, offset) for index, mnemonic, _base, offset, address in touched
            if mnemonic == "ldr" and address is not None
            and GATE_ADDR <= address < GATE_ADDR + GATE_BYTES]
    gate_reads = sorted(offset for _index, offset in gate)
    if gate_reads != [8 * index for index in range(GATE_WORDS)]:
        errors.append(f"{STOP} reads gate words {[hex(x) for x in gate_reads]!r}, "
                      f"expected {[hex(8 * i) for i in range(GATE_WORDS)]!r}")
    for index, offset in gate:
        destination = first_register(block[index])
        if not X_REGISTER_RE.match(destination):
            errors.append(f"{STOP} reads gate word {offset:#x} into {destination}, "
                          "which is not an x-register: a gate word is 8 bytes")
    sctlr = [(mnemonic, offset, first_register(block[index]))
             for index, mnemonic, _base, offset, address in touched
             if address is not None and SCTLR_ADDR <= address < SCTLR_ADDR + 8]
    sctlr_shape = [(mnemonic, offset) for mnemonic, offset, _d in sctlr]
    if sctlr_shape != [("ldr", 0)]:
        errors.append(f"{STOP} touches the boot SCTLR word as {sctlr_shape!r}, "
                      "expected one load")
    elif not X_REGISTER_RE.match(sctlr[0][2]):
        errors.append(f"{STOP} reads the boot SCTLR word into {sctlr[0][2]}, "
                      "which is not an x-register: the word is 8 bytes")
    for index, mnemonic, base, offset, address in touched:
        if base == "sp":
            # The handler's own 0x100-byte frame, used to marshal panic
            # arguments: stores only, in every store width, inside
            # `[sp, sp + 0x100)`. A load through `sp` would read live stack rather
            # than the captured frame, which is what the contract says the nine
            # frame slots are for, so it is refused.
            if mnemonic not in STORE_WIDTHS:
                errors.append(f"{STOP} reads memory through sp: "
                              f"{mnemonic} [sp, {offset:#x}]")
            elif not 0 <= offset or offset + STORE_WIDTHS[mnemonic] > 0x100:
                errors.append(f"{STOP} writes outside its own stack frame: "
                              f"[sp, {offset:#x}]")
            continue
        if base == "x0":
            # The nine slots are 8-byte fields, so a load of one is the 8-byte
            # `ldr` and nothing narrower: a `ldrb` at a slot offset leaves the
            # `loaded` list above unchanged and would pass an offset test alone.
            # A store through `x0` is refused below by the `outside` rule.
            if mnemonic not in STORE_WIDTHS:
                destination = first_register(block[index])
                if mnemonic != "ldr":
                    errors.append(f"{STOP} reads the captured frame with "
                                  f"{mnemonic!r}, expected the 8-byte ldr")
                elif not X_REGISTER_RE.match(destination):
                    errors.append(f"{STOP} reads a frame slot into {destination}, "
                                  "which is not an x-register: a slot is 8 bytes")
                elif offset not in FRAME_SLOTS.values():
                    errors.append(f"{STOP} reads frame offset {offset:#x}, which "
                                  "is not one of the nine slots")
            continue
        if address is None:
            errors.append(f"{STOP} addresses memory through an unresolved "
                          f"register: {base} + {offset:#x}")
            continue
        if GATE_ADDR <= address < GATE_ADDR + GATE_BYTES:
            # The gate rule above counts `ldr`s at gate words; without this, a
            # `ldrh` or `ldur` at a gate word would sit at the same address and
            # be accepted by this range check alone. Stores here are refused
            # below by `outside`.
            if mnemonic != "ldr" and mnemonic not in STORE_WIDTHS:
                errors.append(f"{STOP} reads a gate word with {mnemonic!r}, "
                              "expected the 8-byte ldr")
            continue
        if address == SCTLR_ADDR:
            continue
        errors.append(f"{STOP} reads memory at {address:#x}, which is neither "
                      "the frame, the gate, nor the boot SCTLR word")
    # Every store form the handler may use must go through its own frame: the
    # `sp` branch above bounds those by width, and this refuses the same forms on
    # any other base, including the captured frame the handler only reads.
    outside = [operand_text(instruction) for instruction in block
               if instruction[1] in STORE_WIDTHS
               and memory_operand(instruction)
               and memory_operand(instruction)[0] != "sp"]
    if outside:
        errors.append(f"{STOP} writes memory outside its own frame: {outside!r}")


def check_leaf(blocks, errors):
    block = blocks.get(LEAF, [])
    if not block:
        errors.append(f"no disassembly block for {LEAF}")
        return
    text = [mnemonic_of(instruction) for instruction in block]
    wanted = (["msr"] * 3 + ["isb"] + ["mrs", "cmp", "b.ne"] * 3
              + ["mov"] * 31 + ["ic", "dsb", "isb", "eret"])
    if text[:len(wanted)] != wanted:
        errors.append(f"{LEAF} is {text[:len(wanted)]!r}, expected {wanted!r}")
        return
    for index, register in enumerate(("ELR_EL1", "SP_EL0", "SPSR_EL1")):
        if not operand_text(block[index]).startswith(register + ","):
            errors.append(f"{LEAF} installs {operand_text(block[index])!r}, "
                          f"expected {register}")
    if not any(mnemonic_of(instruction) == "ic" and "iallu" in operand_text(instruction)
               for instruction in block):
        errors.append(f"{LEAF} does not invalidate the instruction cache")
    zeroed = [operand_text(instruction).split(",")[0].strip()
              for instruction in block[13:44]]
    if zeroed != [f"x{index}" for index in range(31)]:
        errors.append(f"{LEAF} zeroes {zeroed!r}, expected x0..x30")
    start, end = block[0][0], block[0][0] + 4 * len(wanted)
    refused = blocks.get(REFUSED, [])
    refused_entry = refused[0][0] if refused else None
    for index in range(3):
        branch = block[6 + 3 * index]
        target = target_of(branch)
        tail = block[len(wanted) + 2 * index:len(wanted) + 2 * index + 2]
        if target is None or start <= target < end:
            errors.append(f"{LEAF} refusal branch {index + 1} targets "
                          f"{target!r}, which is inside the leaf")
            continue
        if (len(tail) != 2 or mnemonic_of(tail[0]) != "mov"
                or not operand_text(tail[0]).startswith("x0, #")
                or mnemonic_of(tail[1]) != "b"
                or target_of(tail[1]) != refused_entry):
            errors.append(f"{LEAF} refusal path {index + 1} is {tail!r}, expected "
                          f"one immediate load and one branch to {REFUSED}")
            continue
        if target != tail[0][0]:
            errors.append(f"{LEAF} refusal branch {index + 1} targets {target:#x}, "
                          f"not its own refusal load {tail[0][0]:#x}")


def check_service(blocks, found, errors):
    """The service handler: one gate on the whole context, one bounded serve.

    Every rule here is read off the instruction stream, and the block is walked
    because the handler is short: nine frame loads at the capture body's slots,
    fourteen expected words loaded from `M3FP_SERVICE`, one comparison against
    the `write` number, exactly the seven service calls, one record written into
    `M3FP_SINK`'s first two fields, the returned count written into frame slot 0,
    and one `mov x0, <frame>` immediately before the single return-leaf call.
    """
    block = blocks.get(STOP, [])
    if not block:
        errors.append(f"no disassembly block for {STOP}")
        return
    table = {name: address for name, address, _size, _kind in found}
    sink = table.get(SERVICE_SINK)

    # The seven calls, each exactly once and none other.
    addresses = {}
    for short, suffix in SERVICE_CALLS:
        matches = [address for name, address, _size, _kind in found
                   if name.endswith(suffix)]
        if len(matches) != 1:
            errors.append(f"the service slice defines {len(matches)} {suffix} "
                          "symbols, expected one")
            continue
        addresses[short] = matches[0]
    calls = [(index, target_of(instruction))
             for index, instruction in enumerate(block)
             if mnemonic_of(instruction) == "bl"]
    for short, _suffix in SERVICE_CALLS:
        count = sum(1 for _index, target in calls if target == addresses.get(short))
        if count != 1:
            errors.append(f"{STOP} calls the {short} {count} times, expected "
                          "exactly once")
    for index, target in calls:
        if target not in set(addresses.values()):
            errors.append(f"{STOP} calls {operand_text(block[index])!r}, which is "
                          "not one of the seven service functions")

    # No live system register and no pair load: the handler reads only the
    # captured frame and the expected words.
    for instruction in block:
        if instruction[1] == "mrs":
            errors.append(f"{STOP} reads a live system register: "
                          f"{operand_text(instruction)!r}")
        if instruction[1] == "ldp":
            errors.append(f"{STOP} uses a pair load: {operand_text(instruction)!r}")

    # Its own frame: the first instruction allocates it and every store through
    # `sp` stays inside the bytes it allocated.
    allocation = None
    first = block[0]
    if mnemonic_of(first) == "sub":
        parts = [part.strip() for part in operand_text(first).split(",")]
        if len(parts) == 3 and parts[0] == "sp" and parts[1] == "sp":
            try:
                allocation = int(parts[2].lstrip("#"), 0)
            except ValueError:
                allocation = None
    if allocation is None or allocation <= 0:
        errors.append(f"{STOP} does not allocate its own frame first: "
                      f"{operand_text(first)!r}")
        allocation = 0x40

    provenance = frame_provenance(block)
    touched = store_and_load_addresses(block)

    # Every load in the handler is the 8-byte `ldr` into an x-register: one rule
    # for the whole block rather than one per address kind, because a narrower or
    # wider form at the same address leaves the offset lists below unchanged and
    # no other rule here would see it.
    for index, _mnemonic, _base, _offset, _address in touched:
        if _mnemonic in STORE_WIDTHS:
            continue
        destination = first_register(block[index])
        if _mnemonic != "ldr" or not X_REGISTER_RE.match(destination):
            errors.append(f"{STOP} reads memory with {_mnemonic} into "
                          f"{destination}, expected the 8-byte ldr into an "
                          "x-register")

    # The nine captured fields, through a register that holds the frame.
    frame_offsets = []
    for index, mnemonic, _base, _offset, _address in touched:
        if mnemonic != "ldr":
            continue
        bases, _slots = provenance[index]
        if _base not in bases:
            continue
        frame_offsets.append(_offset)
    if sorted(frame_offsets) != FRAME_OFFSETS:
        errors.append(f"{STOP} loads frame offsets "
                      f"{[hex(x) for x in sorted(frame_offsets)]!r}, expected "
                      f"{[hex(x) for x in FRAME_OFFSETS]!r}")

    # The fourteen expected words, resolved from the service vector's symbol.
    service_offsets = []
    for index, mnemonic, _base, offset, address in touched:
        if (mnemonic != "ldr" or address is None
                or not SERVICE_ADDR <= address < SERVICE_ADDR + SERVICE_BYTES):
            continue
        service_offsets.append(offset)
    if sorted(service_offsets) != [8 * index for index in range(SERVICE_WORDS)]:
        errors.append(f"{STOP} loads service words "
                      f"{[hex(x) for x in sorted(service_offsets)]!r}, expected "
                      f"{[hex(8 * i) for i in range(SERVICE_WORDS)]!r}")

    # Every other load reads something neither the frame nor the vector names.
    for index, mnemonic, base, offset, address in touched:
        if mnemonic != "ldr":
            continue
        bases, _slots = provenance[index]
        if base in bases:
            continue
        if address is not None and SERVICE_ADDR <= address < SERVICE_ADDR + SERVICE_BYTES:
            continue
        errors.append(f"{STOP} loads from {base} + {offset:#x}, which is neither "
                      "a captured frame slot nor a service word")

    # One comparison against the write number, and it is the only one.
    capacity = [instruction for instruction in block
                if mnemonic_of(instruction) == "cmp"
                and operand_text(instruction).endswith(", #0x40")]
    if len(capacity) != 1:
        errors.append(f"{STOP} has {len(capacity)} immediate comparisons with "
                      "#0x40, expected exactly one")

    # Stores: the handler's own frame, the sink's first two fields, and the
    # captured frame's slot 0. Nothing else, in no other width.
    sink_stores = []
    frame_stores = []
    for index, mnemonic, base, offset, address in touched:
        if mnemonic not in STORE_WIDTHS:
            continue
        if base == "sp":
            if not 0 <= offset or offset + STORE_WIDTHS[mnemonic] > allocation:
                errors.append(f"{STOP} writes outside its own stack frame: "
                              f"[{base}, {offset:#x}]")
            continue
        if address is not None and sink is not None and sink <= address < sink + SINK_BYTES:
            sink_stores.append((index, mnemonic, offset))
            continue
        bases, _slots = provenance[index]
        if base in bases:
            frame_stores.append((index, mnemonic, offset))
            continue
        errors.append(f"{STOP} writes {mnemonic} at {base} + {offset:#x}, which "
                      "is neither its own frame, the sink, nor the captured "
                      "frame")
    if len(sink_stores) != 1 or sink_stores[0][1] != "stp" or sink_stores[0][2] != 0:
        errors.append(f"{STOP} writes the sink as {sink_stores!r}, expected one "
                      "pair store at its first two fields")
    else:
        index = sink_stores[0][0]
        registers = [part.strip() for part in operand_text(block[index]).split(",")[:2]]
        _bases, slots = provenance[index]
        if (slots.get(registers[0]) != FRAME_SLOTS["x2"]
                or slots.get(registers[1]) != FRAME_SLOTS["x1"]):
            errors.append(f"{STOP} stores {registers!r} into the sink, expected "
                          "the captured count (x2) then the buffer (x1)")
        for register in registers:
            if not X_REGISTER_RE.match(register):
                errors.append(f"{STOP} stores {register} into the sink, which is "
                              "not an x-register: both fields are 8 bytes")
    if len(frame_stores) != 1 or frame_stores[0][1] != "str" or frame_stores[0][2] != 0:
        errors.append(f"{STOP} writes the captured frame as {frame_stores!r}, "
                      "expected one store at slot 0")
    else:
        index = frame_stores[0][0]
        source = first_register(block[index])
        _bases, slots = provenance[index]
        if slots.get(source) != FRAME_SLOTS["x2"]:
            errors.append(f"{STOP} stores {source} into frame slot 0, expected "
                          "the captured count")
        if not X_REGISTER_RE.match(source):
            errors.append(f"{STOP} stores {source} into frame slot 0, which is "
                          "not an x-register: the slot is 8 bytes")

    # The two calls that act on the captured buffer receive the captured x1 and
    # x2: the copy therefore copies exactly the range admission walked.
    for index, target in calls:
        if target not in (addresses.get("admit"), addresses.get("copy user")):
            continue
        _bases, slots = provenance[index]
        if (slots.get("x0") != FRAME_SLOTS["x1"]
                or slots.get("x1") != FRAME_SLOTS["x2"]):
            errors.append(f"{STOP} passes x0={slots.get('x0')!r} and "
                          f"x1={slots.get('x1')!r} at one of its two buffer "
                          "calls, expected the captured x1 and x2")

    # The served path's order: copy, record, return, with the frame address in
    # x0 and nothing between it and the call.
    copy_calls = [index for index, target in calls
                  if target == addresses.get("copy user")]
    returns = [index for index, target in calls
               if target == addresses.get("return leaf")]
    if len(returns) == 1:
        index = returns[0]
        previous = block[index - 1] if index else None
        moved = ([part.strip() for part in operand_text(previous).split(",")]
                 if previous is not None else [])
        passes_frame = (previous is not None and mnemonic_of(previous) == "mov"
                        and len(moved) == 2 and moved[0] == "x0"
                        and moved[1] in provenance[index][0])
        if not passes_frame:
            errors.append(f"{STOP} does not pass the captured frame in x0 "
                          f"immediately before {SERVICE_RETURN}: the previous "
                          f"instruction is "
                          f"{operand_text(previous) if previous else None!r}")
    if (len(copy_calls) == 1 and len(sink_stores) == 1
            and len(frame_stores) == 1 and len(returns) == 1):
        if not copy_calls[0] < sink_stores[0][0] < frame_stores[0][0] < returns[0]:
            errors.append(f"{STOP} does not copy, then record the sink, then "
                          "write slot 0, then return, in that order")


def check_return_leaf(blocks, errors):
    """The service return leaf: install, read back, restore, then `eret`."""
    block = blocks.get(SERVICE_RETURN, [])
    if not block:
        errors.append(f"no disassembly block for {SERVICE_RETURN}")
        return
    wanted = (["mov", "add", "mov"] + ["ldr", "msr"] * 3 + ["isb"]
              + ["mrs", "ldr", "cmp", "b.ne"] * 3 + ["ldr"] * 30
              + ["ldur", "isb", "eret"])
    text = [mnemonic_of(instruction) for instruction in block]
    if text[:len(wanted)] != wanted:
        errors.append(f"{SERVICE_RETURN} is {text[:len(wanted)]!r}, expected "
                      f"{wanted!r}")
        return
    operands = [operand_text(instruction) for instruction in block]
    if operands[0] != "x9, x0" or operands[1] != "x12, x9, #0x120" \
            or operands[2] != "sp, x12":
        errors.append(f"{SERVICE_RETURN} starts {operands[:3]!r}, expected the "
                      "frame base in x9 and SP_EL1 restored from x9 + 0x120")
    for index, register, offset in ((3, "ELR_EL1", 0x100),
                                    (5, "SPSR_EL1", 0x108),
                                    (7, "SP_EL0", 0xf8)):
        if operands[index] != f"x10, [x9, #{offset:#x}]":
            errors.append(f"{SERVICE_RETURN} loads {operands[index]!r}, expected "
                          f"the frame's {register} slot {offset:#x}")
        if operands[index + 1] != f"{register}, x10":
            errors.append(f"{SERVICE_RETURN} installs {operands[index + 1]!r}, "
                          f"expected {register} from the frame")
    for index, register, offset in ((10, "ELR_EL1", 0x100),
                                    (14, "SPSR_EL1", 0x108),
                                    (18, "SP_EL0", 0xf8)):
        if operands[index] != f"x11, {register}":
            errors.append(f"{SERVICE_RETURN} reads back {operands[index]!r}, "
                          f"expected {register}")
        elif operands[index + 1] != f"x12, [x9, #{offset:#x}]":
            errors.append(f"{SERVICE_RETURN} compares {operands[index + 1]!r}, "
                          f"expected the frame's slot {offset:#x}")
        elif operands[index + 2] != "x11, x12":
            errors.append(f"{SERVICE_RETURN} compares {operands[index + 2]!r}, "
                          "expected the register with its frame slot")
    registers = list(range(0, 9)) + list(range(10, 31))
    for instruction, register, want in zip(block[22:52], registers,
                                           [f"x{n}, [x9{'' if n == 0 else ', #%#x' % (8 * n)}]"
                                            for n in registers]):
        if operand_text(instruction) != want:
            errors.append(f"{SERVICE_RETURN} restores {operand_text(instruction)!r}, "
                          f"expected {want!r}")
    if operands[52] != "x9, [sp, #-0xd8]":
        errors.append(f"{SERVICE_RETURN} restores x9 from {operands[52]!r}, "
                      "expected the frame through the restored SP_EL1")
    refused = blocks.get(SERVICE_REFUSED, [])
    refused_entry = refused[0][0] if refused else None
    start, end = block[0][0], block[0][0] + 4 * len(wanted)
    for index in range(3):
        branch = block[13 + 4 * index]
        target = target_of(branch)
        tail = block[len(wanted) + 2 * index:len(wanted) + 2 * index + 2]
        if target is None or start <= target < end:
            errors.append(f"{SERVICE_RETURN} refusal branch {index + 1} targets "
                          f"{target!r}, which is inside the leaf")
            continue
        if (len(tail) != 2 or mnemonic_of(tail[0]) != "mov"
                or operand_text(tail[0]) != f"x0, #{index + 1:#x}"
                or mnemonic_of(tail[1]) != "b"
                or target_of(tail[1]) != refused_entry):
            errors.append(f"{SERVICE_RETURN} refusal path {index + 1} is "
                          f"{tail!r}, expected one field number and one branch "
                          f"to {SERVICE_REFUSED}")
            continue
        if target != tail[0][0]:
            errors.append(f"{SERVICE_RETURN} refusal branch {index + 1} targets "
                          f"{target:#x}, not its own field load {tail[0][0]:#x}")


def check_service_support(blocks, found, errors):
    """The boot self-checks, the copy helper and the return-refusal terminal."""
    table = {name: address for name, address, _size, _kind in found}
    sink = table.get(SERVICE_SINK)
    fmt_write = blocks.get("core::fmt::write", [])
    fmt_entry = fmt_write[0][0] if fmt_write else None
    panic = blocks.get("core::panicking::panic_fmt", [])
    panic_entry = panic[0][0] if panic else None

    boot = blocks.get(SERVICE_BOOT, [])
    if not boot:
        errors.append(f"no disassembly block for {SERVICE_BOOT}")
    else:
        targets = [target_of(instruction) for instruction in boot
                   if mnemonic_of(instruction) == "bl"]
        checks = [targets.index(table.get(CHECK_SINK)) if table.get(CHECK_SINK) in targets else None,
                  targets.index(table.get(CHECK_ADMISSION)) if table.get(CHECK_ADMISSION) in targets else None]
        if targets.count(table.get(CHECK_SINK)) != 1 \
                or targets.count(table.get(CHECK_ADMISSION)) != 1:
            errors.append(f"{SERVICE_BOOT} runs the sink check "
                          f"{targets.count(table.get(CHECK_SINK))} times and the "
                          f"admission check "
                          f"{targets.count(table.get(CHECK_ADMISSION))} times, "
                          "expected one each")
        elif not checks[0] < checks[1]:
            errors.append(f"{SERVICE_BOOT} runs the admission check before the "
                          "sink check")
        writes = [index for index, target in enumerate(targets)
                  if target == fmt_entry]
        if not writes or (checks[0] is not None and checks[1] is not None
                          and writes[0] < checks[1]):
            errors.append(f"{SERVICE_BOOT} does not print its evidence line "
                          "after the two checks")

    admission = blocks.get(CHECK_ADMISSION, [])
    if not admission:
        errors.append(f"no disassembly block for {CHECK_ADMISSION}")
    else:
        targets = [target_of(instruction) for instruction in admission
                   if mnemonic_of(instruction) == "bl"]
        admit = table.get(ADMIT)
        if targets.count(admit) != ADMISSION_CASES:
            errors.append(f"{CHECK_ADMISSION} runs {targets.count(admit)} "
                          f"admission cases, expected {ADMISSION_CASES}")
        for target in targets:
            if target not in (admit, panic_entry):
                errors.append(f"{CHECK_ADMISSION} calls {target!r}, expected "
                              "only the admission decision and the panic")

    sink_check = blocks.get(CHECK_SINK, [])
    if not sink_check:
        errors.append(f"no disassembly block for {CHECK_SINK}")
    else:
        bounds = [instruction for instruction in sink_check
                  if mnemonic_of(instruction) == "cmp"
                  and operand_text(instruction).endswith(", #0x50")]
        if len(bounds) != 1:
            errors.append(f"{CHECK_SINK} bounds its readback by 0x50 "
                          f"{len(bounds)} times, expected once")
        if not any(instruction[1] == "strb" and first_register(instruction) == "wzr"
                   for instruction in sink_check):
            errors.append(f"{CHECK_SINK} has no byte store of zero")
        if not any(instruction[1] == "ldrb" for instruction in sink_check):
            errors.append(f"{CHECK_SINK} reads no byte back")
        reached = []
        for instruction in sink_check:
            if mnemonic_of(instruction) != "adr":
                continue
            parts = [part.strip() for part in operand_text(instruction).split(",")]
            match = TARGET_RE.match(parts[1]) if len(parts) == 2 else None
            if match:
                reached.append(int(match.group(1), 16))
        if sink not in reached:
            errors.append(f"{CHECK_SINK} does not address {SERVICE_SINK}")

    copy = blocks.get(COPY_USER, [])
    if not copy:
        errors.append(f"no disassembly block for {COPY_USER}")
    else:
        resolved = [(mnemonic, address) for _index, mnemonic, _base, _offset, address
                    in store_and_load_addresses(copy)
                    if mnemonic in STORE_WIDTHS and address is not None]
        if not resolved:
            errors.append(f"{COPY_USER} has no store this check can resolve")
        for mnemonic, address in resolved:
            if sink is None or not sink + 0x10 <= address < sink + SINK_BYTES:
                errors.append(f"{COPY_USER} writes {mnemonic} at {address:#x}, "
                              "which is not one of the sink's data bytes")
        if not any(instruction[1] in ("ldrb", "ldurb") for instruction in copy):
            errors.append(f"{COPY_USER} reads no user byte")
        if any(mnemonic_of(instruction) == "bl" for instruction in copy):
            errors.append(f"{COPY_USER} calls something")

    refused = blocks.get(SERVICE_REFUSED, [])
    if not refused:
        errors.append(f"no disassembly block for {SERVICE_REFUSED}")
    else:
        targets = [target_of(instruction) for instruction in refused
                   if mnemonic_of(instruction) == "bl"]
        if targets.count(panic_entry) != 1:
            errors.append(f"{SERVICE_REFUSED} does not end at the panic")

    for name, address in ((CHECK_SINK, table.get(CHECK_SINK)),
                          (CHECK_ADMISSION, table.get(CHECK_ADMISSION))):
        callers = sorted({caller for caller, block in blocks.items()
                          if caller != name
                          for instruction in block
                          if mnemonic_of(instruction) == "bl"
                          and target_of(instruction) == address})
        if callers != [SERVICE_BOOT]:
            errors.append(f"{name} is called from {callers!r}, expected only "
                          f"{SERVICE_BOOT}")


def check_system_registers(blocks, scenario, errors):
    """ELR_EL1, SPSR_EL1 and SP_EL0 are written only by the two leaves.

    The service leaf writes them from the captured frame and reads them back, so
    after a served write the return values come from the frame and from nothing
    else; a third writer anywhere in the image would break that. The entry leaf
    is the image's own transition, which is checked the same way.
    """
    allowed = (LEAF, SERVICE_RETURN) if scenario.service else (LEAF,)
    for name, block in blocks.items():
        for instruction in block:
            if mnemonic_of(instruction) != "msr":
                continue
            operands = operand_text(instruction)
            if any(register in operands
                   for register in ("ELR_EL1", "SPSR_EL1", "SP_EL0")):
                if name not in allowed:
                    errors.append(f"{name} writes a live return register: "
                                  f"{operands!r}")


def check_plain(blocks, image, errors, scenario):
    """No return, no exception and no RMW in the scanned blocks; one each."""
    for name in SCANNED:
        for instruction in blocks.get(name, []):
            mnemonic = mnemonic_of(instruction)
            operands = operand_text(instruction)
            if mnemonic in ("eret", "ldp", "hvc", "svc", "br", "blr", "ret"):
                errors.append(f"{name} holds {mnemonic}: {operands!r}")
            if mnemonic == "msr" and ("ELR_EL1" in operands or "SP_EL0" in operands
                                      or "SPSR_EL1" in operands or "daif" in operands):
                errors.append(f"{name} writes a register it must not: {operands!r}")
            if EXCLUSIVE_RE.match(mnemonic):
                errors.append(f"{name} holds an atomic read-modify-write: "
                              f"{mnemonic} {operands}".rstrip())
    text = blocks_text(blocks)
    # One `eret` leaves the image's own transition leaf. A service build has a
    # second one in `m3f_service_return`, the return to EL0 after a served write;
    # `check_return_leaf` pins it and `check_system_registers` refuses a third.
    wanted_eret = 2 if scenario.service else 1
    if text.count(" eret") != wanted_eret:
        errors.append(f"the image holds {text.count(' eret')} eret instructions, "
                      f"expected exactly {wanted_eret}")
    if text.count(" hvc") != 1:
        errors.append(f"the image holds {text.count(' hvc')} hvc instructions, "
                      "expected exactly one")
    if text.count(" svc") != 0:
        errors.append(f"the linked text holds {text.count(' svc')} svc "
                      "instructions, expected none")


def blocks_text(blocks):
    return "\n".join(" " + instruction[1] for block in blocks.values()
                     for instruction in block)


def check_boot_sctlr(main, store_index, errors):
    """The word stored at `SCTLR_ADDR` is the one the `mrs` read.

    A pinned constant would satisfy a check that only looked at the store, so
    the rule is def-use: scanning back from the store in the same block, the
    nearest instruction that writes the stored register must be `mrs <that
    register>, SCTLR_EL1`. That coupling is what makes the banner's `sctlr=` a
    readback of the boot value rather than a literal.
    """
    instruction = main[store_index]
    source = operand_text(instruction).split(",")[0].strip()
    if not REGISTER_RE.match(source):
        errors.append(f"{MAIN} stores {source!r} to the boot SCTLR word, "
                      "expected a register")
        return
    # The stored value is eight bytes: `str w8` after `mrs x8, SCTLR_EL1` stores
    # the low half, and 0xc50838 fits in 32 bits, so the banner would not change.
    if not X_REGISTER_RE.match(source):
        errors.append(f"{MAIN} stores the boot SCTLR word from {source}, "
                      "which is not an x-register: the value is 8 bytes")
        return
    names = register_aliases(source)
    for index in range(store_index - 1, -1, -1):
        if not (written_registers(main[index]) & names):
            continue
        writer = main[index]
        operands = [part.strip() for part in operand_text(writer).split(",")]
        if writer[1] == "mrs" and operands[-1] == "SCTLR_EL1":
            # The reading end of the same truncation: `mrs w8, SCTLR_EL1`
            # zero-extends the low half, so the `str x8` after it stores a value
            # the `mrs` never produced. 0xc50838 fits in 32 bits, so the banner
            # would not move either.
            read = first_register(writer)
            if not X_REGISTER_RE.match(read):
                errors.append(
                    f"{MAIN} reads SCTLR_EL1 into {read} at {writer[0]:#x}, "
                    "which is not an x-register: the value is 8 bytes")
            return
        errors.append(
            f"{MAIN} stores the boot SCTLR word from {source}, which the "
            f"{writer[1]} at {writer[0]:#x} writes: the stored value must be "
            "the one `mrs ..., SCTLR_EL1` read")
        return
    errors.append(f"{MAIN} stores the boot SCTLR word from {source}, which no "
                  "instruction in the block writes: the stored value must be "
                  "the one `mrs ..., SCTLR_EL1` read")


def check_boot(blocks, errors, scenario):
    main = blocks.get(MAIN, [])
    if not main:
        errors.append(f"no disassembly block for {MAIN}")
        return
    # A service build runs its sink and admission self-checks from the boot
    # function, between the page copy and the EL0 edge, and prints their one
    # evidence line before entering the fixture.
    called = (LEAF, COPY_PAGES, ENABLE_MMU) + ((SERVICE_BOOT,)
                                               if scenario.service else ())
    entry = {name: (blocks[name][0][0] if blocks.get(name) else None)
             for name in called}
    calls = [(instruction[0], target_of(instruction)) for instruction in main
             if mnemonic_of(instruction) == "bl"]
    for name in called:
        count = sum(1 for _a, target in calls if target == entry[name])
        if count != 1:
            errors.append(f"{MAIN} calls {name} {count} times, expected exactly "
                          "once")
    for name in called:
        elsewhere = sorted({caller for caller, block in blocks.items()
                            if caller != MAIN for instruction in block
                            if mnemonic_of(instruction) == "bl"
                            and target_of(instruction) == entry[name]})
        if elsewhere:
            errors.append(f"{name} is called from {elsewhere!r} as well as the "
                          "boot function")
    touched = store_and_load_addresses(main)
    stores = [index for index, mnemonic, _base, _offset, address in touched
              if mnemonic == "str" and address == SCTLR_ADDR]
    if len(stores) != 1:
        errors.append(f"{MAIN} writes the boot SCTLR word {len(stores)} times, "
                      "expected exactly one")
    order = {}
    for index, instruction in enumerate(main):
        if mnemonic_of(instruction) != "bl":
            continue
        target = target_of(instruction)
        for name, key in ((COPY_PAGES, "copy"), (ENABLE_MMU, "mmu"),
                          (SERVICE_BOOT, "boot"), (LEAF, "leaf")):
            if target == entry.get(name):
                order.setdefault(key, index)
    if len(stores) == 1:
        order["store"] = stores[0]
        check_boot_sctlr(main, stores[0], errors)
    wanted = ["store", "copy", "mmu", "boot", "leaf"] if scenario.service \
        else ["store", "copy", "mmu", "leaf"]
    missing = [key for key in wanted if key not in order]
    if missing:
        errors.append(f"{MAIN} is missing {missing!r} in its ordered boot path")
    elif [order[key] for key in wanted] != sorted(order[key] for key in wanted):
        errors.append(f"{MAIN} boot path order is {order!r}, expected "
                      f"{wanted!r} in that order")


def within_size(blocks, name, sizes):
    """The instructions of one block that lie inside its declared symbol."""
    block = blocks.get(name, [])
    if not block:
        return []
    start = block[0][0]
    limit = start + sizes.get(start, 4 * len(block))
    return [instruction for instruction in block if instruction[0] < limit]


def check_call_graph(blocks, found, errors, scenario):
    """Every callee reachable from the stop handler is named and known.

    A service build's handler reaches its own service functions as well as the
    panic path, so that build's allowed set carries them; the seven stop
    scenarios keep exactly the reviewed set they shipped with.
    """
    allowed = ALLOWED_CALLEE_PREFIXES
    if scenario.service:
        allowed = allowed + SERVICE_CALLEES
    sizes = {address: size for _name, address, size, _kind in found if size}
    by_address = {block[0][0]: name for name, block in blocks.items() if block}
    if not blocks.get(STOP):
        errors.append(f"no disassembly block for {STOP}")
        return
    seen = {STOP}
    queue = [STOP]
    while queue:
        name = queue.pop()
        for instruction in within_size(blocks, name, sizes):
            if mnemonic_of(instruction) != "bl":
                continue
            callee = by_address.get(target_of(instruction))
            if callee is None or not callee.startswith(allowed):
                continue
            if callee not in seen:
                seen.add(callee)
                queue.append(callee)
    for name in sorted(seen | set(SCANNED)):
        for instruction in within_size(blocks, name, sizes):
            if mnemonic_of(instruction) != "bl":
                continue
            callee = by_address.get(target_of(instruction))
            if callee is None:
                errors.append(f"{name} calls {operand_text(instruction)!r}, which "
                              "is not a named symbol")
            elif not callee.startswith(allowed):
                errors.append(f"{name} calls {callee!r}, which is not part of "
                              "the panic-and-power-off path")
    for name in sorted(seen):
        for instruction in within_size(blocks, name, sizes):
            if instruction[1] == "mrs":
                # The return leaf reads the three registers it just wrote back,
                # as its own self-check; `check_return_leaf` pins those reads.
                # Every other read on this path is refused.
                if name == SERVICE_RETURN:
                    continue
                errors.append(f"the stop path reads a live system register in "
                              f"{name}: {operand_text(instruction)!r}")
    for name in ("core::panicking::panic_fmt", "__rustc::rust_begin_unwind", REPORT):
        if name not in seen:
            errors.append(f"the stop path does not reach {name}")
    report = within_size(blocks, REPORT, sizes)
    calls = [index for index, instruction in enumerate(report)
             if mnemonic_of(instruction) == "hvc"]
    if len(calls) != 1:
        errors.append(f"{REPORT} issues {len(calls)} hvc instructions, expected one "
                      "PSCI SYSTEM_OFF")
    else:
        index = calls[0]
        prepared = [operand_text(instruction) for instruction in report[index - 2:index]]
        if prepared != ["w0, #0x8", "w0, #0x8400, lsl #16"]:
            errors.append(f"{REPORT} prepares {prepared!r} before hvc, expected the "
                          "PSCI SYSTEM_OFF function id 0x84000008")
        rest = report[index + 1:]
        names = [mnemonic_of(instruction) for instruction in rest]
        if (names[-2:] != ["wfe", "b"] or target_of(rest[-1]) != rest[-2][0]
                or "ret" in names):
            errors.append(f"{REPORT} does not park after the power-off call: "
                          f"{names!r}")


def check_copy(blocks, found, errors):
    """The copy loop reads the two generated pages into the two frames."""
    block = blocks.get(COPY_PAGES, [])
    if not block:
        errors.append(f"no disassembly block for {COPY_PAGES}")
        return
    addresses = {name: address for name, address, _size, _kind in found}
    touched = store_and_load_addresses(block)
    loads = [address for _i, mnemonic, _b, _o, address in touched
             if mnemonic.startswith(("ldr", "ldur")) and address is not None]
    stores = [address for _i, mnemonic, _b, _o, address in touched
              if mnemonic.startswith(("str", "stur")) and address is not None]
    for label, page in (("M3FP_CODE_PAGE", CODE_ADDR),
                        ("M3FP_STACK_PAGE", STACK_ADDR)):
        if addresses.get(label) != page:
            errors.append(f"{label} is at {addresses.get(label)!r}, expected "
                          f"{page:#x}")
        if not any(page <= address < page + PAGE for address in loads):
            errors.append(f"{COPY_PAGES} does not load from {label}")
    for label, frame in (("M3FP_CODE_FRAME", "code"),
                         ("M3FP_STACK_FRAME", "stack")):
        expected = addresses.get(label)
        if expected is None:
            errors.append(f"symbol {label!r} is missing")
        elif not any(expected <= address < expected + PAGE for address in stores):
            errors.append(f"{COPY_PAGES} does not write to the {frame} frame "
                          f"{label}")
    counts = [operand_text(instruction) for instruction in block
              if mnemonic_of(instruction) == "mov"]
    if counts.count("w9, #0x1000") != 2:
        errors.append(f"{COPY_PAGES} sets up {counts!r}, expected two one-page "
                      "copies")


def check_names(names, errors):
    for name in names:
        lowered = name.lower()
        if "::" not in lowered:
            continue
        for token in NAME_TOKENS:
            if token in lowered:
                errors.append(f"the image defines {name!r}, which names {token}")
                break


def check_image(path, scenario):
    """Static ELF, layout, byte-content and disassembly checks for one image."""
    errors = list(smoke.verify_elf(path))
    with open(path, "rb") as handle:
        image = handle.read()
    for index, name, expected, meaning in (
            (4, "EI_CLASS", 2, "ELFCLASS64"),
            (5, "EI_DATA", 1, "ELFDATA2LSB"),
            (6, "EI_VERSION", 1, "EV_CURRENT")):
        if image[index] != expected:
            errors.append(f"{path}: {name} is {image[index]}, expected "
                          f"{expected} ({meaning})")
    if errors:
        return errors, {}

    if (MARKER + scenario.name).encode() not in image:
        errors.append(f"{path}: lacks the {scenario.name!r} build marker")
    for other in SCENARIOS:
        if other.name != scenario.name and (MARKER + other.name).encode() in image:
            errors.append(f"{path}: carries the {other.name!r} build marker")
    for foreign in FOREIGN_MARKERS:
        if foreign in image:
            errors.append(f"{path}: carries another milestone's marker "
                          f"{foreign!r}")

    sections = check_shape(path, image, errors)
    try:
        found, duplicates = symbols(path)
        names = demangled_names(path)
    except rust_tools.ToolProblem as problem:
        # An LLVM tool that cannot run is an environment problem, not a failed
        # scenario: `run_scenario` turns it into the environment exit code.
        raise rust_tools.ToolProblem(f"{path}: cannot read symbols with the "
                                     f"compiler's LLVM tools: {problem}")
    table = check_symbols(found, duplicates, errors, scenario)
    check_aloneness(sections, found, errors, scenario)
    check_pages(image, sections, scenario, errors)
    check_duplicates(image, sections, found, scenario, errors)
    check_names(names, errors)
    # The one fact the runtime analysis needs from the static image: the sink's
    # address, which the served line must name. A pinned constant here would
    # only prove the constant.
    sink_entry = table.get(SERVICE_SINK) if scenario.service else None
    facts = {"sink": sink_entry[0] if sink_entry else None}
    del table

    try:
        _text, blocks = disassemble(path)
    except rust_tools.ToolProblem as problem:
        raise rust_tools.ToolProblem(f"{path}: cannot disassemble with the "
                                     f"compiler's LLVM tools: {problem}")
    if scenario.service:
        check_addressing_modes(blocks, errors,
                               PINNED_BLOCKS + (SERVICE_RETURN,))
    else:
        check_addressing_modes(blocks, errors)
    check_plain(blocks, image, errors, scenario)
    check_vectors(blocks, errors)
    check_capture(blocks, errors)
    check_mmu(blocks, errors)
    if scenario.service:
        check_service(blocks, found, errors)
        check_return_leaf(blocks, errors)
        check_service_support(blocks, found, errors)
    else:
        check_stop(blocks, errors)
    check_leaf(blocks, errors)
    check_boot(blocks, errors, scenario)
    check_copy(blocks, found, errors)
    check_system_registers(blocks, scenario, errors)
    check_call_graph(blocks, found, errors, scenario)
    return errors, facts


# --- Build and run ---------------------------------------------------------


def build(scenario, no_build):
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
        print(f"m3-fixture-smoke: build failed for scenario {scenario.name!r}",
              file=sys.stderr)
        return None
    return elf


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


def qemu_release(qemu):
    output = subprocess.run([qemu, "--version"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True,
                            check=False).stdout
    for line in output.splitlines():
        match = re.search(r"\bversion\s+(\S+)", line)
        if match:
            return line.strip(), match.group(1)
    return (output.strip().splitlines() or [None])[0], None


def machine_available(qemu):
    name = MACHINE.split(",")[0]
    listed = subprocess.run([qemu, "-M", "help"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True,
                            check=False).stdout
    return any(line.split()[:1] == [name] for line in listed.splitlines()
               if line.strip())


# --- Runtime analysis ------------------------------------------------------


LOCATION_RE = re.compile(r"^  at \S+:\d+:\d+$")


def terminal_prefixes(scenario):
    """The two banner-text prefixes this kind of build's terminal line may use."""
    if scenario.service:
        return (SERVED_PREFIX, SERVICE_REFUSED_PREFIX)
    return (EXPECTED_PREFIX, REFUSED_PREFIX)


def analyse(lines, scenario, sink=None):
    """Apply the whole serial contract for one scenario; return the failures.

    `sink` is `M3FP_SINK`'s address read from the built image, which a served
    line must name; every other expectation is derived from the scenario.
    """
    errors = []
    body = list(lines)
    while body and body[-1] == "":
        body.pop()
    pre = pre_entry_lines(scenario)
    if tuple(body[:len(pre)]) != pre:
        errors.append(f"pre-entry lines are {tuple(body[:len(pre)])!r}, expected "
                      f"{pre!r}")
    rest = body[len(pre):]
    if not rest:
        errors.append("the log holds no terminal line")
        return errors
    terminal = rest[0]
    # One comparison for both kinds: the accepted build's line and the refused
    # build's line (which ends in the pinned `sctlr=` word) are each expected
    # character for character, so a tampered field, a different `sctlr` value,
    # a missing `sctlr` field and an extra field are all the same failure.
    wanted = expected_terminal(scenario, sink)
    if terminal != wanted:
        errors.append(f"terminal line is {terminal!r}, expected {wanted!r}")
    after = rest[1:]
    if after and not (len(after) == 1 and LOCATION_RE.match(after[0])):
        errors.append(f"lines follow the terminal line: {after!r}")
    banners = [line for line in body if line.startswith(PANIC_BANNER)]
    if len(banners) != 1:
        errors.append(f"the log holds {len(banners)} banner lines, expected one")
    prefixes = terminal_prefixes(scenario)
    terminals = [line for line in body if line.startswith(PANIC_PREFIX)
                 and any(prefix in line for prefix in prefixes)]
    if len(terminals) != 1:
        errors.append(f"the log holds {len(terminals)} stop lines, expected one")
    joined = "\n".join(body)
    # A stop or refused build never reaches the later svcs, so its log must not
    # name their next PCs; a served build stops at the second and must not name
    # the third. The one the expected line itself carries is the exception.
    for next_pc in SVC_NEXT_PCS:
        if next_pc not in wanted and next_pc in joined:
            errors.append(f"the log reports {next_pc}, another svc's next PC")
    # The payload's hexadecimal form is rendered exactly once, by the served
    # line, and nowhere else; the refusals never render it.
    wanted_hex = (int(SERVICE_REASONS.get(scenario.name) is None)
                  if scenario.service else 0)
    seen_hex = joined.count(PAYLOAD_HEX)
    if seen_hex != wanted_hex:
        errors.append(f"the log holds the payload's hexadecimal form {seen_hex} "
                      f"times, expected {wanted_hex}")
    if PAYLOAD in joined.encode("latin-1", "replace"):
        errors.append("the log contains the payload's raw bytes")
    wanted_body = list(pre) + [terminal]
    if after:
        wanted_body.append(after[0])
    if body != wanted_body:
        errors.append(f"the log is {body!r}, expected exactly {wanted_body!r}")
    return errors


def synthetic_stop(extra=None, narrow=None):
    """A stop block `check_stop` accepts, plus at most one planted instruction.

    `narrow` gives every load of one rule a `w` destination instead of the `x`
    one the handler uses, so a control can isolate that rule's width test:
    "frame", "gate" or "sctlr". The block is otherwise the accepted one, so no
    other check fires and the refusal has exactly one reason.
    """
    block = []
    address = 0x4008_3000

    def emit(mnemonic, operands):
        nonlocal address
        block.append((address, mnemonic, operands))
        address += 4

    for offset in FRAME_OFFSETS:
        emit("ldr", f"{'w9' if narrow == 'frame' else 'x9'}, [x0, #{offset:#x}]")
    # The trailing symbol text is how objdump renders an `adr`, and it is what
    # `store_and_load_addresses` reads to resolve the base register.
    emit("adr", f"x17, {GATE_ADDR:#x} <M3FP_GATE>")
    for index in range(GATE_WORDS):
        register = f"w{index}" if narrow == "gate" else f"x{index}"
        emit("ldr", f"{register}, [x17, #{8 * index:#x}]")
    emit("adr", f"x8, {SCTLR_ADDR:#x} <M3FP_BOOT_SCTLR>")
    emit("ldr", "w3, [x8]" if narrow == "sctlr" else "x3, [x8]")
    if extra is not None:
        emit(*extra)
    return block


# A stand-in for `M3FP_SINK` in the host block below. Its value is irrelevant:
# the expected line is derived from the same constant, so no check reads it as
# a claim about the linked image.
SYNTHETIC_SINK = 0x4008_F000
SYNTHETIC_SERVICE_SYMBOLS = (
    (ADMIT, 0x4008_3890),
    (COPY_USER, 0x4008_3640),
    (SERVICE_RETURN, 0x4008_1A00),
    ("m3f_service_count", 0x4008_1B20),
    ("m3f_service_served", 0x4008_1B70),
    ("m3f_service_context", 0x4008_1C40),
    ("m3f_service_pointer", 0x4008_1CC0),
    (SERVICE_SINK, SYNTHETIC_SINK),
)


def synthetic_service(extra=None, drop=None, swap=None, before=None):
    """A service handler block `check_service` accepts, plus at most one change.

    `extra` appends one `(mnemonic, operands)` instruction, `drop` removes the
    first instruction whose operand text is the given string, `swap` is
    `(operand text, mnemonic, new operand text)` for one replacement, and
    `before` inserts one `(operand text, mnemonic, operands)` instruction ahead
    of the first match. Operands
    are written the way the disassembler prints them: no `_` digit separators,
    the symbol in angle brackets, and no `#0x0` offset for the zero slot. The
    block is otherwise the accepted one, so a plant's refusal names exactly one
    rule.
    """
    block = []
    address = 0x4008_3710

    def emit(mnemonic, operands):
        nonlocal address
        block.append((address, mnemonic, operands))
        address += 4

    emit("sub", "sp, sp, #0x40")
    emit("str", "x30, [sp, #0x10]")
    emit("stp", "x22, x21, [sp, #0x20]")
    emit("mov", "x22, x0")
    for register, offset in (("x9", "#0x110"), ("x10", "#0x100"),
                             ("x11", "#0x108"), ("x12", "#0xf8"),
                             ("x0", "#0x8"), ("x1", "#0x10"),
                             ("x13", "#0x40"), ("x14", "#0xf0")):
        emit("ldr", f"{register}, [x22, {offset}]")
    emit("ldr", "x15, [x22]")
    emit("adr", f"x17, {SERVICE_ADDR:#x} <M3FP_SERVICE>")
    # Fourteen words, into registers that carry no captured field and not into
    # x0, x1 (the captured buffer and count) or x22 (the frame).
    for index, destination in enumerate(
            ("x2", "x3", "x4", "x5", "x6", "x7", "x15", "x16", "x18",
             "x19", "x20", "x21", "x23", "x24")):
        if index == 0:
            emit("ldr", f"{destination}, [x17]")
        else:
            emit("ldr", f"{destination}, [x17, #{8 * index:#x}]")
    emit("cmp", "x8, #0x40")
    addresses = dict(SYNTHETIC_SERVICE_SYMBOLS)

    def call(suffix):
        emit("bl", f"{addresses[suffix]:#x} <{suffix}>")

    # The record's two fields are copied out of their captured slots before the
    # calls, so a call's arguments cannot also be what the record stores: x19
    # holds the count (x2's slot) and x20 the buffer (x1's slot).
    emit("mov", "x19, x1")
    emit("mov", "x20, x0")
    # The seven calls in the linked order: admission, copy, the three refusals
    # and the served line, then the record and the return leaf.
    for suffix in (ADMIT, COPY_USER, "m3f_service_count", "m3f_service_pointer",
                   "m3f_service_served", "m3f_service_context"):
        call(suffix)
    emit("adr", f"x8, {SYNTHETIC_SINK:#x} <{SERVICE_SINK}>")
    # Count then buffer, the order the record prints. `str x19, [x22]` is frame
    # slot 0.
    emit("stp", "x19, x20, [x8]")
    emit("str", "x19, [x22]")
    emit("mov", "x0, x22")
    call(SERVICE_RETURN)
    if drop is not None:
        block = [instruction for instruction in block
                 if operand_text(instruction) != drop]
    if swap is not None:
        old, mnemonic, new = swap
        for index, instruction in enumerate(block):
            if operand_text(instruction) == old:
                block[index] = (instruction[0], mnemonic, new)
                break
    if before is not None:
        anchor, mnemonic, operands = before
        for index, instruction in enumerate(block):
            if operand_text(instruction) == anchor:
                block.insert(index, (instruction[0], mnemonic, operands))
                break
    if extra is not None:
        emit(*extra)
    return block


def selftest():
    """Host negative set for the runtime analysis and the image-level rules.

    No build and no emulator: the accepted and refused logs are derived from the
    committed fixture, mutated in one place each, and `analyse` must accept the
    first and refuse every mutation for the named reason - so the `sctlr=` pin is
    falsifiable without a virtual machine.
    """
    failures = []

    def check(name, problems, want_clean, marker=None):
        if want_clean:
            if problems:
                failures.append(f"{name}: expected no failure, got {problems!r}")
        elif not problems:
            failures.append(f"{name}: was accepted")
        elif marker is not None and not any(marker in problem for problem in problems):
            failures.append(f"{name}: refused without {marker!r}: {problems!r}")

    def log(scenario, terminal):
        return list(pre_entry_lines(scenario)) + [terminal, "  at image.rs:817:9"]

    accepted_case, refused_case = SCENARIOS[0], SCENARIOS[1]
    accepted = expected_terminal(accepted_case)
    refused = expected_terminal(refused_case)
    tampered = accepted.replace("x2=0xb", "x2=0xc")
    cases = (
        # (name, scenario, lines, must be clean, marker when refused)
        ("accepted line", accepted_case, log(accepted_case, accepted), True, None),
        ("accepted line with sctlr", accepted_case,
         log(accepted_case, accepted + " sctlr=" + BOOT_SCTLR_TEXT), False,
         "terminal line is"),
        ("accepted line with a tampered field", accepted_case,
         log(accepted_case, tampered), False, "terminal line is"),
        ("accepted line without its location", accepted_case,
         log(accepted_case, accepted)[:-1], True, None),
        ("refused line", refused_case, log(refused_case, refused), True, None),
        ("refused line, other sctlr", refused_case,
         log(refused_case, refused[:-len(BOOT_SCTLR_TEXT)] + "0xc50837"), False,
         "terminal line is"),
        ("refused line without sctlr", refused_case,
         log(refused_case, refused[:-len(" sctlr=" + BOOT_SCTLR_TEXT)]), False,
         "terminal line is"),
        ("refused line with an extra field", refused_case,
         log(refused_case, refused + " extra=0x1"), False, "terminal line is"),
        ("an extra line", accepted_case,
         log(accepted_case, accepted) + ["trailing"], False,
         "lines follow the terminal line"),
        ("a repeated pre-entry line", accepted_case,
         [pre_entry_lines(accepted_case)[0]] + log(accepted_case, accepted),
         False, "pre-entry lines are"),
    )
    for name, scenario, lines, want_clean, marker in cases:
        check(name, analyse(lines, scenario), want_clean, marker)

    errors = []
    check_stop({STOP: synthetic_stop()}, errors)
    check("the stop block control", errors, True)
    errors = []
    check_stop({STOP: synthetic_stop(("ldr", "x9, [sp, #0x10]"))}, errors)
    check("a stop block read through sp", errors, False,
          "reads memory through sp")
    errors = []
    check_stop({STOP: synthetic_stop(("stur", "x9, [sp, #0x0]"))}, errors)
    check("a stop block store through sp", errors, True)
    # The frame bound uses each store's own width: a byte at 0xff ends exactly at
    # 0x100 and is accepted, a halfword there is refused.
    errors = []
    check_stop({STOP: synthetic_stop(("strb", "w11, [sp, #0xff]"))}, errors)
    check("a byte store at the frame edge", errors, True)
    errors = []
    check_stop({STOP: synthetic_stop(("strh", "w11, [sp, #0xff]"))}, errors)
    check("a halfword store past the frame edge", errors, False,
          "writes outside its own stack frame")
    errors = []
    check_stop({STOP: synthetic_stop(("str", "x9, [sp, #-0x8]"))}, errors)
    check("a store below the frame", errors, False,
          "writes outside its own stack frame")
    # Both rules on the captured-frame side: a store there is outside the
    # handler's own frame whatever its width, and a load of a slot is the
    # 8-byte `ldr`.
    errors = []
    check_stop({STOP: synthetic_stop(("strb", "w11, [x0, #0x0]"))}, errors)
    check("a byte store through the captured frame", errors, False,
          "writes memory outside its own frame")
    errors = []
    check_stop({STOP: synthetic_stop(("ldrb", "w9, [x0, #0x0]"))}, errors)
    check("a byte load from the captured frame", errors, False,
          "expected the 8-byte ldr")
    # One control per load rule: the same `ldr` with a `w` destination reads four
    # bytes of an eight-byte field, and the low half is the whole value for all of
    # them, so no terminal line can tell the difference.
    errors = []
    check_stop({STOP: synthetic_stop(narrow="frame")}, errors)
    check("a 32-bit load from a frame slot", errors, False,
          "not an x-register")
    errors = []
    check_stop({STOP: synthetic_stop(narrow="gate")}, errors)
    check("a 32-bit load from a gate word", errors, False,
          "not an x-register")
    # The gate range accepts only the counted `ldr`s: another width added beside
    # them sits at the same address and no other rule sees it.
    errors = []
    check_stop({STOP: synthetic_stop(("ldrh", "w9, [x17, #0x0]"))}, errors)
    check("a halfword load from a gate word", errors, False,
          "reads a gate word with 'ldrh'")
    if len(errors) != 1:
        failures.append(f"a halfword load from a gate word: expected exactly "
                        f"one problem, got {errors!r}")
    errors = []
    check_stop({STOP: synthetic_stop(narrow="sctlr")}, errors)
    check("a 32-bit load of the boot SCTLR word", errors, False,
          "not an x-register")
    errors = []
    check_addressing_modes({STOP: synthetic_stop()}, errors)
    check("the addressing-mode control", errors, True)
    # Each planted access is one `check_stop` does not see: the parser reads no
    # operand, so without this rule the block would be accepted silently.
    errors = []
    check_addressing_modes(
        {STOP: synthetic_stop(("str", "x9, [sp], #0x8"))}, errors)
    check("a post-index store through sp", errors, False,
          "addressing mode this check does not model")
    errors = []
    check_addressing_modes(
        {STOP: synthetic_stop(("ldr", f"x9, {SCTLR_ADDR:#x} <M3FP_GATE>"))},
        errors)
    check("a literal-pool load", errors, False,
          "addressing mode this check does not model")
    errors = []
    check_addressing_modes({STOP: synthetic_stop(("ldr", "x9, [sp, #08]"))},
                           errors)
    check("a decimal operand that is not a base-0 number", errors, False,
          "addressing mode this check does not model")
    errors = []
    check_symbols([("M3FP_BOOT_SCTLR", SCTLR_ADDR + 8, 8, "b")], set(), errors,
                  SCENARIOS[0])
    check("the boot SCTLR word off its pinned address", errors, False,
          "expected 0x4008d000")

    handover = [(0x4008_1000, "mrs", "x8, SCTLR_EL1"),
                (0x4008_1004, "tbnz", "w8, #0x0, 0x4008_2000"),
                (0x4008_1008, "adrp", "x9, 0x4008_d000"),
                (0x4008_100c, "str", "x8, [x9]")]
    errors = []
    check_boot_sctlr(handover, 3, errors)
    check("the boot SCTLR handover", errors, True)
    constant = [(0x4008_1000, "movz", "x8, #0x838"),
                (0x4008_1004, "movk", "x8, #0xc5, lsl #16"),
                (0x4008_1008, "adrp", "x9, 0x4008_d000"),
                (0x4008_100c, "str", "x8, [x9]")]
    errors = []
    check_boot_sctlr(constant, 3, errors)
    check("a boot SCTLR store from a constant", errors, False,
          "must be the one")
    # Through `check_boot`, not the rule alone: either narrow end must produce
    # one width error and not a cascade from the ordered-boot-path rule, which
    # needs the store to be found and the three calls in order. Operand text is
    # written the way the disassembler prints it, without digit separators and
    # with the symbol in angle brackets, because `target_of` and the `adrp`
    # reader parse that form and nothing else.
    def synthetic_boot(read="x8, SCTLR_EL1", store="x8, [x9]"):
        return {MAIN: [
                    (0x4008_1000, "mrs", read),
                    (0x4008_1004, "tbnz", "w8, #0x0, 0x40082000 <m3f_copy_pages>"),
                    (0x4008_1008, "adrp", "x9, 0x4008d000 <__bss_start>"),
                    (0x4008_100c, "str", store),
                    (0x4008_1010, "bl", "0x40082000 <m3f_copy_pages>"),
                    (0x4008_1014, "bl", "0x40083000 <m3f_enable_mmu>"),
                    (0x4008_1018, "bl", "0x40084000 <m3f_entry_self_check>")],
                COPY_PAGES: [(0x4008_2000, "ret", "")],
                ENABLE_MMU: [(0x4008_3000, "ret", "")],
                LEAF: [(0x4008_4000, "eret", "")]}
    errors = []
    check_boot(synthetic_boot(store="w8, [x9]"), errors, SCENARIOS[0])
    check("a 32-bit boot SCTLR store", errors, False, "not an x-register")
    if len(errors) != 1:
        failures.append(f"a 32-bit boot SCTLR store: expected exactly one "
                        f"problem, got {errors!r}")
    # The producer end of the same truncation, then the block both narrow
    # controls are planted in: accepted as it stands, so each refusal comes from
    # the width and not from the harness.
    errors = []
    check_boot(synthetic_boot(read="w8, SCTLR_EL1"), errors, SCENARIOS[0])
    check("a 32-bit boot SCTLR read", errors, False, "not an x-register")
    if len(errors) != 1:
        failures.append(f"a 32-bit boot SCTLR read: expected exactly one "
                        f"problem, got {errors!r}")
    errors = []
    check_boot(synthetic_boot(), errors, SCENARIOS[0])
    check("the accepted synthetic boot block", errors, True)

    # --- The service slice ---------------------------------------------------
    # The runtime side first. The served line names the sink the image reports,
    # so the expected line is built from the stand-in and any other address in
    # the log is refused.
    sink = SYNTHETIC_SINK
    served_case = next(s for s in SCENARIOS if s.name == "service-write")
    refused_case = next(s for s in SCENARIOS if s.name == "service-nr")
    served = expected_terminal(served_case, sink)
    service_refused = expected_terminal(refused_case)

    def service_log(name, scenario, terminal, want_clean, marker=None,
                    exactly=None):
        problems = analyse(log(scenario, terminal), scenario, sink)
        check(name, problems, want_clean, marker)
        if exactly is not None and len(problems) != exactly:
            failures.append(f"{name}: expected exactly {exactly} problem(s), "
                            f"got {problems!r}")

    service_log("the served line", served_case, served, True)
    service_log("the served line with another sink", served_case,
                served.replace(f"sink={sink:#x}", f"sink={sink + 4:#x}"),
                False, "terminal line is", exactly=1)
    # A location line is the one tolerated trailing line, so a payload hex form
    # hidden in one is refused by the hex rule and by nothing else.
    lines = log(served_case, served)
    lines[-1] = f"  at {PAYLOAD_HEX}.rs:1:1"
    problems = analyse(lines, served_case, sink)
    check("the payload's hex form in the location line", problems, False,
          "hexadecimal form")
    if len(problems) != 1:
        failures.append("the payload's hex form in the location line: expected "
                        f"exactly one problem, got {problems!r}")
    problems = analyse([line for line in log(served_case, served)
                        if line != ADMISSION_LINE], served_case, sink)
    check("a service log without its admission line", problems, False,
          "pre-entry lines are")
    service_log("the service refusal", refused_case, service_refused, True)
    service_log("a service refusal with another field", refused_case,
                service_refused.replace("x8=0x41", "x8=0x40"), False,
                "terminal line is", exactly=1)

    # The handler's own rules, one plant each: every rule is shown to fire, and
    # the `exactly` count shows it fires alone rather than beside a neighbour.
    addresses = dict(SYNTHETIC_SERVICE_SYMBOLS)
    service_found = [(symbol, address, 4, "t") for symbol, address
                     in SYNTHETIC_SERVICE_SYMBOLS]

    def service(name, want_clean, marker=None, exactly=None, **plants):
        problems = []
        check_service({STOP: synthetic_service(**plants)}, service_found,
                      problems)
        check(name, problems, want_clean, marker)
        if exactly is not None and len(problems) != exactly:
            failures.append(f"{name}: expected exactly {exactly} problem(s), "
                            f"got {problems!r}")

    width = "expected the 8-byte ldr into an x-register"
    service("the service handler control", True)
    service("a captured field loaded into a w-register", False, width, exactly=1,
            swap=("x9, [x22, #0x110]", "ldr", "w9, [x22, #0x110]"))
    service("a service word loaded into a w-register", False, width, exactly=1,
            swap=("x2, [x17]", "ldr", "w2, [x17]"))
    service("a halfword load of a service word", False,
            "reads memory with ldrh into w9", exactly=1,
            extra=("ldrh", "w9, [x17, #0x0]"))
    service("a store at a service word", False,
            "which is neither its own frame", exactly=1,
            extra=("str", "x9, [x17, #0x0]"))
    service("a load from an address the handler does not name", False,
            "neither a captured frame slot nor a service word", exactly=1,
            extra=("ldr", "x9, [x5, #0x0]"))
    service("a store past the handler's own frame", False,
            "writes outside its own stack frame", exactly=1,
            extra=("str", "x9, [sp, #0x40]"))
    service("a missing captured field", False, "loads frame offsets",
            exactly=1, drop="x9, [x22, #0x110]")
    service("a missing service word", False, "loads service words",
            exactly=1, drop="x2, [x17]")
    service("a second capacity comparison", False,
            "immediate comparisons with", exactly=1,
            extra=("cmp", "x9, #0x40"))
    service("a live system register read", False,
            "reads a live system register", exactly=1,
            extra=("mrs", "x9, ELR_EL1"))
    service("the service vector read from another address", False,
            "neither a captured frame slot nor a service word",
            swap=(f"x17, {SERVICE_ADDR:#x} <M3FP_SERVICE>", "adr",
                  f"x17, {GATE_ADDR:#x} <M3FP_GATE>"))
    service("a store into the sink's data", False, "writes the sink as",
            exactly=1, extra=("str", "x9, [x8, #0x10]"))
    service("the sink's fields in the wrong order", False,
            "expected the captured count (x2) then the buffer (x1)", exactly=1,
            swap=("x19, x20, [x8]", "stp", "x20, x19, [x8]"))
    service("a return call without the frame in x0", False,
            "does not pass the captured frame in x0", exactly=1,
            swap=("x0, x22", "mov", "x0, x9"))
    service("a buffer call without the captured buffer", False,
            "at one of its two buffer calls", exactly=1,
            before=(f"{addresses[COPY_USER]:#x} <{COPY_USER}>", "mov",
                    "x0, x1"))
    service("a call made twice", False, "calls the count refusal 2 times",
            exactly=1,
            extra=("bl", f"{addresses['m3f_service_count']:#x} "
                         "<m3f_service_count>"))

    for failure in failures:
        print(f"m3-fixture-smoke: selftest: {failure}", file=sys.stderr)
    print("m3-fixture-smoke: selftest " + ("PASS" if not failures else "FAIL"))
    return EXIT_OK if not failures else EXIT_FAIL


def wait_for_terminal(process, log_path, timeout_s):
    """Poll the serial log until a terminal line appears, QEMU dies, or timeout."""
    deadline = time.monotonic() + timeout_s
    while True:
        lines = smoke.read_lines(log_path)
        if any(line.startswith(PANIC_PREFIX) for line in lines):
            return "ok", lines
        code = process.poll()
        if code is not None:
            lines = smoke.read_lines(log_path)
            if any(line.startswith(PANIC_PREFIX) for line in lines):
                return "ok", lines
            return f"exited before the terminal line ({code})", lines
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return "timeout", lines
        time.sleep(min(0.02, remaining))


def settle(process, log_path, seconds):
    """Require the guest to power itself off; the status is not evidence."""
    try:
        process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        return "did not power off after the terminal line"
    return "ok"


def run_scenario(scenario, qemu, args):
    elf = build(scenario, args.no_build)
    if elf is None:
        return EXIT_FAIL
    if not os.path.exists(elf):
        print(f"m3-fixture-smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    try:
        errors, facts = check_image(elf, scenario)
    except rust_tools.ToolProblem as problem:
        return env_problem(f"the image checks cannot run: {problem}")
    if errors:
        for error in errors:
            print(f"m3-fixture-smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL
    sink = facts.get("sink")
    if scenario.service and sink is None:
        print(f"m3-fixture-smoke: the image checks reported no {SERVICE_SINK} "
              "address", file=sys.stderr)
        return EXIT_FAIL
    if scenario.service:
        print("  image: shape, page symbols, gate vector, service vector, "
              "vectors, capture body, service handler, return leaf, support, "
              "boot path OK")
    else:
        print("  image: shape, page symbols, gate vector, vectors, capture body, "
              "stop handler, leaf, boot path OK")

    os.makedirs(args.log_dir, exist_ok=True)
    log_path = os.path.join(args.log_dir, f"{scenario.name}.serial.log")
    err_path = os.path.join(args.log_dir, f"{scenario.name}.qemu.stderr")
    open(log_path, "wb").close()

    argv = qemu_argv(qemu, elf, f"file:{log_path}")
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}  (timeout {args.timeout}s)")
    status = "not started"
    lines = []
    with open(err_path, "wb") as stderr_file:
        process = subprocess.Popen(argv, cwd=REPO, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL,
                                   stderr=stderr_file, start_new_session=True)
        try:
            status, lines = wait_for_terminal(process, log_path, args.timeout)
            if status == "ok":
                status = settle(process, log_path, args.settle)
                lines = smoke.read_lines(log_path)
        finally:
            smoke.terminate(process)

    print(f"  serial log: {log_path}")
    print(f"  image sha256: {smoke.sha256(elf)}")
    print(f"  expected terminal: {expected_terminal(scenario, sink)!r}")
    print(f"  serial lines: {[line for line in lines if line]!r}")
    if status == "timeout":
        print(f"m3-fixture-smoke: scenario {scenario.name} timed out",
              file=sys.stderr)
        return EXIT_TIMEOUT
    if status != "ok":
        print(f"m3-fixture-smoke: scenario {scenario.name}: {status}",
              file=sys.stderr)
        return EXIT_FAIL
    failures = analyse(lines, scenario, sink)
    if failures:
        for failure in failures:
            print(f"m3-fixture-smoke: {scenario.name}: {failure}", file=sys.stderr)
        return EXIT_FAIL
    print(f"  scenario {scenario.name}: OK (exact evidence, in order)")
    return EXIT_OK


def run_interactive(qemu, args):
    elf = SCENARIOS[0].elf_path()
    if not os.path.exists(elf):
        print(f"m3-fixture-smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    argv = qemu_argv(qemu, elf, interactive=True)
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    return subprocess.run(argv, cwd=REPO, check=False).returncode


def main(argv):
    parser = Parser(prog="m3-fixture-smoke", description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", default=None,
                        help="qemu-system-aarch64 to run (default: search PATH)")
    parser.add_argument("--no-build", action="store_true",
                        help="use the images already in the target directories")
    parser.add_argument("--scenario", default=None,
                        help="run one scenario by name (default: all)")
    parser.add_argument("--timeout", type=float, default=20.0,
                        help="seconds to wait for each scenario's terminal line")
    parser.add_argument("--settle", type=float, default=10.0,
                        help="seconds to wait for the guest to power off")
    parser.add_argument("--log-dir", default=os.path.join(REPO, "target",
                                                          "m3-fixture-smoke", "logs"),
                        help="where the serial logs are written")
    parser.add_argument("--interactive", action="store_true",
                        help="boot the frozen scenario with the serial console in "
                             "the terminal")
    parser.add_argument("--selftest", action="store_true",
                        help="run the host negative set for the log analysis "
                             "without building or booting anything")
    args = parser.parse_args(argv)

    if args.scenario is not None:
        chosen = [scenario for scenario in SCENARIOS if scenario.name == args.scenario]
        if not chosen:
            print(f"m3-fixture-smoke: no scenario named {args.scenario!r}",
                  file=sys.stderr)
            return EXIT_USAGE
    else:
        chosen = list(SCENARIOS)

    try:
        global FIXTURE
        FIXTURE = package.admit_path(package.DEFAULT_FIXTURE)
    except package.Unavailable as problem:
        return env_problem(f"the committed fixture is not readable: {problem}")
    except package.Refused as problem:
        return env_problem(f"the committed fixture is not the frozen one: {problem}")

    if args.selftest:
        return selftest()

    problem = toolchain_problem()
    if problem is not None:
        return env_problem(problem)

    qemu = smoke.find_qemu(args.qemu)
    if qemu is None:
        return env_problem("no qemu-system-aarch64 found")
    release, version = qemu_release(qemu)
    print(f"qemu: {release}")
    if version != QEMU_VERSION:
        return env_problem(f"QEMU is {version!r}, this profile is pinned to "
                           f"{QEMU_VERSION}")
    if not machine_available(qemu):
        return env_problem(f"this QEMU does not implement {MACHINE.split(',')[0]}")
    try:
        rustc_line, rustc_source = rust_tools.compiler_version()
    except rust_tools.ToolProblem as problem:
        return env_problem(str(problem))
    print(f"rustc: {rustc_line}")
    if rustc_source is not None:
        print(f"       from {rustc_source}")

    if args.interactive:
        return run_interactive(qemu, args)

    status = EXIT_OK
    for scenario in chosen:
        print(f"scenario {scenario.name}:")
        result = run_scenario(scenario, qemu, args)
        if result != EXIT_OK:
            status = result
            break
    print("m3-fixture-smoke: " + ("PASS" if status == EXIT_OK else "FAIL"))
    return status


FIXTURE = None


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
