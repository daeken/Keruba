#!/usr/bin/env python3
"""Keruba x86-64 serial boot-probe smoke test.

Boots the probe image on the pinned QEMU machine, then - after QEMU has stopped -
reads the serial log once and requires the scenario's exact records, in order, as
complete lines, plus the scenario's own QEMU exit status.

What this proves and what it does not
-------------------------------------
It proves that, on this machine and CPU under TCG, the documented PVH handoff
reaches the composition entry point, the entry state matches the contract, and
exactly `Hello from Keruba` - followed, in the probe build, by exactly the panic
banner - is written to COM1 as complete lines before the guest stops QEMU through
`isa-debug-exit`.
It proves nothing about userspace, scheduling, interrupts, memory protection,
SMP, Linux compatibility or verification: the probe has none of those.

Exit codes
----------
  0  every scenario produced its exact records and exit status
  1  a scenario failed (wrong/missing/partial record, wrong exit status, build
     failure, bad image, wrong-build evidence, QEMU refusing to launch) or a
     default-target workspace build broke
  2  a scenario did not stop QEMU within `--timeout`
  3  the environment is unusable (no QEMU, this QEMU does not list the pinned
     machine type or the `isa-debug-exit` device, the pinned Rust toolchain has
     no `x86_64-unknown-none` target or cannot report its own sysroot or target
     libdir, or its `llvm-objdump` cannot disassemble the image)
  4  this script was called wrongly
  5  the `rustc` or `cargo` that would build - `rustc` on PATH, or the one
     `RUSTC` / `CARGO_BUILD_RUSTC` names - does not report the version this
     repository pins in `rust-toolchain.toml`, cannot be run at all, or a
     compiler wrapper (`RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`,
     `CARGO_BUILD_RUSTC_WRAPPER`) is set, so the compiler cannot be confirmed

Build isolation
---------------
Each scenario has its own Cargo target directory and its own probe marker, and
every invocation writes its logs into a fresh run directory, so a probe build can
never be accepted as normal-boot evidence or vice versa and an earlier run's log
can never be read as this run's evidence. The scenario target directory is set
explicitly on every build, so a `CARGO_TARGET_DIR` inherited from the caller
cannot move the artifact away from the path this script verifies. The script
creates nothing at that inherited path and deletes nothing anywhere; the way to
check the override is to run it with an unrelated value, for example
`CARGO_TARGET_DIR=/tmp/x86-unrelated python3 scripts/x86_smoke.py`, which must
pass and leave `/tmp/x86-unrelated` untouched.

The script also builds the AArch64 workspace three ways in its own target
directory: dev-profile libraries, every dev-profile bin that can link
unoptimized, and every bin in the release profile. The x86 slice adds a workspace
member and a `kernel` bin, and both must keep building for the M1 target on
machines that never run the x86 probe. An image whose linker script pins exact
LOAD addresses and sizes links only when optimized; the crate that builds it
declares itself `release-only` in its own manifest, the dev-profile bin build
excludes exactly the crates that declare it (see `RELEASE_ONLY_KEY`), and the
release build below covers them - so there is no name list here to keep in step.

Toolchain pin
The script refuses to run on a toolchain other than the one `rust-toolchain.toml`
pins, and that check is not conditional on building: `--no-build` still runs it,
because the image checks below ask that compiler for its target libdir and
disassemble the image with the `llvm-objdump` installed beside it, so an unpinned
compiler would contribute to the evidence even when nothing is compiled. Every
`rustc`, `cargo` and `llvm-objdump` call runs with this repository as its working
directory, so rustup resolves `rust-toolchain.toml` from here and not from the
directory the script was invoked from. The compiler probed is the one cargo would
run - `RUSTC` (or `CARGO_BUILD_RUSTC`) when either is set, otherwise `rustc` on
PATH - and it is the same compiler every later toolchain query names
(`rustc_program`), not PATH's `rustc` a second time. A set `RUSTC_WRAPPER`,
`RUSTC_WORKSPACE_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` is refused rather than
trusted, because a wrapper decides the compiler itself and its own `--version` is
not the compiler's version.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import re
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
# The root toolchain pin this script refuses to bypass; see `unpinned_toolchain`.
TOOLCHAIN_FILE = os.path.join(REPO, "rust-toolchain.toml")

# --- Pinned boot contract (must match docs/x86-boot-contract.md) -------------
# The M1 image triple. `.cargo/config.toml` already makes it the default build
# target; the workspace regression check names it explicitly so an inherited
# `CARGO_BUILD_TARGET` cannot move that build to another architecture.
AARCH64_TRIPLE = "aarch64-unknown-none-softfloat"
TARGET_TRIPLE = "x86_64-unknown-none"
# A crate whose image pins its LOAD layout in its own linker script - exact
# region addresses and sizes that only fit an optimized link - declares that in
# its own manifest:
#
#     [package.metadata.keruba]
#     release-only = true
#
# The dev-profile all-features workspace build below excludes exactly the crates
# that declare it, and the release build covers them, because a dev-profile link
# of such an image is not an artifact this repository supports: every script that
# builds one, `scripts/m3_el0_smoke.py` included, uses `--release`. Declaring it
# in the crate instead of listing names here keeps the exclusion from going stale
# and travelling with the crate's own commit: whatever order the crates and this
# script land in, a crate is excluded as soon as the build sees its declaration.
# The declaration is still the crate's own obligation - a fixed-layout crate that
# lands without one fails the dev-profile build below until it adds it - so this
# derives the exclusion, it does not remove the need to declare it. Declare it
# only because the linker script fixes region budgets, never
# to hide a compile or link error, which this check exists to catch: removing the
# declaration makes that crate's unoptimized link fail here again. Spellings that
# differ only in case or in `_` versus `-` are accepted, so a near miss cannot
# silently drop the exclusion.
RELEASE_ONLY_KEY = "release-only"
# Where a Cargo target directory keeps the `x86-boot` bin on this triple.
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", "x86-boot")
# A `panic-probe` image contains this string in .rodata; a normal image must not.
PANIC_PROBE_MARKER = b"x86-64 boot panic-path probe"
# `pc-q35-10.0` is a *versioned* machine type: later QEMU releases keep
# implementing it exactly as QEMU 10.0 did, so newer emulators cannot drift the
# probe's assumptions (RAM below 4 GiB, ISA COM1 at 0x3f8, A20, the PVH option
# ROM, where `isa-debug-exit` lives) underneath it.
# `qemu64-v1` is the *versioned* name of the CPU model. Plain `qemu64` is an
# alias that each machine type may remap to a different model version, which
# would leave the CPU model to the machine type instead of to the contract. On
# `pc-q35-10.0` with QEMU 11.1.4 both names expand to the same model (QMP
# `query-cpu-model-expansion`, `type: full`: 525 properties, no difference).
MACHINE = "pc-q35-10.0"
CPU = "qemu64-v1"
SMP = "1"
RAM_MIB = "128"
# One vCPU on one TCG thread: the probe has no synchronization primitive and
# makes no claim about multi-threaded TCG, so the threading mode is pinned
# explicitly rather than inherited as a default.
ACCEL = "tcg,thread=single"
EXIT_DEVICE = "isa-debug-exit,iobase=0x501,iosize=0x4"

# Static image layout: linked at 1 MiB, and the boot stub identity maps exactly
# the first 2 MiB (one 2 MiB page), which contains the image and the stack. COM1
# is port I/O in a separate address space and is not mapped.
IMAGE_BASE = 0x0010_0000
IMAGE_END_LIMIT = 0x0020_0000

# `isa-debug-exit` exits with `(byte << 1) | 1`.
EXIT_CODE_NORMAL = 0x10
EXIT_CODE_PANIC = 0x11
STATUS_NORMAL = (EXIT_CODE_NORMAL << 1) | 1  # 33
STATUS_PANIC = (EXIT_CODE_PANIC << 1) | 1  # 35

HELLO = "Hello from Keruba"
PANIC_FIRST_LINE = "\u00a1AY KERUBA! kernel panic: x86-64 boot panic-path probe"

EXIT_OK, EXIT_FAIL, EXIT_TIMEOUT, EXIT_ENV = 0, 1, 2, 3
EXIT_USAGE = 4
EXIT_TOOLCHAIN = 5

# Each scenario builds into its own directory. It is set explicitly on every
# build, so the image path this script verifies is always the path this build
# wrote, whatever `CARGO_TARGET_DIR` the caller may have exported, and one
# scenario can never overwrite - or be credited with - the other's image.
BANNER_TARGET_DIR = os.path.join(REPO, "target", "x86-banner")
PANIC_TARGET_DIR = os.path.join(REPO, "target", "x86-panic-probe")
# Isolated directory for the AArch64 workspace regression builds.
WORKSPACE_CHECK_DIR = os.path.join(REPO, "target", "x86-workspace-check")

ELFS = struct.Struct("<16sHHIQQQIHHHHHH")  # ELF64 header
ELF64_PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
ET_EXEC, EM_X86_64 = 2, 62
PT_LOAD, PT_DYNAMIC, PT_INTERP, PT_NOTE = 1, 2, 3, 4
PVH_NOTE_NAME = b"Xen\x00"
PVH_NOTE_TYPE = 18  # XEN_ELFNOTE_PHYS32_ENTRY

# The boot stub never initialises floating-point or SIMD state (CR4.OSFXSR is
# 0 and the target is soft-float), so the image must not contain a single FPU or
# vector instruction - a compiler-emitted SSE `memset` would silently make the
# probe depend on state it does not set up. This mirrors the pinned-LLVM codegen
# check `scripts/entry_smoke.py` performs for AArch64 exclusives.
FP_SIMD_RE = re.compile(
    r"\b(?:xmm|ymm|zmm)\d|\bst\(\d\)|"
    r"\b(?:fld|fst|fstp|fild|fist|fistp|fadd|fsub|fmul|fdiv|fsqrt|fabs|fchs|"
    r"fcom|fucom|fxch|fnstcw|fldcw|fxsave|fxrstor|movaps|movups|movapd|movupd|"
    r"movdqa|movdqu|addps|subps|mulps|divps|xorps|pxor|lddqu)\b")


class Parser(argparse.ArgumentParser):
    """A usage error must not be reported as the timeout exit code (2)."""

    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: error: {message}", file=sys.stderr)
        raise SystemExit(EXIT_USAGE)


class Scenario:
    """One boot configuration and its exact expected evidence."""

    def __init__(self, name, target_dir, features, expected, status, expect_probe=False):
        self.name = name
        self.target_dir = target_dir
        self.features = tuple(features)
        # Ordered: the evidence must appear in this order in the serial log.
        self.expected = tuple(expected)
        self.status = status
        self.expect_probe = expect_probe

    def elf_path(self):
        return os.path.join(self.target_dir, BUILD_TRIPLE_DIR)


SCENARIOS = (
    Scenario("banner", BANNER_TARGET_DIR, (), (HELLO,), STATUS_NORMAL),
    Scenario(
        "panic",
        PANIC_TARGET_DIR,
        ("panic-probe",),
        # The hello line must precede the banner: a guest that panicked before
        # printing it has not demonstrated the boot this scenario is for.
        (HELLO, PANIC_FIRST_LINE),
        STATUS_PANIC,
        expect_probe=True,
    ),
)


def env_problem(message):
    print(f"x86_smoke: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


def find_qemu(explicit):
    candidate = explicit or os.environ.get("QEMU") or "qemu-system-x86_64"
    found = shutil.which(candidate)
    if not found:
        raise SystemExit(env_problem(
            f"QEMU executable not found ({candidate!r}); install QEMU or pass --qemu PATH"))
    return found


def qemu_argv(qemu, elf, serial, interactive=False):
    argv = [
        qemu,
        "-M", MACHINE,
        "-accel", ACCEL,
        "-cpu", CPU,
        "-smp", SMP,
        "-m", RAM_MIB,
        "-kernel", elf,
        "-display", "none",
        "-no-reboot",
        "-device", EXIT_DEVICE,
    ]
    if interactive:
        # Ctrl-A X quits the guest from the multiplexed monitor.
        argv += ["-serial", "mon:stdio"]
    else:
        argv += ["-monitor", "none", "-serial", serial]
    return argv


def read_bytes(path):
    """The log file's current contents, or nothing if it does not exist yet."""
    try:
        with open(path, "rb") as handle:
            return handle.read()
    except FileNotFoundError:
        return b""


