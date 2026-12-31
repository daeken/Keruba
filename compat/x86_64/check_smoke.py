#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify native x86-64 Keruba PVH boots and optionally compare Linux SMP."""

from __future__ import annotations

import argparse
from dataclasses import dataclass
from functools import partial
from hashlib import sha256
import json
import math
from pathlib import Path
import re
import runpy
import stat
import struct
import subprocess
import sys
from types import SimpleNamespace
from typing import Callable

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
TCG_SERIAL_PATH = HERE / "linux_tcg_serial.py"
without_calibration_lines = runpy.run_path(str(TCG_SERIAL_PATH))["without_calibration_lines"]
sys.path.insert(0, str(ROOT / "scripts"))
import linux_x86

smp = SimpleNamespace(**runpy.run_path(str(ROOT / "scripts/linux_smp.py")))
smoke = smp.smoke
ref = smoke.reference
SmokeError = smoke.SmokeError

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
FRAME_COUNT = 16384
PVH = rb"Keruba x86_64 / PVH 0x(?P<pvh>[1-9a-f][0-9a-f]*)\n"
BOOT = (PVH + rb"Keruba initrd 0x(?P<start>[0-9a-f]+)\.\.0x(?P<end>[0-9a-f]+), "
        + f"{FRAME_COUNT} frames\n".encode())
AUDIT_START = rb"Keruba MMU A=(?P<a>\d+) B=(?P<b>\d+) reissued=(?P<reused>\d+) stale=denied zero=4096\n"
AUDIT_END = rb"Keruba MMU drained=(?P<retired>\d+) frame=(?P<frame>\d+) old=(?P<old>\d+) new=(?P<new>\d+) zero=4096\n"
FIXTURE_MESSAGE = b"KERUBA M3\x00\n"
SMP_OUTPUT = b"".join(line + b"\r\n" for line in smp.MARKERS)
TTY_OUTPUT = b"TTY-READY\r\nab\x08 \x08c\r\nRAW-READY\r\ntty-input-ok\r\n"
TTY_DRIVE = ((b"TTY-READY\r\n", b"ab\x7fc\r"), (b"RAW-READY\r\n", b"Q\x03"))
INTERRUPT_COMMAND = b"uname -srvm; echo INTERRUPT_READY; while :; do :; done"
UNAME_OUTPUT = b"Linux 6.12.121-keruba Keruba Linux personality x86_64"
INTERRUPT_MARKER = b"\r\nINTERRUPT_READY\r\n"
INTERRUPT_RETURN = b"^C\r\nkeruba$ "
INTERRUPT_DRIVE = (
    (b"keruba$ ", INTERRUPT_COMMAND + b"\n"),
    (INTERRUPT_MARKER, b"\x03"),
    (INTERRUPT_RETURN, b"exit\n"),
)
INTERRUPT_OUTPUT = (b"keruba$ " + INTERRUPT_COMMAND + b"\r\n" + UNAME_OUTPUT
                    + INTERRUPT_MARKER + INTERRUPT_RETURN + b"exit\r\n")


@dataclass(frozen=True)
class Elf:
    entry: int
    load_pages: int
    pvh: bool


def pvh_entry(data):
    """Find the ELF Xen PHYS32_ENTRY note in a bounded PT_NOTE extent."""
    offset = 0
    entries = []
    while offset < len(data):
        if offset + 12 > len(data):
            raise SmokeError("truncated ELF note header")
        name_len, desc_len, kind = struct.unpack_from("<III", data, offset)
        name = offset + 12
        desc = name + ((name_len + 3) & ~3)
        offset = desc + ((desc_len + 3) & ~3)
        if offset > len(data):
            raise SmokeError("truncated ELF note")
        if kind == 18 and data[name:name + name_len] == b"Xen\0":
            if desc_len != 4:
                raise SmokeError("invalid Xen PHYS32_ENTRY note")
            entries.append(struct.unpack_from("<I", data, desc)[0])
    return entries


