#!/usr/bin/env python3
"""Check one Linux-side observation of the pinned Linux reference guest.

Linux reference tooling: not a Keruba result, not a paired observation and
not a compatibility claim. It builds the project-owned `m3-write-exit`
fixture and trusted initramfs collector from `compat/fixtures/`, packs a
deterministic uncompressed `newc` initramfs into a fresh scratch directory,
boots an externally built pinned AArch64 Linux v6.12.121 `Image` under the
documented QEMU 11.1.4 profile, and accepts the boot only if the serial
stream carries exactly the four expected collector frames, in order and once
each, with exactly one pinned kernel banner before them and exactly one guest
power-down after them.

A pass means the trusted collector ran the fixture as its one ordinary child,
saw exactly 11 bytes (`KERUBA M3`, NUL, LF) through a pipe on fd 1 with EOF
and no overflow, and reaped an exited code 42. QEMU's exit status is recorded
as transport only. `compat/linux-matrix.json` is left unchanged: no row becomes
`match` or `mismatch` without a paired Keruba run.

Refused: missing, duplicated, reordered or extra frames; a frame that is not
a complete LF-terminated line (one trailing CR is tolerated); any other hex
string; no pipe EOF; capture overflow; any termination other than an exited
code 42; panic, BUG, Oops, unable-to-handle or call-trace text; a kernel
banner other than one complete 6.12.121 release record before the begin
frame (a truncated prefix is not a record); a missing,
repeated, early, non-whole-line or non-final `reboot: Power down`; an
unterminated serial log; a bare carriage return inside a record (the log is
read as raw bytes, never through universal-newline translation); a
`.config` digest other than the reviewed one; a QEMU other than 11.1.4; a
host deadline; a nonzero QEMU status; a fixture that is not a static AArch64
ET_EXEC without PT_INTERP.

`--image` and `--config` are trusted external inputs. The pinned `.config`
digest identifies the reviewed recipe; it does not prove that this Image was
built from it, and the runner cannot tie the two together.

Refused collector text is exact: every line containing `KERUBA-ORACLE` must be
one of the four expected frames (an indented, re-versioned or trailing-space
frame is rejected), and the banner and power-down must be whole kernel message
lines, not substrings.

Exit codes: 0 accepted, 1 a check failed, 2 host deadline, 3 environment
unusable, 4 called wrongly (argparse errors included), 130 interrupted after
QEMU was torn down. SIGINT/SIGTERM/SIGHUP are deferred into a flag while QEMU
runs, so an interrupt during startup or teardown still tears down and reaps
the emulator group.

Host dependencies: python3, a cross compiler command (`--cc`, default
`aarch64-linux-gnu-gcc`, supplying static AArch64 glibc for the collector), a
QEMU 11.1.4 implementing `virt-10.0`, and the externally built `Image` with
its `.config`. Nothing is downloaded and the kernel is never built here. A
container compiler sees the per-run directory through the `KERUBA_WORKDIR`
environment variable and the `{workdir}` token in `--cc`; that path must be
mounted at the same absolute path inside the container (see
`compat/fixtures/README.md`).
"""

from __future__ import annotations

import argparse
import hashlib
import math
import os
import platform
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FIXTURE_SRC = os.path.join(REPO, "compat", "fixtures", "m3-write-exit.S")
COLLECTOR_SRC = os.path.join(REPO, "compat", "fixtures", "collector.c")

# Pinned reference profile (must match docs/linux-compatibility.md).
KERNEL_RELEASE = "6.12.121"
CONFIG_SHA256 = "5829d0ac95989bfdd7850b9d77cabc2f80e23b0ec710bc8f19a7c6f910c32c85"
QEMU_VERSION = "11.1.4"
MACHINE = (
    "virt-10.0,gic-version=3,msi=off,iommu=none,virtualization=off,"
    "secure=off,acpi=off,dtb-randomness=off"
)
CPU, ACCEL, SMP, RAM = "cortex-a72", "tcg,thread=single", "1", "512M"
CMDLINE = "console=ttyAMA0,115200n8 rdinit=/init panic=1"

