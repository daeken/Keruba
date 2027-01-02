#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Black-box boot checks for the opt-in AArch64 Linux personality.

The frozen fixture is booted directly as /init, with serial bytes compared
exactly, including its NUL. Separate newc archives exercise admission errors
and freestanding syscall probes. These are scoped QEMU observations, not
proofs or BusyBox parity claims. QEMU logs and generated artifacts stay outside
Git. Use --selftest for host-only oracle mutation checks.
"""
from __future__ import annotations

import argparse
import importlib.util
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import runpy
import selectors
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
TESTS = ROOT / "kernel/linux/tests"
EXTRA_TESTS = ROOT / "compat/smoke"
C_PROBES = ("pty-guest", "execat-groups", "execat-helper", "file-io", "exec-rollback", "task-name")
MODULE_PATH = ROOT / "compat/run-busybox-reference.py"
spec = importlib.util.spec_from_file_location("keruba_busybox_reference", MODULE_PATH)
reference = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = reference
spec.loader.exec_module(reference)

BOOT = (rb"Keruba arm64 / FDT 0x[0-9a-f]+\n"
        rb"Keruba initrd 0x[0-9a-f]+\.\.0x[0-9a-f]+, [0-9]+ frames\n")
EARLY = rb"Keruba arm64 / FDT 0x[0-9a-f]+\n"
POST = b"Keruba power down\n"
LIMIT = 1 << 20


class SmokeError(Exception):
    pass


def worker_pattern(cpus):
    if cpus == 1:
        return b""
    return rb"(?P<shutdown>(?:Keruba SMP [^\n]+\n){%d})" % (cpus + 2)


def execution(output, exit_code, cpus):
    """Kernel diagnostics must surround the exact program output and wait status."""
    program = re.escape(output + f"Keruba init wait status {exit_code << 8}\n".encode())
    if cpus == 1:
        return program
    return f"Keruba SMP online={cpus}\n".encode() + program + worker_pattern(cpus)


def check_workers(match, cpus):
    if cpus > 1:
        try:
            reference.check_keruba_shutdown(match["shutdown"][:-1].split(b"\n"), cpus)
        except reference.ObservationError as error:
            raise SmokeError(str(error)) from error


def check_success(raw: bytes, status: int, entry: int, output: bytes, exit_code: int, *, cpus=1):
    if status != 0:
        raise SmokeError(f"QEMU status {status}")
    prefix = BOOT + (rb"Keruba EL0 /init entry=0x" + f"{entry:x}".encode() +
                     rb" sp=0x[0-9a-f]+\n")
    match = re.fullmatch(prefix + execution(output, exit_code, cpus) + POST, raw)
    if match is None:
        raise SmokeError(f"serial mismatch: expected exact payload and status, got {raw!r}")
    check_workers(match, cpus)


def check_memory(raw: bytes, status: int, entry=0x400078, output=b"KERUBA M3\0\r\n",
                 exit_code=42, retired=130, *, cpus=1):
    """Require exact frame accounting, output and status, then scrubbed reuse."""
    match = re.fullmatch(
        BOOT + rb"Keruba MMU A=(?P<a>\d+) B=(?P<b>\d+) reissued=(?P<reused>\d+) stale=denied zero=4096\n"
        + f"Keruba EL0 /init entry=0x{entry:x} ".encode() + rb"sp=0x[0-9a-f]+\n"
        + execution(output, exit_code, cpus) + f"Keruba MMU drained={retired} ".encode()
        + rb"frame=(?P<frame>\d+) old=(?P<old>\d+) new=(?P<new>\d+) zero=4096\n" + POST,
        raw,
    )
    if not match or status != 0:
        raise SmokeError(f"missing memory audit evidence or wrong status {status}: {raw!r}")
    check_workers(match, cpus)
    first, second, reused, frame, old, new = map(int, match.group("a", "b", "reused", "frame", "old", "new"))
    if first == second or first != reused or max(first, second, frame) >= 16384 or not 0 < old < new:
        raise SmokeError("wrong frame discriminator or lease order")


def check_refusal(raw: bytes, status: int, after_initrd: bool, refusal: bytes):
    if status != 0:
        raise SmokeError(f"QEMU status {status}")
    prefix = BOOT if after_initrd else EARLY
    if re.fullmatch(prefix + refusal + rb"\n", raw) is None:
        raise SmokeError(f"unexpected refusal or serial output: {raw!r}")


def selftest():
    boot = (b"Keruba arm64 / FDT 0x50000000\nKeruba initrd 0x48000000..0x48002000, 16384 frames\n"
            b"Keruba EL0 /init entry=0x400078 sp=0x3fffe000\n")
    raw = boot + b"KERUBA M3\0\r\nKeruba init wait status 10752\n" + POST
    check_success(raw, 0, 0x400078, b"KERUBA M3\0\r\n", 42)
    for mutation in (raw.replace(b"M3\0", b"M3!"), raw.replace(b"10752", b"42"),
                     raw + b"after-exit\n", raw.replace(b"\r\n", b"\n")):
        try:
            check_success(mutation, 0, 0x400078, b"KERUBA M3\0\r\n", 42)
        except SmokeError:
            pass
        else:
            raise SmokeError("success oracle accepted a planted mismatch")
    audited = raw.replace(b"Keruba EL0", b"Keruba MMU A=0 B=1 reissued=0 stale=denied zero=4096\nKeruba EL0")
    audited = audited.replace(POST, b"Keruba MMU drained=130 frame=129 old=267 new=271 zero=4096\n" + POST)
    check_memory(audited, 0)
    smp = audited.replace(b"KERUBA M3", b"Keruba SMP online=2\nKERUBA M3").replace(
        b"Keruba MMU drained", b"Keruba SMP outstanding_at_stop=0\nKeruba SMP cpu=0 runs=3 timer=1\n"
        b"Keruba SMP cpu=1 runs=0 timer=0\nKeruba SMP parked=1 migrations=0 overlap_ns=0\nKeruba MMU drained")
    check_memory(smp, 0, cpus=2)
    for old, new in ((b"online=2", b"online=1"), (b"cpu=1", b"cpu=0"), (b"timer=0", b"timer=1"),
                     (b"at_stop=0", b"at_stop=1"), (b"parked=1", b"parked=0"), (b"M3\0", b"M4\0")):
        try:
            check_memory(smp.replace(old, new), 0, cpus=2)
        except SmokeError:
            continue
        raise SmokeError(f"SMP oracle accepted a changed {old!r}")
    for bad, replacement in [(b"B=1", b"B=0"), (b"reissued=0", b"reissued=1"),
                             (b"new=271", b"new=267"), (b"drained=130", b"drained=129"),
                             (b"stale=denied", b"stale=admitted"), (b"zero=4096", b"zero=0")]:
        try:
            check_memory(audited.replace(bad, replacement), 0)
        except SmokeError:
            continue
        raise SmokeError(f"memory oracle accepted mutation {bad!r}")
    refusal = b"Keruba arm64 / FDT 0x50000000\nKeruba boot refused DTB or missing initrd\n"
    check_refusal(refusal, 0, False, rb"Keruba boot refused DTB or missing initrd")
    try:
        check_refusal(refusal + b"unexpected\n", 0, False, rb"Keruba boot refused DTB or missing initrd")
    except SmokeError:
        pass
    else:
        raise SmokeError("refusal oracle accepted trailing output")
    print("oracle selftest passed")


def executable(name: str) -> str:
    path = shutil.which(name)
    if not path and name == "rustc":
        candidate = Path.home() / ".cargo/bin/rustc"
        if candidate.is_file():
            path = str(candidate)
    if not path:
        raise SmokeError(f"missing executable: {name}")
    # rustup uses argv[0] to select rustc; do not resolve its shim symlink.
    return os.path.abspath(path)


def linker_for(rustc: str) -> str:
    env = os.environ.copy()
    sysroot = subprocess.check_output([rustc, "--print", "sysroot"], env=env, text=True).strip()
    details = subprocess.check_output([rustc, "-vV"], env=env, text=True)
    host = next((line[6:] for line in details.splitlines() if line.startswith("host: ")), None)
    if not host:
        raise SmokeError("rustc did not report a host triple")
    linker = Path(sysroot) / "lib/rustlib" / host / "bin/rust-lld"
    if not linker.is_file():
        raise SmokeError(f"missing linker: {linker}")
    return str(linker)


def probe_sources(extended):
    sources = [(name, TESTS, ".S") for name in ("pipe", "range", "signal")]
    sources += [(name, EXTRA_TESTS, ".S") for name in ("clock", "vm", "guard", "tty", "tty-input", "exec", "exec-helper", "preempt")]
    if extended:
        sources += [(name, EXTRA_TESTS, ".c") for name in C_PROBES]
    return sources


def build_probes(out: Path, clang: str, linker: str, extended=False):
    binaries = {}

    def run(command):
        completed = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if completed.returncode:
            raise SmokeError(f"probe build failed: {command!r}\n{completed.stderr.decode(errors='replace')}")
    start = out / "guest-start.o"
    if extended:
        run([clang, *reference.COMPILE, "-c", str(EXTRA_TESTS / "guest-start.S"), "-o", str(start)])
    for name, source, suffix in probe_sources(extended):
        obj = out / (name + ".o")
        binary = out / (name + ".elf")
        run([clang, *reference.COMPILE, "-c", str(source / (name + suffix)), "-o", str(obj)])
        objects = [str(start), str(obj)] if suffix == ".c" else [str(obj)]
        run([linker, *reference.LINK, *objects, "-o", str(binary)])
        reference.elf_inventory(binary)
        binaries[name] = binary.read_bytes()
    return binaries


def guest_workers_parked(shutdown: list[str], cpus: int) -> bool:
    """PID 1 can exit while a child is running on another CPU."""
    # drain_workers counts busy CPUs before collecting their contexts.
    # The later park record must account for every secondary CPU.
    events = [line for line in shutdown
              if line.startswith(('Keruba SMP outstanding_at_stop=', 'Keruba SMP parked='))]
    return (len(events) == 2
            and events[0] in {f'Keruba SMP outstanding_at_stop={n}' for n in range(cpus)}
            and events[1].startswith(f'Keruba SMP parked={cpus - 1} '))


def boot(command: list[str], timeout: float, out: Path, drive=(), *, before_send=None):
    raw = {"stdout": bytearray(), "stderr": bytearray()}
    started = time.monotonic()
    phase = 0
    cursor = 0
    with subprocess.Popen(command, stdin=subprocess.PIPE if drive else subprocess.DEVNULL, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, cwd=out, env=reference.ENV) as process:
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ, "stdout")
                selector.register(process.stderr, selectors.EVENT_READ, "stderr")
                while selector.get_map():
                    left = timeout - (time.monotonic() - started)
                    if left <= 0:
                        raise SmokeError(f"QEMU timed out after {timeout:g}s")
                    events = selector.select(left)
                    if not events:
                        raise SmokeError(f"QEMU timed out after {timeout:g}s")
                    for key, _ in events:
                        data = os.read(key.fd, 65536)
                        if not data:
                            selector.unregister(key.fileobj)
                        else:
                            raw[key.data].extend(data)
                            if key.data == "stdout" and phase < len(drive):
                                marker, send = drive[phase]
                                found = raw["stdout"].find(marker, cursor)
                                if found >= 0:
                                    end = found + len(marker)
                                    if before_send is not None:
                                        before_send(phase, send, bytes(raw["stdout"][cursor:end]))
                                    cursor = end
                                    process.stdin.write(send)
                                    process.stdin.flush()
                                    phase += 1
                            if len(raw[key.data]) > LIMIT:
                                raise SmokeError(f"QEMU {key.data} exceeded {LIMIT} bytes")
            left = timeout - (time.monotonic() - started)
            if left <= 0:
                raise SmokeError(f"QEMU timed out after {timeout:g}s")
            try:
                code = process.wait(timeout=left)
            except subprocess.TimeoutExpired as error:
                raise SmokeError("QEMU did not exit after stream EOF") from error
            if phase != len(drive):
                raise SmokeError(f"guest ended before serial input phase {phase}/{len(drive)}")
            return bytes(raw["stdout"]), bytes(raw["stderr"]), code
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            (out / "serial.bin").write_bytes(raw["stdout"])
            (out / "qemu-stderr.bin").write_bytes(raw["stderr"])


def archive_init(payload: bytes, extra=()):
    return reference.pack_newc([reference.Entry("init", stat.S_IFREG | 0o755, payload), *extra])


def guest_cases(probes):
    fixture = reference.FROZEN_FIXTURE
    reference.require_digest(fixture, reference.FROZEN_FIXTURE_SHA)
    pristine = fixture.read_bytes()
    wx = bytearray(pristine)
    struct.pack_into("<I", wx, 68, 7)

    def extras(name):
        if name == "exec":
            return [reference.Entry("helper", stat.S_IFREG | 0o755, probes["exec-helper"])]
        if name == "execat-groups":
            return [reference.Entry("helper", stat.S_IFREG | 0o755, probes["execat-helper"])]
        if name == "pty-guest":
            return [reference.Entry("dev", stat.S_IFDIR | 0o755),
                    reference.Entry("dev/tty", stat.S_IFCHR | 0o666, major=5, minor=0),
                    reference.Entry("dev/ptmx", stat.S_IFCHR | 0o666, major=5, minor=2)]
        return []

    def probe_result(name, data):
        output = {
            "clock": b"CLOCK-PROBE OK\r\n",
            "tty-input": b"TTY-READY\r\nab\x08 \x08c\r\nRAW-READY\r\ntty-input-ok\r\n",
        }.get(name, (name + "-ok\r\n").encode())
        return struct.unpack_from("<Q", data, 24)[0], output, 0

    return [
        ("fixture", archive_init(pristine), None, (0x400078, b"KERUBA M3\0\r\n", 42)),
        ("memory-reuse", archive_init(pristine), None, None),
        *((name, archive_init(data, extras(name)), None, probe_result(name, data))
          for name, data in probes.items() if name not in ("exec-helper", "execat-helper")),
        ("missing-init", reference.pack_newc([]), None, (True, rb"Keruba boot refused /init errno 2")),
        ("malformed-newc", b"bad", None, (True, rb"Keruba boot refused newc Truncated")),
        ("bad-newc-magic", b"XXXXXX" + bytes(104), None,
         (True, rb"Keruba boot refused newc InvalidHeader")),
        ("traversal-newc", reference.pack_newc([reference.Entry("../init", stat.S_IFREG | 0o755, pristine)]), None,
         (True, rb"Keruba boot refused newc InvalidName")),
        ("newc-trailing-data", reference.pack_newc([]) + b"bad", None,
         (True, rb"Keruba boot refused newc TrailingData")),
        ("wrong-elf", archive_init(b"not an ELF"), None, (True, rb"Keruba boot refused /init errno 8")),
        ("write-execute", archive_init(bytes(wx)), None, (True, rb"Keruba boot refused /init errno 8")),
        ("missing-initrd", None, None, (False, rb"Keruba boot refused DTB or missing initrd")),
        ("wrong-ram", archive_init(pristine), "256M", (False, rb"Keruba boot refused boot layout")),
    ]


def check_guest(out, name, expected, raw, status, *, cpus=1):
    if name == "memory-reuse":
        check_memory(raw, status, cpus=cpus)
    elif name == "exec-rollback":
        # Count actual PT_LOAD pages, stack and trampoline for two successful
        # images plus one installed RX page per failed candidate.
        elf = reference.elf_inventory(out / "exec-rollback.elf")
        pages = sum(((h["vaddr"] % 4096) + h["memsz"] + 4095) // 4096
                    for h in elf["headers"] if h["type"] == 1 and h["memsz"])
        check_memory(raw, status, *expected, retired=2 * (129 + pages) + 32, cpus=cpus)
    elif len(expected) == 3:
        check_success(raw, status, *expected, cpus=cpus)
    else:
        check_refusal(raw, status, *expected)


def guest_command(network, qemu, kernel, name, archive_path, archive, ram, *, cpus=1):
    command = (network["qemu_command"](qemu, kernel, str(archive_path), None, None, cpus=cpus)
               if network else reference.qemu_command(qemu, kernel, archive_path, cpus=cpus))
    if name in ("memory-reuse", "exec-rollback"):
        command[command.index("-append") + 1] += " keruba.audit=memory"
    if archive is None:
        index = command.index("-initrd")
        del command[index:index + 2]
    if ram is not None:
        command[command.index("-m") + 1] = ram
    drive = ((b"TTY-READY\r\n", b"ab\x7fc\r"), (b"RAW-READY\r\n", b"Q\x03")) if name == "tty-input" else ()
    return command, drive


def run_suite(args, out: Path):
    network = runpy.run_path(str(ROOT / "compat/dropbear/run-ssh-reference.py")) if args.network else None
    qemu = executable(args.qemu)
    version = subprocess.check_output([qemu, "--version"], text=True).splitlines()[0]
    if re.match(r"^QEMU emulator version " + re.escape(reference.QEMU_VERSION) + r"(?:\s|$)", version) is None:
        raise SmokeError(f"QEMU must be {reference.QEMU_VERSION}; got {version}")
    if args.kernel:
        kernel = args.kernel.resolve(strict=True)
    else:
        build = [str(ROOT / "scripts/linux_build.sh")] + (["--network"] if network else [])
        result = subprocess.run(build, cwd=ROOT,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        (out / "build-stdout.bin").write_bytes(result.stdout)
        (out / "build-stderr.bin").write_bytes(result.stderr)
        if result.returncode:
            raise SmokeError(f"kernel build failed: {result.stderr.decode(errors='replace')}")
        kernel = Path(os.fsdecode(result.stdout.splitlines()[-1])).resolve(strict=True)
    # Snapshot the supplied image once so a concurrent rebuild cannot make
    # separate boots use different bytes. Keep the snapshot with the evidence.
    source_kernel = kernel
    source_digest = reference.digest(source_kernel)
    kernel = out / "kernel.Image"
    shutil.copyfile(source_kernel, kernel)
    if reference.digest(kernel) != source_digest or reference.digest(source_kernel) != source_digest:
        raise SmokeError("kernel changed while the smoke image was being copied")
    clang = executable(args.clang)
    linker = executable(args.linker) if args.linker else linker_for(executable("rustc"))
    probes = build_probes(out, clang, linker, args.pty_exec)
    cases = guest_cases(probes)
    failures = []
    probe_metadata = {}
    for name, data in probes.items():
        suffix = ".c" if name in C_PROBES else ".S"
        source = (TESTS if name in ("pipe", "range", "signal") else EXTRA_TESTS) / (name + suffix)
        probe_metadata[name] = {"source": str(source), "source_sha256": reference.digest(source),
                                "elf_sha256": sha256(data).hexdigest()}
        if suffix == ".c":
            probe_metadata[name]["startup_sha256"] = reference.digest(EXTRA_TESTS / "guest-start.S")
            probe_metadata[name]["raw_call_sha256"] = reference.digest(EXTRA_TESTS / "raw-call.h")
    metadata = {"kernel": str(source_kernel), "kernel_snapshot": str(kernel),
                "kernel_sha256": source_digest, "qemu": version, "network": args.network, "cpus": args.cpus,
                "clang": subprocess.check_output([clang, "--version"], text=True).splitlines()[0],
                "linker": subprocess.check_output([linker, "-flavor", "gnu", "--version"], text=True).splitlines()[0],
                "probes": probe_metadata, "cases": {}}
    for name, archive, ram, expected in cases:
        case = out / name
        case.mkdir()
        archive_path = case / "initramfs.cpio"
        if archive is not None:
            archive_path.write_bytes(archive)
        command, drive = guest_command(network, qemu, kernel, name, archive_path, archive, ram, cpus=args.cpus)
        record = {"command": command, "archive_sha256": reference.digest(archive_path) if archive is not None else None}
        try:
            if drive:
                record["serial_input_hex"] = [data.hex() for _, data in drive]
            raw, stderr, status = boot(command, args.timeout, case, drive)
            record.update(qemu_status=status, serial_bytes=len(raw), stderr_bytes=len(stderr),
                          serial_sha256=sha256(raw).hexdigest())
            if stderr:
                raise SmokeError(f"unexpected QEMU stderr: {stderr!r}")
            check_guest(out, name, expected, raw, status, cpus=args.cpus)
            record["result"] = "pass"
            print(f"PASS {name}", flush=True)
        except (SmokeError, OSError) as error:
            record.update(result="fail", error=str(error))
            failures.append(name)
            print(f"FAIL {name}: {error}", file=sys.stderr, flush=True)
        metadata["cases"][name] = record
        (out / "results.json").write_text(json.dumps(metadata, indent=2) + "\n")
    if failures:
        raise SmokeError("failed cases: " + ", ".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", type=Path, help="raw, non-trace kernel Image (default: build)")
    parser.add_argument("--qemu", default="qemu-system-aarch64")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--linker", help="override rust-lld path")
    parser.add_argument("--timeout", type=float, default=30)
    parser.add_argument("--out", type=Path, help="new directory outside repository to retain raw evidence")
    parser.add_argument("--pty-exec", action="store_true", help="enable PTY, execveat/groups and file I/O guest probes")
    parser.add_argument("--network", action="store_true", help="use VirtIO net and rng with no forwarded host port")
    parser.add_argument("--cpus", choices=range(1, 5), type=int, default=1, help="number of QEMU processors")
    parser.add_argument("--selftest", action="store_true", help="test output oracles without QEMU")
    args = parser.parse_args()
    try:
        if args.selftest:
            selftest()
            return 0
        if args.timeout <= 0:
            raise SmokeError("timeout must be positive")
        if args.out:
            out = args.out.resolve()
            if out.is_relative_to(ROOT):
                raise SmokeError("evidence directory must be outside the repository")
            out.mkdir(parents=True, exist_ok=False)
            run_suite(args, out)
            print(f"evidence: {out}")
        else:
            with tempfile.TemporaryDirectory(prefix="keruba-linux-smoke-") as directory:
                run_suite(args, Path(directory))
        return 0
    except (SmokeError, OSError, subprocess.SubprocessError, ValueError) as error:
        print(f"linux smoke: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