def elf_info(data, label):
    if len(data) < ELF_HEADER.size or data[:7] != b"\x7fELF\x02\x01\x01":
        raise SmokeError(f"{label}: expected little-endian ELF64")
    _, kind, machine, version, entry, offsets, _, _, size, program_size, count, *_ = ELF_HEADER.unpack_from(data)
    if (kind, machine, version, size, program_size) != (2, 62, 1, ELF_HEADER.size, PROGRAM_HEADER.size):
        raise SmokeError(f"{label}: expected static x86-64 ET_EXEC")
    if not count or offsets < size or offsets + program_size * count > len(data):
        raise SmokeError(f"{label}: incomplete ELF program headers")
    pages = 0
    entry_loads = []
    pvh_entries = []
    for index in range(count):
        kind, flags, offset, vaddr, paddr, filesz, memsz, _ = PROGRAM_HEADER.unpack_from(
            data, offsets + index * program_size
        )
        if kind in (2, 3) or offset + filesz > len(data):
            raise SmokeError(f"{label}: dynamic segment or truncated ELF program header {index}")
        if kind == 1:
            if filesz > memsz or flags & 3 == 3:
                raise SmokeError(f"{label}: invalid PT_LOAD {index}")
            if memsz:
                pages += ((vaddr % 4096) + memsz + 4095) // 4096
            if flags & 1 and vaddr <= entry < vaddr + filesz:
                entry_loads.append(paddr + entry - vaddr)
        elif kind == 4:
            pvh_entries.extend(pvh_entry(data[offset:offset + filesz]))
    if len(entry_loads) != 1:
        raise SmokeError(f"{label}: expected entry in exactly one executable file-backed segment")
    if pvh_entries and (pvh_entries != entry_loads or not 0 < pvh_entries[0] < 2**32):
        raise SmokeError(f"{label}: expected one matching physical PVH entry")
    return Elf(entry, pages, bool(pvh_entries))


def fixture():
    """One x86-64 executable page writes the M3 byte string and exits 42."""
    entry_offset = ELF_HEADER.size + PROGRAM_HEADER.size
    # write(1, rip + message_offset, len), then exit(42).
    tail = (b"\xba" + struct.pack("<I", len(FIXTURE_MESSAGE)) + b"\x0f\x05"
            + b"\xbf\x2a\x00\x00\x00\xb8\x3c\x00\x00\x00\x0f\x05\x0f\x0b")
    code = b"\xb8\x01\x00\x00\x00\xbf\x01\x00\x00\x00\x48\x8d\x35"
    code += struct.pack("<i", len(tail)) + tail + FIXTURE_MESSAGE
    base = 0x400000
    size = entry_offset + len(code)
    header = ELF_HEADER.pack(b"\x7fELF\x02\x01\x01", 2, 62, 1, base + entry_offset,
                             ELF_HEADER.size, 0, 0, ELF_HEADER.size, PROGRAM_HEADER.size,
                             1, 0, 0, 0)
    return header + PROGRAM_HEADER.pack(1, 5, 0, base, base, size, size, 4096) + code


def check_locations(match, archive_size):
    if int(match["pvh"], 16) >= 0x10_0000:
        raise SmokeError("PVH start information is outside the firmware region")
    if archive_size is not None:
        start, end = (int(match[field], 16) for field in ("start", "end"))
        if (start < 0x4800_0000 or end > 0x6000_0000 or start % 4096
                or end - start != archive_size):
            raise SmokeError("initrd location or length differs from the supplied archive")
    if "sp" in match.groupdict():
        sp = int(match["sp"], 16)
        if not 0x3fe8_0000 <= sp < 0x3ff0_0000 or sp % 16:
            raise SmokeError("initial CPL3 stack is outside the aligned user stack")


def check_refusal(raw, archive_size, message, *, early=False):
    prefix = PVH if early else BOOT
    match = re.fullmatch(prefix + re.escape(b"Keruba boot refused " + message + b"\n"), raw)
    if match is None:
        raise SmokeError(f"unexpected boot refusal: {raw!r}")
    check_locations(match, None if early else archive_size)
    return {"refusal": message.decode("ascii")}


def audit_counters(match, expected_retired):
    first, second, reused, retired, frame, old, new = map(
        int, match.group("a", "b", "reused", "retired", "frame", "old", "new")
    )
    if (not retired or (expected_retired is not None and retired != expected_retired)
            or first == second or first != reused or max(first, second, frame) >= FRAME_COUNT
            or not 0 < old < new):
        raise SmokeError("wrong retired frame count, discriminator or lease order")
    return {"retired": retired, "frame": frame, "old_lease": old, "fresh_lease": new}