# The fixture's exact stdout: "KERUBA M3" then a NUL and a newline.
PAYLOAD = b"KERUBA M3\x00\n"
assert len(PAYLOAD) == 11
FRAME_PREFIX = "KERUBA-ORACLE v1 "
EXPECTED_FRAMES = (
    "KERUBA-ORACLE v1 begin uid=0",
    "KERUBA-ORACLE v1 stdout len=11 eof=1 hex=%s overflow=0" % PAYLOAD.hex(),
    "KERUBA-ORACLE v1 exit kind=exited code=42",
    "KERUBA-ORACLE v1 end",
)
FORBIDDEN = tuple(re.compile(pattern, re.I) for pattern in (
    r"Kernel panic", r"Attempted to kill init", r"Unable to handle kernel",
    r"Kernel BUG", r"Internal error", r"Call trace:", r"\bOops\b",
    r"soft lockup", r"BUG:",
))
# The console prints kernel messages as "[    0.000000] <message>". The
# banner is matched in full against the pinned release record shape, so a
# truncated prefix or a quoted substring cannot stand in for a complete boot
# line; the power-down must be the whole line too.
BANNER_RE = re.compile(
    r"\[\s*\d+\.\d+\] Linux version (\S+) \(.*\) "
    r"#[0-9]+ SMP PREEMPT \S.*")
POWERDOWN_RE = re.compile(r"\[\s*\d+\.\d+\] reboot: Power down")
FIXED_MTIME = 1700000000
SCRATCH_PREFIX = "keruba-linux-reference-"
EXIT_OK, EXIT_FAIL, EXIT_TIMEOUT, EXIT_ENV, EXIT_USAGE = 0, 1, 2, 3, 4
EXIT_INTERRUPTED = 130


class CheckError(Exception):
    """A verification check failed."""


class EnvError(Exception):
    """The environment cannot produce a valid run."""


class UsageError(Exception):
    """The command line is wrong."""


class Parser(argparse.ArgumentParser):
    def error(self, message: str) -> None:
        self.print_usage(sys.stderr)
        raise UsageError(message)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: str) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def read_log(path: str) -> bytes:
    """Read a log as raw bytes; no newline translation can occur.

    The parser takes these bytes, splits on LF only (at most one trailing CR
    per line) and rejects any remaining CR; decoding cannot change those
    separators.
    """
    with open(path, "rb") as handle:
        return handle.read()


def decode_log(raw: bytes) -> str:
    """Decode serial bytes for text comparison, not for line splitting."""
    return raw.decode("utf-8", errors="replace")


def first_line(command: list[str], env: dict) -> str:
    try:
        out = subprocess.run(command, capture_output=True, text=True, env=env,
                             timeout=30)
    except (OSError, subprocess.SubprocessError) as error:
        raise EnvError("cannot run %s: %s" % (shlex.join(command), error))
    text = (out.stdout or "") + (out.stderr or "")
    return text.strip().splitlines()[0] if text.strip() else "<no output>"


def pack_newc(fixture: bytes, init: bytes) -> bytes:
    """Pack a deterministic uncompressed newc initramfs holding /init and /fixture."""
    def entry(name: str, mode: int, ino: int, data: bytes) -> bytes:
        encoded = name.encode("ascii") + b"\0"
        fields = (ino, mode, 0, 0, 2 if mode & 0o040000 else 1, FIXED_MTIME,
                  len(data), 0, 0, 0, 0, len(encoded), 0)
        out = b"070701" + "".join("%08x" % f for f in fields).encode() + encoded
        out += b"\0" * (-len(out) % 4)
        return out + data + b"\0" * (-len(data) % 4)

    out = b"".join((
        entry(".", 0o040755, 1, b""),
        entry("./fixture", 0o100755, 2, fixture),
        entry("./init", 0o100755, 3, init),
        entry("TRAILER!!!", 0, 0, b""),
    ))
    assert len(out) % 4 == 0
    return out


def check_elf(name: str, data: bytes) -> None:
    """Require a static AArch64 ET_EXEC with one PT_LOAD and no PT_INTERP."""
    if len(data) < 64 or data[:6] != b"\x7fELF\x02\x01":
        raise CheckError("%s is not a little-endian ELF64 file" % name)
    if (int.from_bytes(data[16:18], "little") != 2
            or int.from_bytes(data[18:20], "little") != 183):
        raise CheckError("%s is not an AArch64 ET_EXEC" % name)
    phoff, phentsize, phnum = (int.from_bytes(data[o:o + size], "little")
                               for o, size in ((32, 8), (54, 2), (56, 2)))
    if phentsize < 56 or phoff + phentsize * phnum > len(data):
        raise CheckError("%s has an unusable program header table" % name)
    types = {int.from_bytes(data[phoff + phentsize * i:][:4], "little")
             for i in range(phnum)}
    if 3 in types or 1 not in types:
        raise CheckError("%s is not a static executable (PT_INTERP/PT_LOAD)"
                         % name)