def decode_lines(data):
    """Every line in a log snapshot, including an unterminated final fragment."""
    return data.decode("utf-8", "replace").split("\n")


def complete_records(data):
    """The newline-terminated records in a log snapshot.

    A trailing fragment is not a record: the guest may still be extending it, so
    matching it would accept evidence the guest has not finished producing.
    """
    end = data.rfind(b"\n")
    if end < 0:
        return []
    return data[:end + 1].decode("utf-8", "replace").split("\n")[:-1]


def ends_with_record(data):
    """Is the snapshot non-empty and newline-terminated (no half-written tail)?"""
    return data.endswith(b"\n")


def in_order(lines, expected):
    """Are all of `expected` present in `lines`, in that order?"""
    remaining = iter(lines)
    return all(any(line == want for line in remaining) for want in expected)


def wait_for_exit(process, timeout_s):
    """Wait for QEMU to stop, without reading the serial log.

    Returns `("exited", code)` or `("timeout", None)`. Nothing is read from the
    log while the guest runs, so the only snapshot taken later describes the
    finished run rather than a moment mid-boot.
    """
    deadline = time.monotonic() + timeout_s
    while True:
        exit_code = process.poll()
        if exit_code is not None:
            return "exited", exit_code
        if time.monotonic() >= deadline:
            return "timeout", None
        # Never sleep past the deadline: a short --timeout must mean what it says.
        time.sleep(min(0.02, max(0.0, deadline - time.monotonic())))