def worker_pattern(cpus, *, live_workers=False):
    if cpus == 1:
        return b""
    if not live_workers:
        return rb"(?P<shutdown>(?:Keruba SMP [^\n]+\n){%d})" % (cpus + 2)
    return (rb"Keruba SMP outstanding_at_stop=(?P<pending>\d+)\n"
            + b"".join(f"Keruba SMP cpu={cpu} ".encode() + rb"runs=(?P<r%d>\d+) timer=(?P<t%d>\d+)\n"
                       % (cpu, cpu) for cpu in range(cpus))
            + rb"Keruba SMP parked=(?P<parked>\d+) migrations=(?P<moves>\d+) overlap_ns=(?P<overlap>\d+)\n")


def smp_counters(match, cpus):
    running = [{"runs": int(match[f"r{cpu}"]), "timer": int(match[f"t{cpu}"])} for cpu in range(cpus)]
    pending, parked, moves, overlap = map(int, match.group("pending", "parked", "moves", "overlap"))
    if (any(not 0 < cpu["timer"] <= cpu["runs"] for cpu in running)
            or parked != cpus - 1 or pending > parked or not moves or not overlap):
        raise SmokeError("invalid SMP timer, migration, overlap or shutdown counters")
    return {"per_cpu": running, "parked": parked, "outstanding_at_stop": pending,
            "migrations": moves, "overlap_ns": overlap}


def check_keruba(raw, archive_size, entry, output, *, cpus, status=0,
                 audit=False, retired=None, live_workers=False):
    header = BOOT + (AUDIT_START if audit else b"")
    header += f"Keruba CPL3 /init entry=0x{entry:x} ".encode() + rb"sp=0x(?P<sp>[0-9a-f]+)\n"
    if status is not None:
        execution = smoke.execution(output, status, cpus)
    else:
        online = f"Keruba SMP online={cpus}\n".encode() if cpus > 1 else b""
        execution = online + re.escape(output) + worker_pattern(cpus, live_workers=live_workers)
    match = re.fullmatch(header + execution + (AUDIT_END if audit else b"") + smoke.POST, raw)
    if match is None:
        raise SmokeError(f"unexpected PVH/CPL3 boot, payload, status or shutdown: {raw!r}")
    check_locations(match, archive_size)
    observed = {"online": cpus, "entry": entry, "serial_payload_hex": output.hex()}
    if live_workers:
        observed.update(smp_counters(match, cpus))
    else:
        smoke.check_workers(match, cpus)
    if audit:
        observed.update(audit_counters(match, retired))
    return observed


def check_linux_smp(raw, cpus, *, tcg_diagnostics=False):
    # Preserve byte-exact guest markers while admitting timestamped kernel
    # diagnostics around them. No non-printk text may precede or follow them.
    payload = (without_calibration_lines(raw, smp.MARKERS[0] + b"\r\n", smp.MARKERS[-1] + b"\r\n")
               if tcg_diagnostics else raw)
    before, markers, after = payload.partition(SMP_OUTPUT)
    if not markers:
        raise SmokeError("Linux SMP payload did not match byte for byte")
    printk = rb"\[\s*[0-9]+\.[0-9]+\] "
    if any(re.fullmatch(rb"(?:" + printk + rb"[^\r\n]*\r?\n)+", data) is None
           for data in (before, after)):
        raise SmokeError("unexpected text around Linux SMP output")
    if re.search(rb"Kernel panic|Attempted to kill init|Unable to handle kernel|Internal error|"
                 rb"Call trace:|\bOops\b|\bBUG:", raw, re.IGNORECASE):
        raise SmokeError("unexpected Linux kernel failure diagnostic")
    lines = before.splitlines()
    version_banner = printk + rb"Linux version (\S+) \(.+\).*"
    banners = [match[1] for line in lines if (match := re.fullmatch(version_banner, line))]
    if banners != [ref.LINUX_VERSION.encode()]:
        raise SmokeError(f"expected the Linux {ref.LINUX_VERSION} boot banner")
    activated = printk + rb"smp: Brought up \d+ nodes?, (\d+) CPUs?"
    if [int(match[1]) for line in lines if (match := re.fullmatch(activated, line))] != [cpus]:
        raise SmokeError(f"Linux did not activate the requested {cpus} CPUs")
    shutdown = after.splitlines()
    powerdown = printk + rb"reboot: Power down"
    if (any(re.fullmatch(powerdown, line) for line in lines)
            or [i for i, line in enumerate(shutdown) if re.fullmatch(powerdown, line)] != [len(shutdown) - 1]):
        raise SmokeError("Linux did not finish with one power-down diagnostic")
    return {"online": cpus, "serial_payload_hex": SMP_OUTPUT.hex()}