def check_arm64_image(header: bytes) -> None:
    # The arm64 Image header carries the ASCII magic "ARM\x64" at offset 0x38.
    if len(header) < 64 or header[0x38:0x3C] != b"ARM\x64":
        raise CheckError("Image does not carry the AArch64 Image magic at 0x38")


def make_scratch(parent: str | None) -> str:
    """A unique per-run scratch directory; `parent` is only its parent."""
    if parent:
        parent = os.path.abspath(parent)
        os.makedirs(parent, exist_ok=True)
    return tempfile.mkdtemp(prefix=SCRATCH_PREFIX, dir=parent)


def compiler_command(cc: list[str], workdir: str) -> list[str]:
    """Substitute the workdir token so a container compiler sees this run."""
    return [token.replace("{workdir}", workdir) for token in cc]


def build_guest(workdir: str, cc: list[str],
                env: dict) -> tuple[str, str, str, str]:
    shutil.copyfile(FIXTURE_SRC, os.path.join(workdir, "fixture.S"))
    shutil.copyfile(COLLECTOR_SRC, os.path.join(workdir, "collector.c"))
    # --build-id=none and -s keep repeated builds byte-identical in one
    # toolchain, so the recorded fixture/initramfs digests are stable.
    commands = (
        cc + ["-static", "-nostdlib", "-no-pie", "-Wl,--build-id=none",
              "-Wl,-e,_start", "-s", "-o", "fixture", "fixture.S"],
        cc + ["-static", "-no-pie", "-O2", "-Wl,--build-id=none", "-s",
              "-o", "init", "collector.c"],
    )
    for command in commands:
        try:
            out = subprocess.run(command, cwd=workdir, capture_output=True,
                                 text=True, env=env, timeout=300)
        except (OSError, subprocess.SubprocessError) as error:
            raise EnvError("cannot run the cross compiler: %s" % error)
        if out.returncode != 0:
            raise EnvError("compiler failed (%s): %s" % (
                shlex.join(command), (out.stderr or out.stdout).strip()[-600:]))
    for name in ("fixture", "init"):
        if not os.path.isfile(os.path.join(workdir, name)):
            raise EnvError(
                "the compiler did not produce %s in the run directory; a "
                "container compiler must see it at the same absolute path "
                "(KERUBA_WORKDIR or {workdir})" % name)
    return (os.path.join(workdir, "fixture"), os.path.join(workdir, "init"),
            first_line(cc + ["--version"], env),
            " ; ".join(shlex.join(command) for command in commands))


def complete_lines(text: str) -> list[str]:
    """Complete LF-terminated lines, one trailing CR stripped.

    A trailing fragment without LF is a truncated log, not a line, so a frame
    cut in half cannot count.
    """
    segments = text.split("\n")
    if segments[-1] != "":
        raise CheckError("serial log ends in an unterminated line")
    lines = [line[:-1] if line.endswith("\r") else line
             for line in segments[:-1]]
    for index, line in enumerate(lines):
        if "\r" in line:
            raise CheckError("bare carriage return inside serial line %d"
                             % (index + 1))
    return lines