def judge(scenario, kind, exit_code, data):
    """The verdict for one finished (or killed) run, from one log snapshot.

    A pass needs all three: QEMU stopped with the scenario's own status, the
    expected records are present in order, and the log ends on a record boundary
    - a half-written last line is not evidence the guest finished saying it.
    """
    if kind == "timeout":
        return "timeout"
    if exit_code != scenario.status:
        return f"exited ({exit_code})"
    if not in_order(complete_records(data), scenario.expected):
        return f"exited ({exit_code}), missing expected records"
    if not ends_with_record(data):
        return f"exited ({exit_code}), log ends mid-record"
    return "ok"


def terminate(process):
    """Make sure QEMU and anything it spawned is gone."""
    if process.poll() is not None:
        return
    try:
        os.killpg(os.getpgid(process.pid), signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=5)
        return
    except subprocess.TimeoutExpired:
        pass
    try:
        os.killpg(os.getpgid(process.pid), signal.SIGKILL)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        print("x86_smoke: warning: QEMU survived SIGKILL", file=sys.stderr)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parse_notes(image, offset, size):
    """Yield (name, type, desc) for each ELF note in a PT_NOTE segment.

    The segment must be exactly a whole number of notes: a note header, its
    payload *including 4-byte padding*, or a trailing partial header that runs
    past the segment is an error. A malformed image is reported, not searched for
    foreign bytes, and trailing slack is not silently skipped.
    """
    end = offset + size
    while offset < end:
        if offset + 12 > end:
            raise ValueError(
                f"{end - offset} trailing bytes at {offset:#x} are too short for "
                f"an ELF note header (segment ends at {end:#x})")
        namesz, descsz, note_type = struct.unpack_from("<III", image, offset)
        offset += 12
        # Bound by the *padded* sizes: the payload advance below includes the
        # padding, so a note whose padding alone crosses the end is malformed.
        after = offset + ((namesz + 3) & ~3) + ((descsz + 3) & ~3)
        if after > end:
            raise ValueError(
                f"note at {offset - 12:#x} (namesz {namesz}, descsz {descsz}, "
                f"padded to {after - offset:#x}) runs past the end of its "
                f"PT_NOTE segment at {end:#x}")
        name = image[offset:offset + namesz]
        offset += (namesz + 3) & ~3
        desc = image[offset:offset + descsz]
        offset += (descsz + 3) & ~3
        yield name, note_type, desc