@dataclass(frozen=True)
class Case:
    name: str
    archive: bytes | None
    check: Callable[[bytes], dict]
    cmdline: tuple[str, ...] = ()
    drive: tuple[tuple[bytes, bytes], ...] = ()
    linux: bool = False


def probe_cases(probes, cpus):
    executable = stat.S_IFREG | 0o755
    simple = fixture()
    simple_entry = elf_info(simple, "M3 fixture").entry
    cases = []

    def success(name, archive, entry, output, *, status=0, retired=None, drive=()):
        check = partial(check_keruba, archive_size=len(archive), entry=entry, output=output,
                        cpus=cpus, status=status, audit=retired is not None, retired=retired)
        options = ("keruba.audit=memory",) if retired is not None else ()
        cases.append(Case(name, archive, check, options, drive))

    archive = smoke.archive_init(simple)
    message = FIXTURE_MESSAGE.replace(b"\n", b"\r\n")
    success("fixture", archive, simple_entry, message, status=42)
    success("memory-reuse", archive, simple_entry, message, status=42, retired=130)
    for name, data in probes.items():
        if name in ("exec-helper", "execat-helper"):
            continue
        elf = elf_info(data, name)
        extra = []
        if name in ("exec", "execat-groups"):
            helper = "exec-helper" if name == "exec" else "execat-helper"
            extra.append(ref.Entry("helper", executable, probes[helper]))
        if name == "pty-guest":
            extra.extend((ref.Entry("dev", stat.S_IFDIR | 0o755),
                          ref.Entry("dev/ptmx", stat.S_IFCHR | 0o666, major=5, minor=2)))
        output = {"clock": b"CLOCK-PROBE OK\r\n", "tty-input": TTY_OUTPUT}.get(
            name, (name + "-ok\r\n").encode()
        )
        # Two successful images and thirty-two single-page exec rollbacks.
        retired = 2 * (129 + elf.load_pages) + 32 if name == "exec-rollback" else None
        success(name, smoke.archive_init(data, extra), elf.entry, output, retired=retired,
                drive=TTY_DRIVE if name == "tty-input" else ())

    wx = bytearray(simple)
    struct.pack_into("<I", wx, ELF_HEADER.size + 4, 7)
    arm = bytearray(simple)
    struct.pack_into("<H", arm, 18, 183)
    empty = ref.pack_newc([])
    malformed = (
        ("missing-init", empty, b"/init errno 2"),
        ("malformed-newc", b"bad", b"newc Truncated"),
        ("bad-newc-magic", b"XXXXXX" + bytes(104), b"newc InvalidHeader"),
        ("traversal-newc", ref.pack_newc([ref.Entry("../init", executable, simple)]), b"newc InvalidName"),
        ("newc-trailing-data", empty + b"bad", b"newc TrailingData"),
        ("wrong-elf", smoke.archive_init(b"not an ELF"), b"/init errno 8"),
        ("foreign-elf", smoke.archive_init(bytes(arm)), b"/init errno 8"),
        ("write-execute", smoke.archive_init(bytes(wx)), b"/init errno 8"),
    )
    for name, archive, error in malformed:
        cases.append(Case(name, archive, partial(check_refusal, archive_size=len(archive), message=error)))
    early = partial(check_refusal, archive_size=None, message=b"initrd or rdinit", early=True)
    return [*cases, Case("missing-initrd", None, early),
            Case("wrong-rdinit", smoke.archive_init(simple), early, ("rdinit=/other",))]