def check_log(text: str | bytes) -> dict:
    if isinstance(text, bytes):
        text = text.decode("utf-8", errors="replace")
    lines = complete_lines(text)
    for index, line in enumerate(lines):
        if "KERUBA-ORACLE" in line and line not in EXPECTED_FRAMES:
            raise CheckError("unexpected collector text at line %d: %r"
                             % (index + 1, line.strip()))
    frames = [line for line in lines if line.startswith(FRAME_PREFIX)]
    if tuple(frames) != EXPECTED_FRAMES:
        raise CheckError(
            "collector frames do not match the expected %d frames exactly; "
            "observed %d: %r" % (len(EXPECTED_FRAMES), len(frames), frames))

    banners = [(i, m.group(1)) for i, line in enumerate(lines)
               if (m := BANNER_RE.fullmatch(line))]
    if len(banners) != 1:
        raise CheckError("expected exactly one kernel banner, found %d"
                         % len(banners))
    banner_index, release = banners[0]
    if release != KERNEL_RELEASE:
        raise CheckError("kernel banner release %r is not the pinned %s"
                         % (release, KERNEL_RELEASE))
    if banner_index > lines.index(EXPECTED_FRAMES[0]):
        raise CheckError("kernel banner follows the begin frame (reboot?)")

    powerdowns = [i for i, line in enumerate(lines)
                  if POWERDOWN_RE.fullmatch(line)]
    if len(powerdowns) != 1:
        raise CheckError("expected exactly one 'reboot: Power down' line, "
                         "found %d" % len(powerdowns))
    if powerdowns[0] < lines.index(EXPECTED_FRAMES[-1]):
        raise CheckError("guest power-down precedes the end frame")
    if powerdowns[0] != len(lines) - 1:
        raise CheckError("guest power-down is not the last serial line")

    for pattern in FORBIDDEN:
        for index, line in enumerate(lines):
            if pattern.search(line):
                raise CheckError("guest failure text %r at line %d: %s"
                                 % (pattern.pattern, index + 1, line.strip()))
    return {"frames": frames, "banner": release}


def terminate_group(process: subprocess.Popen) -> None:
    """Stop a QEMU process group, escalating from SIGTERM to SIGKILL."""
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            os.killpg(os.getpgid(process.pid), sig)
        except OSError:
            pass
        try:
            process.wait(timeout=5)
            return
        except subprocess.TimeoutExpired:
            continue
    raise EnvError("QEMU survived SIGKILL for another 5 s; its process group "
                   "is still present and was not reaped")


def interrupt(signum, frame):
    """Turn a termination signal into KeyboardInterrupt so cleanup still runs."""
    raise KeyboardInterrupt


def run_qemu(qemu: str, image: str, initramfs: str, workdir: str, env: dict,
             timeout: float) -> tuple[list[str], int | None, str, str]:
    """Run QEMU under a host deadline: (argv, status or None, serial, stderr).

    The process group is torn down and reaped on timeout, on any exception and
    on an interrupt. SIGINT/SIGTERM/SIGHUP are deferred into a flag instead of
    raised from the handler, so one arriving during Popen or during teardown
    cannot skip cleanup; the outer `finally` covers the spawn itself. The wait
    polls instead of using Popen.wait(timeout=...), whose kqueue wait on macOS
    defers SIGINT until the child exits.
    """
    stop = {"signum": 0}

    def request_stop(signum, frame):
        if not stop["signum"]:
            stop["signum"] = signum

    previous = {sig: signal.signal(sig, request_stop)
                for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)}
    serial_log = os.path.join(workdir, "serial.log")
    stderr_log = os.path.join(workdir, "qemu-stderr.log")
    command = [
        qemu, "-machine", MACHINE, "-cpu", CPU, "-accel", ACCEL, "-smp", SMP,
        "-m", RAM, "-nodefaults", "-nic", "none", "-display", "none",
        "-monitor", "none", "-serial", "file:%s" % serial_log, "-no-reboot",
        "-kernel", image, "-initrd", initramfs, "-append", CMDLINE,
    ]
    process = None
    timed_out = False
    try:
        with open(stderr_log, "wb") as stderr:
            try:
                process = subprocess.Popen(
                    command, stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL, stderr=stderr,
                    start_new_session=True, env=env)
            except OSError as error:
                raise EnvError("cannot start %s: %s"
                               % (shlex.join(command), error))
        deadline = time.monotonic() + timeout
        while process.poll() is None:
            if stop["signum"]:
                break
            if time.monotonic() >= deadline:
                timed_out = True
                break
            time.sleep(0.05)
    finally:
        try:
            if process is not None and process.poll() is None:
                terminate_group(process)
        finally:
            for sig, handler in previous.items():
                signal.signal(sig, handler)
    # A signal that arrived just as QEMU exited, or during teardown, still
    # cancels the run: cancellation is observed after cleanup and outranks a
    # pass or a timeout.
    if stop["signum"]:
        raise KeyboardInterrupt
    status = None if timed_out else process.returncode
    return command, status, serial_log, stderr_log