def verify_elf(path):
    """Check the static layout and PVH boot note the contract promises."""
    errors = []
    with open(path, "rb") as handle:
        image = handle.read()
    if len(image) < ELFS.size:
        return [f"{path}: {len(image)} bytes, too short for an ELF64 header"]
    if image[:4] != b"\x7fELF":
        return [f"{path}: not an ELF file"]
    if image[4] != 2:
        return [f"{path}: ELF class {image[4]}, expected ELFCLASS64"]
    header = ELFS.unpack_from(image, 0)
    # `ELFS` includes the 16-byte e_ident, so indices are one higher than the
    # e_ident-less decoder in `scripts/smoke.py`.
    e_type, e_machine, e_entry = header[1], header[2], header[4]
    e_phoff, e_phentsize, e_phnum = header[5], header[9], header[10]
    if e_type != ET_EXEC:
        errors.append(f"e_type is {e_type}, expected ET_EXEC ({ET_EXEC})")
    if e_machine != EM_X86_64:
        errors.append(f"e_machine is {e_machine}, expected EM_X86_64 ({EM_X86_64})")
    if e_entry != IMAGE_BASE:
        errors.append(f"entry point is {e_entry:#x}, expected {IMAGE_BASE:#x}")
    # The program header table is decoded field by field, so a table or segment
    # that runs past the file would otherwise be read from unrelated bytes.
    if e_phentsize != ELF64_PROGRAM_HEADER.size:
        # The table cannot be decoded with a different stride, so stop here
        # rather than unpacking at wrong offsets.
        return errors + [f"e_phentsize is {e_phentsize}, expected "
                         f"{ELF64_PROGRAM_HEADER.size}"]
    if e_phnum == 0:
        errors.append("image has no program headers")
    elif e_phoff + e_phnum * e_phentsize > len(image):
        errors.append(f"program header table [{e_phoff:#x}, "
                      f"{e_phoff + e_phnum * e_phentsize:#x}) runs past the end "
                      f"of the {len(image)}-byte file")
        return errors
    loads, notes = [], []
    for index in range(e_phnum):
        fields = ELF64_PROGRAM_HEADER.unpack_from(image, e_phoff + index * e_phentsize)
        p_type, p_flags, p_offset, p_vaddr, p_paddr, p_filesz, p_memsz = (
            fields[0], fields[1], fields[2], fields[3], fields[4], fields[5],
            fields[6])
        if p_offset + p_filesz > len(image):
            errors.append(f"segment {index} file range [{p_offset:#x}, "
                          f"{p_offset + p_filesz:#x}) runs past the end of the "
                          f"{len(image)}-byte file")
            continue
        if p_type == PT_INTERP:
            errors.append("image has a PT_INTERP program header (dynamic loader)")
        if p_type == PT_DYNAMIC:
            errors.append("image has a PT_DYNAMIC program header (dynamic linking)")
        if p_type == PT_LOAD:
            # The boot stub identity maps physical memory, so a load segment's
            # link address must be its load address: a difference would put code
            # somewhere other than where the ELF entry point says it is.
            if p_paddr != p_vaddr:
                errors.append(f"PT_LOAD at {p_vaddr:#x} has p_paddr {p_paddr:#x}; "
                              "the identity-mapped boot stub needs them equal")
            loads.append((p_vaddr, p_memsz, p_flags))
        if p_type == PT_NOTE:
            try:
                notes.extend(parse_notes(image, p_offset, p_filesz))
            except ValueError as error:
                errors.append(f"malformed PT_NOTE segment: {error}")
    if not loads:
        errors.append("image has no PT_LOAD segments")
    else:
        first = min(vaddr for vaddr, _memsz, _flags in loads)
        if first != IMAGE_BASE:
            errors.append(f"first PT_LOAD is {first:#x}, expected {IMAGE_BASE:#x}")
        executable_at_entry = any(
            vaddr <= e_entry < vaddr + memsz and flags & 1
            for vaddr, memsz, flags in loads)
        if not executable_at_entry:
            errors.append(f"no executable PT_LOAD contains the entry point {e_entry:#x}")
        for vaddr, memsz, _flags in loads:
            if vaddr < IMAGE_BASE or vaddr + memsz > IMAGE_END_LIMIT:
                errors.append(
                    f"PT_LOAD {vaddr:#x}+{memsz:#x} leaves the single mapped "
                    f"2 MiB page [{IMAGE_BASE:#x}, {IMAGE_END_LIMIT:#x})")
    pvh = [desc for name, note_type, desc in notes
           if name == PVH_NOTE_NAME and note_type == PVH_NOTE_TYPE]
    if not pvh:
        errors.append("image has no PVH note (Xen, type 18); QEMU -kernel would refuse it")
    else:
        for desc in pvh:
            if len(desc) != 4:
                errors.append(f"PVH note descriptor is {len(desc)} bytes, expected 4")
                continue
            phys32_entry = struct.unpack("<I", desc)[0]
            if phys32_entry != e_entry:
                errors.append(
                    f"PVH 32-bit entry is {phys32_entry:#x}, expected e_entry {e_entry:#x}")
    return errors


def verify_probe_marker(path, expect_probe):
    """A probe image must advertise the probe; a normal image must not."""
    with open(path, "rb") as handle:
        image = handle.read()
    present = PANIC_PROBE_MARKER in image
    if expect_probe and not present:
        return [f"{path}: lacks {PANIC_PROBE_MARKER!r}, so it is not a probe image"]
    if not expect_probe and present:
        return [f"{path}: contains {PANIC_PROBE_MARKER!r}, so it is a probe image "
                "and cannot serve as normal-boot evidence"]
    return []