def busybox_cases(out, busybox, *, cpus, linux, tcg_diagnostics=False):
    data = busybox.read_bytes()
    entry = elf_info(data, busybox).entry
    shell = runpy.run_path(str(ROOT / "scripts/linux_shell.py"))
    archive = shell["archive"](data, x86=True)
    interrupt = partial(check_keruba, archive_size=len(archive), entry=entry,
                        output=INTERRUPT_OUTPUT, cpus=cpus, status=None)
    yield Case("interrupt", archive, interrupt, drive=INTERRUPT_DRIVE)
    if cpus > 1:
        archive = smp.archive(out)
        # Keep both sides of a pair on the same command line. Linux needs
        # informational printk messages to verify CPU bring-up and shutdown.
        options = ("keruba.audit=memory", "loglevel=7", "printk.time=1")
        check = partial(check_keruba, archive_size=len(archive), entry=entry, output=SMP_OUTPUT,
                        cpus=cpus, status=None, audit=True, live_workers=True)
        if linux:
            linux_check = partial(check_linux_smp, cpus=cpus, tcg_diagnostics=tcg_diagnostics)
            yield Case("smp-linux", archive, linux_check, options, linux=True)
        yield Case("smp-keruba", archive, check, options)


def prepare_probes(args, out):
    native = runpy.run_path(str(HERE / "smoke/build.py"))
    multiprocessing = runpy.run_path(str(HERE / "smp/build.py"))
    programs = {name: "smoke" for name in native["PROGRAMS"]}
    if args.busybox and args.cpus > 1:
        if tuple(multiprocessing["PROBES"]) != smp.PROBES:
            raise SmokeError("native SMP builder differs from the shared SMP archive")
        programs.update({name: "smp" for name in smp.PROBES})
    out.mkdir()
    if args.built:
        built = args.built.expanduser().resolve(strict=True)
        for name, group in programs.items():
            directory = built / group if (built / group).is_dir() else built
            smp.snapshot(directory / f"{name}.elf", out / f"{name}.elf")
        tools = {"built": str(built)}
    else:
        clang = smoke.executable(args.clang)
        linker = smoke.executable(args.ld) if args.ld else native["default_lld"]()
        native["build"](out, clang=clang, ld=linker)
        if any(group == "smp" for group in programs.values()):
            multiprocessing["build_probes"](out, clang, linker)
        tools = {"clang": tool_version(clang), "linker": tool_version(linker, "-flavor", "gnu")}
    probes = {}
    for name, group in programs.items():
        path = out / f"{name}.elf"
        data = path.read_bytes()
        if elf_info(data, path).pvh:
            raise SmokeError(f"{path}: expected a native userspace fixture")
        if group == "smoke":
            probes[name] = data
    if set(probes) != set(native["PROGRAMS"]):
        raise SmokeError("incomplete PID 1 probe suite")
    return probes, tools


def tool_version(executable, *args):
    output = subprocess.check_output([executable, *args, "--version"], text=True, timeout=10)
    return output.split("\n", 1)[0]


def guest_command(qemu, image, archive, args, extra):
    command = linux_x86.qemu_command(qemu, image, archive, cpus=args.cpus,
                                     accel=args.accel, network=args.network)
    index = command.index("-append") + 1
    options = command[index].split()
    for arg in extra:
        key = arg.partition("=")[0]
        options = [old for old in options if old.partition("=")[0] != key]
        options.append(arg)
    command[index] = " ".join(options)
    return command