def write_manifest(path: str, entries: list[tuple[str, str]]) -> None:
    with open(path, "w") as handle:
        for key, value in entries:
            handle.write("%s=%s\n" % (key, value))


def run(args: argparse.Namespace, scratch: dict) -> int:
    if not (math.isfinite(args.timeout) and args.timeout > 0):
        raise UsageError("--timeout must be a finite positive number of seconds")
    for path, flag in ((args.image, "--image"), (args.config, "--config")):
        if not os.path.isfile(path):
            raise EnvError("missing %s input %s" % (flag, path))

    env = os.environ.copy()
    env["LC_ALL"], env["TZ"] = "C", "UTC"
    workdir = make_scratch(args.workdir)
    scratch["workdir"] = workdir
    env["KERUBA_WORKDIR"] = workdir

    config_hash = sha256_file(args.config)
    if config_hash != CONFIG_SHA256:
        raise CheckError(
            "config digest %s is not the reviewed pinned digest %s; a "
            "different recipe needs review, not this check"
            % (config_hash, CONFIG_SHA256))
    image_hash = sha256_file(args.image)
    with open(args.image, "rb") as handle:
        check_arm64_image(handle.read(64))

    qemu = args.qemu if os.sep in args.qemu else (
        shutil.which(args.qemu) or args.qemu)
    if not (os.path.isfile(qemu) and os.access(qemu, os.X_OK)):
        raise EnvError("QEMU %r is not an executable file" % args.qemu)
    qemu_hash = sha256_file(qemu)
    match = re.search(r"QEMU emulator version (\S+)",
                      first_line([qemu, "--version"], env))
    qemu_version = match.group(1) if match else "unknown"
    if qemu_version != QEMU_VERSION:
        raise CheckError("QEMU %s is not the pinned %s" % (qemu_version, QEMU_VERSION))

    cc = shlex.split(args.cc)
    if not cc:
        raise UsageError("--cc is empty")
    fixture, init, compiler_line, compiler_argv = build_guest(
        workdir, compiler_command(cc, workdir), env)
    with open(fixture, "rb") as handle:
        fixture_bytes = handle.read()
    with open(init, "rb") as handle:
        init_bytes = handle.read()
    check_elf("fixture", fixture_bytes)
    check_elf("collector", init_bytes)

    archive = pack_newc(fixture_bytes, init_bytes)
    initramfs = os.path.join(workdir, "initramfs.cpio")
    with open(initramfs, "wb") as handle:
        handle.write(archive)

    entries: list[tuple[str, str]] = [
        ("runner_sha256", sha256_file(__file__)),
        ("fixture_source", "%s sha256=%s" % (
            os.path.relpath(FIXTURE_SRC, REPO),
            sha256_file(os.path.join(workdir, "fixture.S")))),
        ("collector_source", "%s sha256=%s" % (
            os.path.relpath(COLLECTOR_SRC, REPO),
            sha256_file(os.path.join(workdir, "collector.c")))),
        ("image", args.image),
        ("image_sha256", image_hash),
        ("image_provenance", "trusted external input; not tied to the config here"),
        ("config", args.config),
        ("config_sha256", "%s (pinned recipe digest; not proof the Image used it)"
         % config_hash),
        ("qemu", qemu),
        ("qemu_sha256", qemu_hash),
        ("qemu_version", qemu_version),
        ("compiler", compiler_line),
        ("compiler_argv", compiler_argv),
        ("initramfs", initramfs),
        ("initramfs_sha256", sha256_bytes(archive)),
        ("fixture_sha256", sha256_bytes(fixture_bytes)),
        ("collector_sha256", sha256_bytes(init_bytes)),
        ("timeout_s", "%g" % args.timeout),
        ("host_os", platform.platform()),
    ]
    manifest = os.path.join(workdir, "manifest.txt")
    command, status, serial_log, stderr_log = run_qemu(
        qemu, os.path.abspath(args.image), initramfs, workdir, env, args.timeout)
    entries.insert(0, ("qemu_argv", shlex.join(command)))

    def log_bytes(path: str) -> bytes | None:
        try:
            return read_log(path)
        except OSError:
            return None

    serial_bytes = log_bytes(serial_log)
    stderr_bytes = log_bytes(stderr_log)
    entries.extend((
        ("serial_log", serial_log),
        ("serial_sha256", sha256_bytes(serial_bytes)
         if serial_bytes is not None else "<missing>"),
        ("qemu_stderr", stderr_log),
        ("qemu_stderr_sha256", sha256_bytes(stderr_bytes)
         if stderr_bytes is not None else "<missing>")))

    if status is None:
        entries.append(("result", "timeout"))
        write_manifest(manifest, entries)
        print("run-linux-reference: TIMEOUT after %gs" % args.timeout,
              file=sys.stderr)
        return EXIT_TIMEOUT

    if status != 0:
        detail = (decode_log(stderr_bytes).strip()[-400:]
                  if stderr_bytes is not None else "<unreadable>")
        entries.extend((("qemu_exit", str(status)), ("result", "fail")))
        write_manifest(manifest, entries)
        raise CheckError(
            "QEMU exited %d (transport failure, not the fixture status): %s"
            % (status, detail or "<empty>"))

    if serial_bytes is None:
        entries.extend((("qemu_exit", "0"), ("result", "fail")))
        write_manifest(manifest, entries)
        raise EnvError("QEMU exited 0 but %s is unreadable" % serial_log)

    try:
        info = check_log(serial_bytes)
    except CheckError:
        entries.extend((("qemu_exit", "0"), ("result", "fail")))
        write_manifest(manifest, entries)
        raise

    entries.extend(
        (("kernel_banner", info["banner"]),
         ("frames", " ; ".join(info["frames"])),
         ("stdout_hex", PAYLOAD.hex()),
         ("fixture_exit", "42 (kind=exited; from the collector wait frame)"),
         ("qemu_exit", "%d (transport only, not the fixture status)" % status),
         ("result", "pass")))
    write_manifest(manifest, entries)

    print("run-linux-reference: accepted")
    for frame in EXPECTED_FRAMES:
        print("  %s" % frame)
    print("  image sha256=%s" % image_hash)
    print("  config sha256=%s (pinned; trusted input, not tied to the Image)"
          % config_hash)
    print("  qemu %s sha256=%s" % (qemu_version, qemu_hash))
    print("  fixture sha256=%s" % sha256_bytes(fixture_bytes))
    print("  initramfs sha256=%s" % sha256_bytes(archive))
    print("  manifest %s" % manifest)
    print("  scratch %s" % workdir)
    return EXIT_OK