def tool_stdout(exe, argv):
    """Return `(stdout, problem)` for `<exe> <argv>` run from the repository root.

    stderr is captured separately and never merged into the answer: rustup
    announces its own work there (`info: syncing channel updates for ...`), and a
    probe that reads that as the value reports a bogus path or a bogus version.
    A non-zero exit status, or an executable that cannot be started at all, is a
    problem - its message quotes the first non-empty stderr line as the reason.
    """
    command = [exe, *argv]
    shown = " ".join(shlex.quote(word) for word in command)
    try:
        completed = subprocess.run(command, cwd=REPO, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, check=False)
    except OSError as error:
        return None, f"`{shown}` cannot run ({error})"
    if completed.returncode != 0:
        complained = [line.strip() for line in completed.stderr.splitlines()
                      if line.strip()]
        noise = f": {complained[0]}" if complained else ""
        return None, f"`{shown}` failed with exit status {completed.returncode}{noise}"
    return completed.stdout, None


def fp_simd_instructions(elf):
    """Return `(lines, problem)`: the floating-point or SIMD instructions in `elf`.

    The disassembler is the `llvm-objdump` installed beside the compiler
    `rustc_program` selects - the one the pin check verified and the one cargo
    builds these images with, not whatever `rustc` happens to be first on PATH.
    (The other smokes - `scripts/smoke.py`, `scripts/entry_smoke.py` and
    `scripts/m3_el0_smoke.py` - derive their disassembler through the same
    `--print target-libdir` path, from bare `rustc`; none of them has a pin guard,
    so nothing there can disagree with the choice.)
    `problem` is `None` on success. Otherwise it is a sentence naming what could
    not be answered, and the instruction list is `None`: a disassembler that did
    not run must never read as "no floating-point instructions found".
    """
    rustc_exe, rustc_source = rustc_program()
    libdir, problem = tool_stdout(rustc_exe, ["--print", "target-libdir"])
    if problem is not None:
        return None, f"{rustc_source}: {problem}"
    libdir = libdir.strip()
    if not libdir:
        return None, f"{rustc_source}: `--print target-libdir` printed an empty path"
    tool = os.path.join(os.path.dirname(libdir), "bin", "llvm-objdump")
    disassembly, problem = tool_stdout(tool, ["-d", elf])
    if problem is not None:
        return None, f"the `llvm-objdump` from {rustc_source}: {problem}"
    return [line.strip() for line in disassembly.splitlines()
            if FP_SIMD_RE.search(line)], None


def build(scenario, no_build):
    """Build the image for one scenario; return its path or None on failure.

    `CARGO_TARGET_DIR` is set to the scenario's own directory unconditionally, so
    the image this script then verifies is always the image this build wrote, no
    matter what the caller exported.
    """
    elf = scenario.elf_path()
    if no_build:
        return elf
    features = ["x86-boot", *scenario.features]
    argv = [
        "cargo", "build", "--release", "--locked", "--offline",
        "--target", TARGET_TRIPLE, "-p", "kernel", "--bin", "x86-boot",
        "--features", ",".join(features),
    ]
    env = dict(os.environ)
    # Isolated build directory, never conditional: the probe image must not
    # replace the normal one at `target/<triple>/release/x86-boot`, and an
    # inherited CARGO_TARGET_DIR must not decide where the image lands either.
    env["CARGO_TARGET_DIR"] = scenario.target_dir
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    if completed.returncode != 0:
        print(completed.stdout)
        print(f"x86_smoke: build failed for scenario {scenario.name!r}", file=sys.stderr)
        return None
    return elf


def report(scenario, status, data, log_path, elf, qemu_stderr=b""):
    print(f"  serial log: {log_path}")
    print(f"  image sha256: {sha256(elf)}")
    print(f"  expected: lines={list(scenario.expected)} qemu_exit_status={scenario.status}")
    print(f"  serial lines: {decode_lines(data)!r}")
    if status != "ok" and qemu_stderr.strip():
        # A launch refusal (bad accelerator, CPU model or option) shows up here
        # and nowhere else, so report QEMU's own words instead of guessing.
        print(f"  qemu stderr: {qemu_stderr.decode('utf-8', 'replace').strip()}",
              file=sys.stderr)
    if status == "ok":
        print(f"  scenario {scenario.name}: OK (exact records in order, clean exit)")
    elif status == "timeout":
        print(f"  scenario {scenario.name}: TIMEOUT", file=sys.stderr)
    else:
        print(f"  scenario {scenario.name}: FAILED ({status})", file=sys.stderr)


def release_only_packages():
    """Workspace package names that declare themselves `release-only`.

    Reads `[package.metadata.keruba] release-only = true` from every workspace
    package through `cargo metadata --no-deps`, so the exclusion below follows
    the crates' own manifests: no list in this script can go stale, and a crate
    that adds the declaration is excluded from the first build that sees it.
    Returns `(names, problem)`; `problem` describes why the derivation could not
    run, and `names` is then empty rather than guessed.
    """
    argv = ["cargo", "metadata", "--no-deps", "--format-version", "1",
            "--locked", "--offline"]
    try:
        completed = subprocess.run(argv, cwd=REPO, stdout=subprocess.PIPE,
                                   stderr=subprocess.PIPE, text=True, check=False)
    except OSError as error:
        return [], f"cannot run it ({error})"
    if completed.returncode != 0:
        # The first line of cargo's diagnostic is the one that names the broken
        # manifest and the reason (`error: key with no value, expected `=`'); what
        # follows is the "while parsing ..." trail.
        detail = [line.strip() for line in (completed.stderr or completed.stdout).splitlines()
                  if line.strip()]
        return [], (f"it failed with status {completed.returncode}: "
                    f"{detail[0] if detail else 'no output'}")
    try:
        document = json.loads(completed.stdout)
    except json.JSONDecodeError as error:
        return [], f"it did not print JSON ({error})"
    names = []
    for package in document.get("packages") or []:
        keruba = (package.get("metadata") or {}).get("keruba")
        if not isinstance(keruba, dict):
            continue
        declared = {key: value for key, value in keruba.items()
                    if key.replace("_", "-").lower() == RELEASE_ONLY_KEY}
        if not declared:
            continue
        if any(value is not True for value in declared.values()):
            # A string like "true" reads as a declaration to a human and as
            # nothing to this check, so say so instead of quietly skipping it.
            return [], (f"package {package.get('name')!r} sets "
                        f"metadata.keruba.{RELEASE_ONLY_KEY} to "
                        f"{next(iter(declared.values()))!r}; it must be `true`")
        names.append(package["name"])
    return sorted(names), None