def run_suite(args, out):
    diagnostics = getattr(args, "tcg_diagnostics", False)
    if diagnostics and (args.accel != "tcg" or not args.linux):
        raise SmokeError("--tcg-diagnostics requires --accel tcg and a Linux SMP reference")
    qemu = smoke.executable(args.qemu)
    images = {False: out / "keruba.elf"}
    hashes = {False: smp.snapshot(args.kernel.expanduser(), images[False])}
    if not elf_info(images[False].read_bytes(), images[False]).pvh:
        raise SmokeError("Keruba kernel is missing its Xen PVH ELF note")
    if args.linux:
        images[True] = out / "linux.bzImage"
        hashes[True] = smp.snapshot(args.linux.expanduser(), images[True], linux_x86.LINUX_SHA)
    directory = out / "probes"
    probes, tools = prepare_probes(args, directory)
    cases = probe_cases(probes, args.cpus)
    busybox_hash = None
    if args.busybox:
        busybox = directory / "busybox"
        busybox_hash = smp.snapshot(args.busybox.expanduser(), busybox, linux_x86.BUSYBOX_SHA)
        cases.extend(busybox_cases(directory, busybox, cpus=args.cpus, linux=args.linux is not None,
                                   tcg_diagnostics=diagnostics))
    archives = out / "archives"
    archives.mkdir()
    metadata = {
        "schema": "keruba-x86-smoke-tcg-diagnostic/1" if diagnostics else "keruba-x86-smoke/1",
        "runner_sha256": ref.digest(Path(__file__)),
        "qemu_version": tool_version(qemu),
        "qemu_sha256": ref.digest(Path(qemu)),
        "cpus": args.cpus,
        "accel": args.accel,
        "network": args.network,
        "kernels": {path.name: hashes[is_linux] for is_linux, path in images.items()},
        "busybox_sha256": busybox_hash,
        "toolchain": tools,
        "probes": {path.name: ref.digest(path) for path in sorted(directory.glob("*.elf"))},
        "cases": {},
    }
    if diagnostics:
        metadata["tcg_serial_sha256"] = ref.digest(TCG_SERIAL_PATH)
    failures = []
    for case in cases:
        target = out / case.name
        target.mkdir()
        archive_path = archive_hash = None
        if case.archive is not None:
            archive_hash = sha256(case.archive).hexdigest()
            archive_path = archives / f"{archive_hash}.cpio"
            if not archive_path.exists():
                archive_path.write_bytes(case.archive)
        image = images[case.linux]
        command = guest_command(qemu, image, archive_path, args, case.cmdline)
        record = {"command": command, "kernel_sha256": hashes[case.linux],
                  "archive_sha256": archive_hash,
                  "serial_input_hex": [send.hex() for _, send in case.drive]}
        try:
            if ref.digest(image) != hashes[case.linux] or (
                archive_path is not None and ref.digest(archive_path) != archive_hash
            ):
                raise SmokeError("kernel or archive snapshot changed during the run")
            raw, stderr, status = smoke.boot(command, args.timeout, target, case.drive)
            record.update(qemu_status=status, serial_bytes=len(raw), stderr_bytes=len(stderr),
                          serial_sha256=sha256(raw).hexdigest())
            if status or stderr:
                raise SmokeError(f"QEMU status {status}, stderr {stderr!r}")
            record["observed"] = case.check(raw)
            record["result"] = "pass"
            print(f"PASS {case.name}", flush=True)
        except (SmokeError, OSError, subprocess.SubprocessError) as error:
            result = "reference-error" if case.linux else "fail"
            detail = f"Linux reference capture failed: {error}" if case.linux else str(error)
            record.update(result=result, error=detail)
            failures.append(case.name)
            print(f"FAIL {case.name}: {detail}", file=sys.stderr, flush=True)
        metadata["cases"][case.name] = record
        (out / "results.json").write_text(json.dumps(metadata, indent=2) + "\n")
    if failures:
        raise SmokeError("failed cases: " + ", ".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path, help="empty directory for retained evidence")
    parser.add_argument("--qemu", default=linux_x86.DEFAULT_QEMU)
    parser.add_argument("--kernel", required=True, type=Path, help="Keruba x86-64 PVH ELF")
    parser.add_argument("--linux", type=Path, help="Linux 6.12.121 x86-64 bzImage for an SMP pair")
    parser.add_argument("--busybox", type=Path, help="pinned x86-64 BusyBox for interrupt and SMP cases")
    parser.add_argument("--cpus", type=int, choices=range(1, 5), default=1)
    parser.add_argument("--accel", choices=("kvm", "tcg"), default=linux_x86.DEFAULT_ACCEL)
    parser.add_argument("--tcg-diagnostics", action="store_true", help="admit known Linux batch printk lines in a local TCG run")
    parser.add_argument("--network", action="store_true", help="attach VirtIO net and entropy devices")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--ld", help="path to ld.lld or rust-lld")
    parser.add_argument("--built", type=Path, help="use prebuilt ELFs in this directory or its smoke/ and smp/ subdirectories")
    parser.add_argument("--timeout", type=float, default=60, help="per-boot timeout in seconds")
    args = parser.parse_args()
    if args.linux and (args.cpus == 1 or not args.busybox):
        parser.error("--linux requires --busybox and --cpus 2, 3 or 4")
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout must be positive and finite")
    try:
        out = args.out.expanduser().resolve()
        out.mkdir(parents=True, exist_ok=True)
        if any(out.iterdir()):
            raise SmokeError(f"evidence directory is not empty: {out}")
        run_suite(args, out)
    except (SmokeError, OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f"x86 smoke: {error}", file=sys.stderr)
        return 1
    print(f"evidence: {out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