def main(argv: list[str] | None = None) -> int:
    parser = Parser(description="Check one Linux-side observation of the "
                                "pinned Linux reference guest.")
    parser.add_argument("--image", required=True,
                        help="externally built pinned AArch64 Linux Image")
    parser.add_argument("--config", required=True,
                        help="that Image's .config (reviewed digest enforced)")
    parser.add_argument("--qemu", default="qemu-system-aarch64")
    parser.add_argument(
        "--cc", default="aarch64-linux-gnu-gcc",
        help="cross compiler command; {workdir} becomes the per-run directory")
    parser.add_argument("--workdir",
                        help="parent for a fresh per-run scratch directory")
    parser.add_argument("--keep", action="store_true",
                        help="keep the per-run scratch directory")
    parser.add_argument("--timeout", type=float, default=120.0,
                        help="host deadline for the whole boot, in seconds")

    scratch: dict = {}
    args = None
    previous = {}
    try:
        args = parser.parse_args(argv)
        # Defer SIGTERM/SIGHUP during the whole run so scratch cleanup still
        # happens; run_qemu uses a non-raising flag handler of its own.
        previous = {sig: signal.signal(sig, interrupt)
                    for sig in (signal.SIGTERM, signal.SIGHUP)}
        return run(args, scratch)
    except UsageError as error:
        print("run-linux-reference: %s" % error, file=sys.stderr)
        return EXIT_USAGE
    except EnvError as error:
        print("run-linux-reference: environment: %s" % error, file=sys.stderr)
        return EXIT_ENV
    except CheckError as error:
        print("run-linux-reference: FAILED: %s" % error, file=sys.stderr)
        return EXIT_FAIL
    except KeyboardInterrupt:
        print("run-linux-reference: interrupted", file=sys.stderr)
        return EXIT_INTERRUPTED
    finally:
        for sig, handler in previous.items():
            signal.signal(sig, handler)
        workdir = scratch.get("workdir")
        if workdir and args is not None and not args.keep:
            shutil.rmtree(workdir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