def check_workspace_build():
    """Do the default-target workspace builds still succeed with the x86 slice?

    The slice adds a workspace member and a `kernel` bin, neither of which any
    AArch64 check builds, so it can break the M1 workspace build without the
    QEMU runs saying anything. Returns the failing command lines.

    Three builds, because some workspace images cannot exist unoptimized: a crate
    whose linker script pins exact LOAD addresses and sizes declares that in its
    own manifest (`[package.metadata.keruba] release-only = true`), a dev-profile
    link overflows those budgets, and no script builds such an image that way.
    The names come from `cargo metadata`, so the dev-profile all-features build
    excludes exactly the crates that declare themselves and there is nothing here
    to keep in step when one lands: the declaration travels with the crate's own
    commit, which has to carry it - a crate that arrives without one fails this
    build against its own region budgets, loudly, until it does. The release build
    covers every bin, so a broken layout still fails this check. The plain
    dev-profile build is the one a developer runs from the repository root and is
    unchanged.
    """
    release_only, problem = release_only_packages()
    if problem is not None:
        # Guessing the names would recreate the stale-list failure this replaces,
        # so report the derivation itself as the workspace defect.
        return [f"cargo metadata --no-deps --format-version 1 --locked --offline: {problem}"]
    listed = ", ".join(release_only) if release_only else "none"
    print(f"release-only crates (declared in package metadata): {listed}")
    env = dict(os.environ, CARGO_TARGET_DIR=WORKSPACE_CHECK_DIR)
    failures = []
    exclude = [argument for package in release_only
               for argument in ("--exclude", package)]
    builds = (
        ([], "dev profile, libraries (no feature selects an image)"),
        (["--all-features", *exclude],
         "dev profile, every bin that links unoptimized"
         + (f" ({listed} excluded)" if release_only else "")),
        (["--all-features", "--release"],
         "release profile, every bin"
         + (f" ({listed} included)" if release_only else "")),
    )
    for extra, reason in builds:
        argv = ["cargo", "build", "--workspace", "--target", AARCH64_TRIPLE,
                *extra, "--locked", "--offline"]
        print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
        print(f"    ({reason})")
        completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT, text=True)
        if completed.returncode != 0:
            print(completed.stdout)
            failures.append(" ".join(argv))
    return failures


