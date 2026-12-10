#!/usr/bin/env python3
"""Keruba M2 entry smoke test.

Boots the entry-probe image on the pinned GICv3 machine, watches the serial
log for exact lines in order, and always tears the emulator down again.

What this proves and what it does not
-------------------------------------
It proves that, on this machine and CPU, the composed image installs a
checked vector table, returns from one planned `svc #0` with its registers and
PSTATE intact, acknowledges one timer IRQ (INTID 30) whose source is verified
at the timer, tears the source and controller down with readback, and stops
instead of resuming on an unexpected `brk` or on `svc #0` from an unplanned
site. It does not prove anything about scheduling, userspace, isolation,
silicon, or verification; `docs/m2-entry-contract.md` is the normative text.

The M1 image keeps its own `scripts/smoke.py` and `gic-version=2` machine.
Entry builds use their own Cargo target directory per scenario
(`target/entry-smoke/build/<scenario>`), so they never overwrite the M1 image
at `target/<triple>/release/kernel` or another entry scenario's image. Each
image is also checked for its build marker before boot.

Toolchain
---------
The compiler whose target libdir locates the `llvm-objdump` used for the codegen
check is the one cargo would run - `RUSTC` or `CARGO_BUILD_RUSTC` when either is
set, otherwise `rustc` on PATH - so a compiler override cannot build the image
and leave a different compiler's tools checking it (`scripts/rust_tools.py`).
This script does not check that compiler against `rust-toolchain.toml`;
`scripts/x86_smoke.py` is the smoke that carries the pin guard, and nothing
here names a compiler version as evidence. A set `RUSTC_WRAPPER`,
`RUSTC_WORKSPACE_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` is refused as an
environment problem (exit 3): it chooses or wraps the compiler, so the compiler
whose disassembler checks the image cannot be identified.

Exit codes
----------
  0  every scenario produced its exact lines
  1  a scenario failed (wrong, missing or forbidden line, unfinished final
     line, build failure)
  2  a scenario timed out waiting for its lines
  3  the environment is unusable (no QEMU, pinned machine unavailable, a
     compiler wrapper leaves the compiler unidentifiable, or the compiler's
     disassembler cannot run)
  4  this script was called wrongly
"""

from __future__ import annotations

import argparse
import math
import os
import re
import shlex
import subprocess
import sys
import time

import rust_tools
import smoke

REPO = smoke.REPO

# --- Pinned entry profile (must match docs/m2-entry-contract.md) ------------
MACHINE = "virt-10.0,gic-version=3,virtualization=off,secure=off"
CPU = "cortex-a72"
SMP = "1"
RAM_MIB = "128"

# Where a Cargo target directory keeps the image on this triple. Kept local:
# `smoke.py`'s own path constants are M1's and have changed with its hardening.
TARGET_TRIPLE = "aarch64-unknown-none-softfloat"
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", "kernel")
# Markers in each image's .rodata, checked before boot so one scenario cannot
# pass using another build's binary. `M2 entry: probe complete` is present in
# every entry image; the fault builds carry their own extra marker.
M1_PANIC_PROBE_MARKER = b"M1 panic-path probe"
ENTRY_IMAGE_MARKER = b"M2 entry: probe complete"
FAULT_BUILD_MARKER = b"M2 entry-fault probe"
WRONG_SITE_BUILD_MARKER = b"M2 entry-wrong-site probe"

# Atomic read-modify-write lowers to an exclusive-monitor retry loop on
# AArch64. The handler uses load/check/store publication instead, so the image
# must not contain any of these instructions at all.
EXCLUSIVE_RE = re.compile(
    r"\b(?:ldaxr|ldaxrb|ldaxrh|stlxr|stlxrb|stlxrh|ldxr|ldxrb|ldxrh|"
    r"stxr|stxrb|stxrh|ldxp|ldaxp|stxp|stlxp)\b")

PANIC_BANNER = "\u00a1AY KERUBA!"

ENTRY_LINES = (
    "M2 entry: vectors installed",
    "M2 entry: svc returned, ec=0x15 imm=0 elr_matches=yes "
    "regs_preserved=yes spsr_ok=yes resumed=yes",
    "M2 entry: timer irq acknowledged, intid=30 source_istatus=yes eoi=yes",
    "M2 entry: timer teardown complete, timer_masked=yes ppi_disabled=yes "
    "ppi_pending=no ppi_active=no group_disabled=yes "
    "distributor_group_disabled=yes redistributor_asleep=yes irq_masked=yes",
    "M2 entry: probe complete",
)
FAULT_LINE = (PANIC_BANNER
              + " kernel panic: M2 entry: unexpected synchronous exception"
              + " ec=0x3c imm=0x0")
WRONG_SITE_LINE = (PANIC_BANNER
                   + " kernel panic: M2 entry: svc from an unauthenticated"
                   + " site or state")

