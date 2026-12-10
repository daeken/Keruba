#!/usr/bin/env python3
"""Keruba M1 smoke test.

Boots the image on the pinned QEMU machine, watches the serial log for exact
lines, and always tears the emulator down again.

What this proves and what it does not
-------------------------------------
It proves that, on this machine and CPU, the image reaches the composition
entry point, prints exactly `Hello from Keruba`, and (in the panic scenario)
prints exactly the panic banner. It does not prove anything about userspace,
scheduling, memory protection or security: M1 has none of those.

The compiler whose version this script prints is the one cargo would run -
`RUSTC` or `CARGO_BUILD_RUSTC` when either is set, otherwise `rustc` on PATH,
selected by `scripts/rust_tools.py` - and only a `<tool> <version>` stdout line
counts, so a rustup notice on stderr cannot be printed as the version. This
script does not check that compiler against `rust-toolchain.toml` (that guard is
`scripts/x86_smoke.py`'s) and derives no disassembler at all. A set
`RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER` or `CARGO_BUILD_RUSTC_WRAPPER` is
refused as an environment problem: a wrapper chooses or wraps the compiler, so
the version printed could not be attributed to one.

Exit codes
----------
  0  every scenario produced its exact line
  1  a scenario failed (wrong or missing line, build failure, bad image)
  2  a scenario timed out waiting for its line
  3  the environment is unusable (no QEMU, the pinned machine type is not
     implemented by this QEMU, or a compiler wrapper leaves the compiler
     unidentifiable)
  4  this script was called wrongly

Banner detection never assumes the process stays alive: QEMU may exit on its
own (PSCI SYSTEM_OFF) or be killed by this script, and both count as success as
long as the exact line appeared first.

Build isolation
---------------
Each scenario has its own Cargo target directory (`target/` for the normal image,
`target/panic-probe/` for the probe), so a probe build never overwrites the image
that `scripts/build.sh` reports. Each image is also checked for the probe marker,
so a probe binary can never be accepted as normal-boot evidence or vice versa.
"""

from __future__ import annotations

import argparse
import hashlib
import math
import os
import shlex
import shutil
import signal
import struct
import subprocess
import sys
import time

import rust_tools

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# --- Pinned boot contract (must match docs/boot-contract.md) ----------------
TARGET_TRIPLE = "aarch64-unknown-none-softfloat"
# Where a Cargo target directory keeps the image on this triple.
BUILD_TRIPLE_DIR = os.path.join(TARGET_TRIPLE, "release", "kernel")
# A `panic-probe` image contains this string in .rodata; a normal image must not.
PANIC_PROBE_MARKER = b"M1 panic-path probe"
# `virt-10.0` is a *versioned* machine type: QEMU 11.x still implements it
# exactly as QEMU 10.0 did, so newer emulators cannot drift M1's assumptions
# (RAM base, PL011 address, PSCI conduit, DTB placement) underneath us.
MACHINE = "virt-10.0,gic-version=2,virtualization=off,secure=off"
CPU = "cortex-a72"
SMP = "1"
RAM_MIB = "128"
RAM_BASE = 0x4000_0000
RAM_SIZE = int(RAM_MIB) * 1024 * 1024
IMAGE_BASE = 0x4008_0000

HELLO = "Hello from Keruba"
PANIC_LINE = "\u00a1AY KERUBA! kernel panic: M1 panic-path probe"

EXIT_OK, EXIT_FAIL, EXIT_TIMEOUT, EXIT_ENV = 0, 1, 2, 3
EXIT_USAGE = 4


class Parser(argparse.ArgumentParser):
    """A usage error must not be reported as the timeout exit code (2)."""

    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: error: {message}", file=sys.stderr)
        raise SystemExit(EXIT_USAGE)