def run_scenario(scenario, qemu, args, run_dir):
    elf = build(scenario, args.no_build)
    if elf is None:
        return EXIT_FAIL
    if not os.path.exists(elf):
        print(f"x86_smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    errors = verify_elf(elf) + verify_probe_marker(elf, scenario.expect_probe)
    if errors:
        for error in errors:
            print(f"x86_smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL

    fp_simd, problem = fp_simd_instructions(elf)
    if problem is not None:
        return env_problem(f"cannot disassemble the image: {problem}")
    if fp_simd:
        for line in fp_simd[:8]:
            print(f"x86_smoke: codegen check: {line}", file=sys.stderr)
        print("x86_smoke: codegen check: image contains floating-point/SIMD "
              "instructions, but the probe never initialises that state",
              file=sys.stderr)
        return EXIT_FAIL
    print("  codegen: no floating-point/SIMD instructions in the image")

    log_path = os.path.join(run_dir, f"{scenario.name}.serial.log")
    err_path = os.path.join(run_dir, f"{scenario.name}.qemu.stderr")
    open(log_path, "wb").close()

    argv = qemu_argv(qemu, elf, f"file:{log_path}")
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}  (timeout {args.timeout}s)")
    with open(err_path, "wb") as stderr_file:
        try:
            process = subprocess.Popen(argv, cwd=REPO, stdin=subprocess.DEVNULL,
                                       stdout=subprocess.DEVNULL,
                                       stderr=stderr_file, start_new_session=True)
        except OSError as error:
            return env_problem(f"cannot start QEMU: {error}")
        try:
            kind, exit_code = wait_for_exit(process, args.timeout)
        finally:
            terminate(process)

    # One read, after QEMU has stopped (or been killed): the guest has written
    # everything it ever will, so a read/poll race cannot lose its last line, and
    # the verdict and the reported lines come from the same bytes.
    data = read_bytes(log_path)
    status = judge(scenario, kind, exit_code, data)
    report(scenario, status, data, log_path, elf, read_bytes(err_path))
    if status == "ok":
        return EXIT_OK
    if status == "timeout":
        return EXIT_TIMEOUT
    return EXIT_FAIL


def run_interactive(qemu, args):
    elf = build(SCENARIOS[0], args.no_build)
    if elf is None:
        return EXIT_FAIL
    argv = qemu_argv(qemu, elf, serial=None, interactive=True)
    print(f"$ {' '.join(shlex.quote(a) for a in argv)}")
    print("(QEMU: Ctrl-A then X to quit)")
    return subprocess.call(argv, cwd=REPO)


def machine_available(qemu):
    """Does this QEMU implement the pinned (versioned) machine type?"""
    listed = subprocess.run([qemu, "-M", "help"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True,
                            check=False).stdout
    return any(line.split()[:1] == [MACHINE] for line in listed.splitlines() if line.strip())


def exit_device_available(qemu):
    """Does this QEMU provide the `isa-debug-exit` test device?"""
    listed = subprocess.run([qemu, "-device", "help"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True,
                            check=False).stdout
    return "isa-debug-exit" in listed


def toolchain_problem(message):
    print(f"x86_smoke: toolchain problem: {message}", file=sys.stderr)
    return EXIT_TOOLCHAIN


# Environment variables that decide which compiler cargo runs. The first two name
# an executable, so the pin check probes it; the wrappers choose or wrap the
# compiler on their own, so a set wrapper is refused rather than trusted - see
# `unpinned_toolchain`. `CARGO_BUILD_RUSTC*` are cargo's config-file settings
# spelled as environment variables.
RUSTC_SELECTOR_VARIABLES = ("RUSTC", "CARGO_BUILD_RUSTC")
RUSTC_WRAPPER_VARIABLES = ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER",
                           "CARGO_BUILD_RUSTC_WRAPPER")


def version_line(text, tool):
    """The `<tool> <version> ...` line of `text`, or None.

    Only a line whose first word is the tool's own name counts as the answer.
    rustup prints its own progress (`info: syncing channel updates for ...`) while
    it installs a channel, and a first run on a fresh clone would otherwise be
    refused with that notice quoted as the compiler's version. Every other line
    is noise: it is reported as the reason a version could not be read, never
    used as one. Scanning all of the text, not just its first line, also covers a
    notice that ends up on stdout.
    """
    for line in text.splitlines():
        fields = line.split()
        if fields and fields[0] == tool:
            return line.strip()
    return None


def rustc_program():
    """The `rustc` the builds will run, and where that choice came from.

    Cargo prefers `RUSTC` (or its config spelling `CARGO_BUILD_RUSTC`) over
    `rustc` on PATH, so a guard that probes PATH alone can be satisfied while
    cargo compiles with something else. The first set variable wins, as it does
    for cargo; the returned source string names it in every message.
    """
    for name in RUSTC_SELECTOR_VARIABLES:
        value = (os.environ.get(name) or "").strip()
        if value:
            return value, f"`{name}` ({value})"
    return "rustc", "`rustc` on PATH"


def pinned_channel():
    """The `channel` string from the root `rust-toolchain.toml`, or None.

    Read with a regular expression rather than a TOML parser: the pinned
    interpreter is Python 3.9, which has no `tomllib`, and the file is ours with a
    single-line `channel = "..."`.
    """
    try:
        with open(TOOLCHAIN_FILE, encoding="utf-8") as handle:
            text = handle.read()
    except OSError:
        return None
    match = re.search(r'^\s*channel\s*=\s*"([^"]*)"\s*$', text, re.MULTILINE)
    return match.group(1) if match else None


def unpinned_toolchain():
    """Report a toolchain that does not match the repository's pin.

    The scripts run bare `cargo` and `rustc`, which on a rustup install are shims
    that honour `rust-toolchain.toml`, and those shims resolve that file from the
    process working directory - so every probe runs with `REPO` as its cwd and
    compares against the same file this function reads. A toolchain installed
    earlier on PATH bypasses the shims silently, and every image would then be
    built by a compiler this contract does not name with nothing in the evidence
    showing it. So compare what the commands report with the pinned channel and
    refuse to run otherwise.
    `RUSTC` and `CARGO_BUILD_RUSTC` are honoured rather than ignored: the
    executable one of them names is probed, because that is what cargo would run.
    A set `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or
    `CARGO_BUILD_RUSTC_WRAPPER` is refused instead: a wrapper chooses or wraps the
    compiler itself and its own `--version` says nothing about the compiler
    behind it, so there is no way here to confirm the pin - the honest answer is
    to decline, not to pass on trust.
    This reads reported versions only; it cannot prove which binary answered
    beyond what it says, it does not try to fix PATH, and it cannot see a
    `build.rustc` or `build.rustc-wrapper` set in a Cargo config file.
    """
    pinned = pinned_channel()
    if not pinned:
        return (f"cannot read `channel` from "
                f"{os.path.relpath(TOOLCHAIN_FILE, REPO)}; refusing to build with a "
                "toolchain this repository does not pin")
    problems = []
    for name in RUSTC_WRAPPER_VARIABLES:
        value = (os.environ.get(name) or "").strip()
        if value:
            problems.append(
                f"`{name}` is set to {value!r}: a compiler wrapper chooses the "
                f"compiler itself, so the pinned {pinned} cannot be confirmed - "
                "unset it")
    rustc_exe, rustc_source = rustc_program()
    for tool, exe, source in (("rustc", rustc_exe, rustc_source),
                              ("cargo", "cargo", "`cargo` on PATH")):
        try:
            # `cwd=REPO` because a rustup shim resolves `rust-toolchain.toml` from
            # the process working directory: asked from anywhere else it answers
            # for another toolchain and this check would refuse a pinned one.
            # stderr is kept apart from the version stream: rustup announces its
            # own work there, and that is noise, not the answer.
            completed = subprocess.run([exe, "--version"], cwd=REPO,
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                       text=True, check=False)
        except OSError as error:
            problems.append(f"{source}: `{exe} --version` cannot run ({error}); "
                            f"expected {pinned}")
            continue
        line = version_line(completed.stdout, tool)
        fields = line.split() if line else []
        if not line:
            printed = [text.strip() for text in completed.stdout.splitlines()
                       if text.strip()]
            complained = [text.strip() for text in completed.stderr.splitlines()
                          if text.strip()]
            # stderr is quoted as the reason, never as the version.
            noise = f"; its stderr said {complained[0]!r}" if complained else ""
            problems.append(f"{source}: `{exe} --version` printed no `{tool} <version>` "
                            f"line on stdout ({printed[0] if printed else 'nothing'!r})"
                            f"{noise}; expected {pinned}")
        elif len(fields) < 2:
            problems.append(f"{source}: `{exe} --version` printed {line!r}; expected a "
                            f"version for {pinned}")
        elif fields[1] != pinned:
            problems.append(f"{source} reports {fields[1]}, but this repository pins "
                            f"{pinned} ({os.path.relpath(TOOLCHAIN_FILE, REPO)})")
    return "; ".join(problems) if problems else None


def target_installed():
    """Report a missing `x86_64-unknown-none` target for the compiler that builds.

    That target is deliberately *not* in the repository's `rust-toolchain.toml`
    target list, so a fresh AArch64 checkout does not download it for a slice it
    never builds. Checking here turns a missing target into an actionable
    environment problem instead of a "can't find crate for `core`" build error.
    The sysroot is asked of the compiler `rustc_program` selects - the one the
    pin check verified and cargo will run - not of `rustc` on PATH, and that
    call's stderr is kept out of the answer, so a rustup notice cannot turn into
    a bogus sysroot and a wrong "missing target" verdict.
    """
    rustc_exe, rustc_source = rustc_program()
    sysroot, problem = tool_stdout(rustc_exe, ["--print", "sysroot"])
    if problem is not None:
        return f"cannot ask {rustc_source} for its sysroot: {problem}"
    sysroot = sysroot.strip()
    if not sysroot:
        return (f"cannot ask {rustc_source} for its sysroot: `--print sysroot` "
                "printed an empty path")
    if os.path.isdir(os.path.join(sysroot, "lib", "rustlib", TARGET_TRIPLE)):
        return None
    return (f"the toolchain {rustc_source} has no {TARGET_TRIPLE} target; add it "
            f"explicitly with `rustup target add {TARGET_TRIPLE}` (in this "
            "repository that resolves to the pinned 1.100.1 toolchain; see "
            "docs/x86-boot-contract.md section 9)")


def main(argv):
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(line_buffering=True)
    parser = Parser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", help="QEMU executable (default: PATH or $QEMU)")
    parser.add_argument("--timeout", type=float, default=20.0,
                        help="seconds to wait for the expected line and exit (default 20)")
    parser.add_argument("--no-build", action="store_true",
                        help="reuse the existing image instead of building")
    parser.add_argument("--log-dir", default=os.path.join("target", "x86-smoke"),
                        help="where serial logs are written (default target/x86-smoke)")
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
    if not os.path.isabs(args.log_dir):
        args.log_dir = os.path.join(REPO, args.log_dir)
    selected = [s for s in SCENARIOS if not args.scenario or s.name in args.scenario]

    qemu = find_qemu(args.qemu)
    if not machine_available(qemu):
        raise SystemExit(env_problem(
            f"this QEMU does not implement the pinned machine type \"{MACHINE}\""))
    if not exit_device_available(qemu):
        raise SystemExit(env_problem(
            "this QEMU does not provide the isa-debug-exit device the probe "
            "uses to stop the machine"))
    unpinned = unpinned_toolchain()
    if unpinned is not None:
        raise SystemExit(toolchain_problem(unpinned))
    missing_target = target_installed()
    if missing_target is not None:
        raise SystemExit(env_problem(missing_target))
    version = subprocess.run([qemu, "--version"], stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True,
                             check=False).stdout.splitlines()
    print(f"qemu: {qemu}")
    print(f"      {version[0] if version else 'unknown version'}")
    rustc_exe, rustc_source = rustc_program()
    rustc_version, problem = tool_stdout(rustc_exe, ["--version"])
    rustc_line = version_line(rustc_version or "", "rustc")
    print(f"rustc: {rustc_line or problem or 'no `rustc <version>` line on stdout'}")
    if rustc_exe != "rustc":
        print(f"       from {rustc_source}")
    print(f"machine: -M {MACHINE} -accel {ACCEL} -cpu {CPU} -smp {SMP} -m {RAM_MIB}")

    if args.run:
        return run_interactive(qemu, args)

    failures = check_workspace_build()
    if failures:
        # Not attributed to the x86 slice on purpose: this check is how the whole
        # workspace is built on an AArch64 host, so a failure here is a workspace
        # defect first, wherever it came from.
        print(f"x86_smoke: a default-target ({AARCH64_TRIPLE}) workspace build "
              "failed:", file=sys.stderr)
        for command in failures:
            print(f"  {command}", file=sys.stderr)
        return EXIT_FAIL
    print(f"workspace: {AARCH64_TRIPLE} builds OK (dev libraries, dev bins, and "
          "every bin in release)")

    os.makedirs(args.log_dir, exist_ok=True)
    run_dir = tempfile.mkdtemp(prefix="run-", dir=args.log_dir)
    print(f"run directory: {run_dir}")

    exit_code = EXIT_OK
    for scenario in selected:
        print(f"scenario: {scenario.name}")
        # worst case wins: environment (3) > timeout (2) > failure (1) > ok (0),
        # and the summary below names it rather than calling every non-zero
        # outcome a scenario failure.
        exit_code = max(exit_code, run_scenario(scenario, qemu, args, run_dir))
    if exit_code == EXIT_OK:
        print("x86_smoke: PASS")
    elif exit_code == EXIT_TIMEOUT:
        print("x86_smoke: FAIL (timeout)")
    elif exit_code == EXIT_ENV:
        print("x86_smoke: FAIL (environment problem)")
    else:
        print("x86_smoke: FAIL")
    return exit_code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