# Lines that must never appear. The first two are the panic paths a handler
# that wrongly resumed, or a misrouted vector, would produce; the banner itself
# is only acceptable when it is a required line of the running scenario.
FORBIDDEN_PREFIXES = (
    "M2 entry: unexpected synchronous exception returned to continuation",
    "M2 entry: unauthenticated svc returned to continuation",
    "M2 entry: unexpected exception kind=",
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

    def __init__(self, name, features, expected, marker=None):
        self.name = name
        self.features = tuple(features)
        self.expected = tuple(expected)
        self.marker = marker

    def target_dir(self):
        # Per-scenario Cargo target directory. An entry build must never
        # overwrite the M1 image at `target/<triple>/release/kernel`, nor
        # another entry scenario's image.
        return os.path.join(REPO, "target", "entry-smoke", "build", self.name)

    def elf_path(self):
        return os.path.join(self.target_dir(), BUILD_TRIPLE_DIR)


SCENARIOS = (
    Scenario("entry", ("entry-probe",), ENTRY_LINES),
    Scenario("entry-fault", ("entry-fault-probe",), ENTRY_LINES + (FAULT_LINE,),
             marker=FAULT_BUILD_MARKER),
    Scenario("entry-wrong-site", ("entry-wrong-site-probe",),
             ENTRY_LINES + (WRONG_SITE_LINE,), marker=WRONG_SITE_BUILD_MARKER),
)


def env_problem(message):
    print(f"entry-smoke: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


def qemu_argv(qemu, elf, serial, interactive=False):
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


def exclusive_instructions(elf):
    """Return `(lines, problem)`: the exclusive-monitor instructions in `elf`.

    The disassembler is the `llvm-objdump` installed beside the compiler cargo
    would run - `RUSTC` or `CARGO_BUILD_RUSTC` when either is set, otherwise
    `rustc` on PATH - selected by `scripts/rust_tools.py`, not whatever `rustc`
    happens to be first on PATH. This script does not check that compiler against
    `rust-toolchain.toml`; `scripts/x86_smoke.py` is the smoke with the pin
    guard. A disassembler that could not answer returns the reason instead of an
    empty instruction list, so a failed check never reads as a clean image.
    """
    try:
        disassembly = rust_tools.llvm_tool_output("llvm-objdump", ["-d", elf])
    except rust_tools.ToolProblem as problem:
        return None, str(problem)
    return [line.strip() for line in disassembly.splitlines()
            if EXCLUSIVE_RE.search(line)], None


def build(scenario, no_build):
    """Build the image for one scenario; return its path or None on failure."""
    elf = scenario.elf_path()
    if no_build:
        return elf
    argv = ["cargo", "build", "--release", "--locked", "--offline", "-p", "kernel"]
    argv += ["--features", ",".join(scenario.features)]
    env = dict(os.environ)
    # The scenario's own target directory, not the M1 default `target/`.
    env["CARGO_TARGET_DIR"] = scenario.target_dir()
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    if completed.returncode != 0:
        print(completed.stdout)
        print(f"entry-smoke: build failed for scenario {scenario.name!r}",
              file=sys.stderr)
        return None
    return elf


def verify_image(path, scenario):
    """Static ELF checks plus build-marker provenance for one scenario."""
    errors = list(smoke.verify_elf(path))
    with open(path, "rb") as handle:
        image = handle.read()
    if M1_PANIC_PROBE_MARKER in image:
        errors.append(f"{path}: contains {M1_PANIC_PROBE_MARKER!r}, so it is an "
                      "M1 panic-probe image, not an entry image")
    if ENTRY_IMAGE_MARKER not in image:
        errors.append(f"{path}: lacks {ENTRY_IMAGE_MARKER!r}, so it is not an "
                      "entry-probe image")
    for other in SCENARIOS:
        if other.name != scenario.name and other.marker and other.marker in image:
            errors.append(f"{path}: contains {other.marker!r}, so it is the "
                          f"{other.name!r} build")
    if scenario.marker and scenario.marker not in image:
        errors.append(f"{path}: lacks {scenario.marker!r}, so it is not the "
                      f"{scenario.name!r} build")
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
        if line.startswith(PANIC_BANNER):
            bad.append(line)
        elif any(line.startswith(prefix) for prefix in FORBIDDEN_PREFIXES):
            bad.append(line)
    return bad


def serial_text(path):
    """Raw serial log text, or "" before QEMU has created or written the file."""
    try:
        with open(path, "rb") as handle:
            return handle.read().decode("utf-8", "replace")
    except FileNotFoundError:
        return ""


def finished_lines(text):
    """Lines that end in a newline, in order.

    QEMU appends the serial log a byte at a time, so a poll can land in the
    middle of a line. A fragment with no terminating newline is not a line yet:
    it is neither evidence for nor against anything until the guest finishes
    writing it. Judging fragments is wrong in a way this harness used to hit:
    the panic banner is long, so a poll that caught a partial banner reported it
    as a forbidden banner line, failed a healthy run, and then killed QEMU
    mid-line. Only a *complete* forbidden line fails a run at once.
    """
    return text.split("\n")[:-1]


def unfinished_tail(text):
    """Bytes after the final newline, or "" when the log ends on a boundary."""
    return text.split("\n")[-1]


def judge_stopped(text, expected, exit_code):
    """Judge the final log of a guest that has stopped writing.

    A log that does not end on a newline lost bytes at shutdown, so it is
    reported as such rather than as a forbidden line or a clean run; these
    release builds otherwise end every line they print with `\\n`.
    """
    lines = finished_lines(text)
    bad = forbidden(lines, expected)
    if bad:
        return "forbidden", lines, bad
    tail = unfinished_tail(text)
    if tail:
        return "ended mid-line", lines + [tail], []
    if exit_code != 0:
        return f"exited ({exit_code})", lines, []
    if not ordered_complete(lines, expected):
        return "missing lines", lines, []
    return "ok", lines, []


def wait_for_scenario(process, log_path, expected, timeout_s):
    """Poll the serial log until the ordered lines appear, QEMU dies, or timeout.

    While QEMU runs, only newline-terminated lines are judged (see
    `finished_lines`); a complete forbidden line still fails the run at once.
    """
    deadline = time.monotonic() + timeout_s
    while True:
        text = serial_text(log_path)
        lines = finished_lines(text)
        bad = forbidden(lines, expected)
        if bad:
            return "forbidden", lines, bad
        if ordered_complete(lines, expected):
            return "ok", lines, []
        exit_code = process.poll()
        if exit_code is not None:
            return judge_stopped(serial_text(log_path), expected, exit_code)
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return "timeout", serial_text(log_path).split("\n"), []
        # Never sleep past the deadline: a short --timeout must mean what it says.
        time.sleep(min(0.02, remaining))


def settle(process, log_path, expected, seconds):
    """Require clean guest stop and inspect the final log before cleanup."""
    try:
        exit_code = process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        return ("did not stop after the expected lines",
                finished_lines(serial_text(log_path)), [])
    return judge_stopped(serial_text(log_path), expected, exit_code)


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
        print(f"entry-smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    errors = verify_image(elf, scenario)
    if errors:
        for error in errors:
            print(f"entry-smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL

    exclusive, problem = exclusive_instructions(elf)
    if problem is not None:
        return env_problem(
            f"cannot disassemble using the compiler's LLVM tools: {problem}")
    if exclusive:
        for line in exclusive[:8]:
            print(f"entry-smoke: codegen check: {line}", file=sys.stderr)
        print("entry-smoke: codegen check: image contains atomic RMW/exclusive "
              "instructions; handler publication must use load/store",
              file=sys.stderr)
        return EXIT_FAIL
    else:
        print("  codegen: no exclusive-monitor instructions in the image")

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
    if status == "ended mid-line":
        print(f"  scenario {scenario.name}: FAILED (the serial log ends in the "
              f"unfinished line {lines[-1]!r})", file=sys.stderr)
        return EXIT_FAIL
    if status == "missing lines":
        print(f"  scenario {scenario.name}: FAILED (the guest stopped without "
              "every expected line)", file=sys.stderr)
        return EXIT_FAIL
    print(f"  scenario {scenario.name}: FAILED (qemu {status})", file=sys.stderr)
    return EXIT_FAIL


def run_interactive(qemu, args):
    elf = build(SCENARIOS[0], args.no_build)
    if elf is None:
        return EXIT_FAIL
    argv = qemu_argv(qemu, elf, serial=None, interactive=True)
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
                        help="seconds to allow guest shutdown after serial evidence (default 0.5)")
    parser.add_argument("--no-build", action="store_true",
                        help="reuse the existing image instead of building")
    parser.add_argument("--log-dir", default=os.path.join("target", "entry-smoke"),
                        help="where serial logs are written (default target/entry-smoke)")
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
    version = subprocess.run([qemu, "--version"], stdout=subprocess.PIPE,
                             stderr=subprocess.STDOUT, text=True,
                             check=False).stdout.splitlines()
    print(f"qemu: {qemu}")
    print(f"      {version[0] if version else 'unknown version'}")
    wrapped = rust_tools.wrapper_problem()
    if wrapped is not None:
        raise SystemExit(env_problem(wrapped))
    rustc_line, rustc_source = rust_tools.compiler_version()
    print(f"rustc: {rustc_line}")
    if rustc_source is not None:
        print(f"       from {rustc_source}")
    print(f"machine: -M {MACHINE} -accel tcg,thread=single -cpu {CPU} -smp {SMP} -m {RAM_MIB}")

    if args.run:
        return run_interactive(qemu, args)

    selected = [s for s in SCENARIOS if not args.scenario or s.name in args.scenario]
    exit_code = EXIT_OK
    for scenario in selected:
        print(f"scenario: {scenario.name}")
        # worst case wins: timeout (2) > failure (1) > ok (0)
        exit_code = max(exit_code, run_scenario(scenario, qemu, args))
    if exit_code == EXIT_OK:
        print("entry-smoke: PASS")
    elif exit_code == EXIT_TIMEOUT:
        print("entry-smoke: FAIL (timeout)")
    else:
        print("entry-smoke: FAIL")
    return exit_code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