ELF_HEADER = struct.Struct("<HHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
ET_EXEC, EM_AARCH64 = 2, 183
PT_LOAD, PT_DYNAMIC, PT_INTERP = 1, 2, 3


class Scenario:
    """One boot configuration, its own build directory and its exact lines.

    Each scenario owns a Cargo target directory, so a `panic-probe` build can
    never overwrite - or be mistaken for - the normal image. The normal image
    keeps the default `target/` path that `scripts/build.sh` reports; the probe
    image is built under `target/panic-probe/`.
    """

    def __init__(self, name, features, expected, target_dir=None, expect_probe=False):
        self.name = name
        self.features = tuple(features)
        self.expected = tuple(expected)
        self.target_dir = target_dir
        self.expect_probe = expect_probe

    def elf_path(self):
        base = self.target_dir or os.path.join(REPO, "target")
        return os.path.join(base, BUILD_TRIPLE_DIR)


SCENARIOS = (
    Scenario("banner", (), (HELLO,)),
    Scenario(
        "panic",
        ("panic-probe",),
        (PANIC_LINE,),
        target_dir=os.path.join(REPO, "target", "panic-probe"),
        expect_probe=True,
    ),
)


def env_problem(message):
    print(f"smoke: environment problem: {message}", file=sys.stderr)
    return EXIT_ENV


def find_qemu(explicit):
    candidate = explicit or os.environ.get("QEMU") or "qemu-system-aarch64"
    found = shutil.which(candidate)
    if not found:
        raise SystemExit(env_problem(
            f"QEMU executable not found ({candidate!r}); install QEMU or pass --qemu PATH"))
    return found


def qemu_argv(qemu, elf, serial, interactive=False):
    argv = [
        qemu,
        "-M", MACHINE,
        "-cpu", CPU,
        "-smp", SMP,
        "-m", RAM_MIB,
        "-kernel", elf,
        "-display", "none",
        "-no-reboot",
    ]
    if interactive:
        # Ctrl-A X quits the guest from the multiplexed monitor.
        argv += ["-serial", "mon:stdio"]
    else:
        argv += ["-monitor", "none", "-serial", serial]
    return argv


def verify_elf(path):
    """Check the static addresses the boot contract promises; return errors."""
    errors = []
    with open(path, "rb") as handle:
        image = handle.read()
    if image[:4] != b"\x7fELF":
        return [f"{path}: not an ELF file"]
    header = ELF_HEADER.unpack_from(image, 16)
    e_type, e_machine, e_entry = header[0], header[1], header[3]
    e_phoff, e_phentsize, e_phnum = header[4], header[8], header[9]
    if e_type != ET_EXEC:
        errors.append(f"e_type is {e_type}, expected ET_EXEC ({ET_EXEC})")
    if e_machine != EM_AARCH64:
        errors.append(f"e_machine is {e_machine}, expected EM_AARCH64 ({EM_AARCH64})")
    if e_entry != IMAGE_BASE:
        errors.append(f"entry point is {e_entry:#x}, expected {IMAGE_BASE:#x}")
    loads = []
    for index in range(e_phnum):
        fields = PROGRAM_HEADER.unpack_from(image, e_phoff + index * e_phentsize)
        p_type, p_vaddr, p_memsz = fields[0], fields[3], fields[6]
        if p_type == PT_INTERP:
            errors.append("image has a PT_INTERP program header (dynamic loader)")
        if p_type == PT_DYNAMIC:
            errors.append("image has a PT_DYNAMIC program header (dynamic linking)")
        if p_type == PT_LOAD:
            loads.append((p_vaddr, p_memsz))
    if not loads:
        errors.append("image has no PT_LOAD segments")
    else:
        first = min(vaddr for vaddr, _memsz in loads)
        if first != IMAGE_BASE:
            errors.append(f"first PT_LOAD is {first:#x}, expected {IMAGE_BASE:#x}")
        for vaddr, memsz in loads:
            if vaddr < RAM_BASE or vaddr + memsz > RAM_BASE + RAM_SIZE:
                errors.append(
                    f"PT_LOAD {vaddr:#x}+{memsz:#x} leaves RAM "
                    f"[{RAM_BASE:#x}, {RAM_BASE + RAM_SIZE:#x})")
    return errors


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build(scenario, no_build):
    """Build the image for one scenario; return its path or None on failure."""
    elf = scenario.elf_path()
    if no_build:
        return elf
    argv = ["cargo", "build", "--release", "--locked", "--offline", "-p", "kernel"]
    if scenario.features:
        argv += ["--features", ",".join(scenario.features)]
    env = dict(os.environ)
    if scenario.target_dir:
        # Isolated build directory: the probe image must not replace the normal
        # one at `target/<triple>/release/kernel`.
        env["CARGO_TARGET_DIR"] = scenario.target_dir
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}")
    completed = subprocess.run(argv, cwd=REPO, env=env, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    if completed.returncode != 0:
        print(completed.stdout)
        print(f"smoke: build failed for scenario {scenario.name!r}", file=sys.stderr)
        return None
    return elf


def verify_probe_marker(path, expect_probe):
    """A probe image must advertise the probe; a normal image must not.

    The probe binary panics on purpose, so accepting one as normal-boot
    evidence would silently weaken the banner check; and a normal image cannot
    provide panic-banner evidence. Comparing the marker in the image is the
    simplest check that the evidence came from the build it claims to come
    from.
    """
    with open(path, "rb") as handle:
        image = handle.read()
    present = PANIC_PROBE_MARKER in image
    if expect_probe and not present:
        return [f"{path}: lacks {PANIC_PROBE_MARKER!r}, so it is not a probe image"]
    if not expect_probe and present:
        return [f"{path}: contains {PANIC_PROBE_MARKER!r}, so it is a probe image "
                "and cannot serve as normal-boot evidence"]
    return []


def read_lines(path):
    """Complete lines currently in the serial log, decoded as UTF-8."""
    try:
        with open(path, "rb") as handle:
            data = handle.read()
    except FileNotFoundError:
        return []
    return data.decode("utf-8", "replace").split("\n")


def satisfied(lines, expected):
    return all(any(line == want for line in lines) for want in expected)


def wait_for_lines(process, log_path, expected, timeout_s):
    """Poll the serial log until `expected` lines appear, QEMU dies, or timeout."""
    deadline = time.monotonic() + timeout_s
    while True:
        lines = read_lines(log_path)
        if satisfied(lines, expected):
            return "ok", lines
        exit_code = process.poll()
        if exit_code is not None:
            lines = read_lines(log_path)
            if satisfied(lines, expected):
                return "ok", lines
            return f"exited ({exit_code})", lines
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return "timeout", read_lines(log_path)
        # Never sleep past the deadline: a short --timeout must mean what it says.
        time.sleep(min(0.02, remaining))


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
        print("smoke: warning: QEMU survived SIGKILL", file=sys.stderr)


def report(scenario, status, lines, log_path, elf, expected):
    print(f"  serial log: {log_path}")
    print(f"  image sha256: {sha256(elf)}")
    print(f"  expected lines: {list(expected)}")
    print(f"  serial lines: {lines!r}")
    if status == "ok":
        print(f"  scenario {scenario.name}: OK (exact line seen)")
    elif status == "timeout":
        print(f"  scenario {scenario.name}: TIMEOUT", file=sys.stderr)
    else:
        print(f"  scenario {scenario.name}: FAILED (qemu {status})", file=sys.stderr)


def run_scenario(scenario, qemu, args):
    elf = build(scenario, args.no_build)
    if elf is None:
        return EXIT_FAIL
    if not os.path.exists(elf):
        print(f"smoke: missing image {elf}", file=sys.stderr)
        return EXIT_FAIL
    errors = verify_elf(elf) + verify_probe_marker(elf, scenario.expect_probe)
    if errors:
        for error in errors:
            print(f"smoke: image check: {error}", file=sys.stderr)
        return EXIT_FAIL

    os.makedirs(args.log_dir, exist_ok=True)
    log_path = os.path.join(args.log_dir, f"{scenario.name}.serial.log")
    err_path = os.path.join(args.log_dir, f"{scenario.name}.qemu.stderr")
    open(log_path, "wb").close()

    argv = qemu_argv(qemu, elf, f"file:{log_path}")
    print(f"  $ {' '.join(shlex.quote(a) for a in argv)}  (timeout {args.timeout}s)")
    status, lines = "not started", []
    with open(err_path, "wb") as stderr_file:
        process = subprocess.Popen(argv, cwd=REPO, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.DEVNULL,
                                   stderr=stderr_file, start_new_session=True)
        try:
            status, lines = wait_for_lines(process, log_path, scenario.expected,
                                           args.timeout)
        finally:
            terminate(process)

    report(scenario, status, lines, log_path, elf, scenario.expected)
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
    """Is the pinned (versioned) machine type implemented by this QEMU?"""
    name = MACHINE.split(",")[0]
    listed = subprocess.run([qemu, "-M", "help"], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, text=True,
                            check=False).stdout
    return any(line.split()[:1] == [name] for line in listed.splitlines() if line.strip())


def main(argv):
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(line_buffering=True)
    parser = Parser(description=__doc__.splitlines()[0])
    parser.add_argument("--qemu", help="QEMU executable (default: PATH or $QEMU)")
    parser.add_argument("--timeout", type=float, default=20.0,
                        help="seconds to wait for the expected line (default 20)")
    parser.add_argument("--no-build", action="store_true",
                        help="reuse the existing image instead of building")
    parser.add_argument("--log-dir", default=os.path.join("target", "smoke"),
                        help="where serial logs are written (default target/smoke)")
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
            f"this QEMU does not implement the pinned machine type \"{MACHINE.split(',')[0]}\""))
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
    print(f"machine: -M {MACHINE} -cpu {CPU} -smp {SMP} -m {RAM_MIB}")

    if args.run:
        return run_interactive(qemu, args)

    exit_code = EXIT_OK
    for scenario in selected:
        print(f"scenario: {scenario.name}")
        # worst case wins: timeout (2) > failure (1) > ok (0)
        exit_code = max(exit_code, run_scenario(scenario, qemu, args))
    if exit_code == EXIT_OK:
        print("smoke: PASS")
    elif exit_code == EXIT_TIMEOUT:
        print("smoke: FAIL (timeout)")
    else:
        print("smoke: FAIL")
    return exit_code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))