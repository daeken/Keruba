#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Pair the native x86-64 M4 BusyBox archive on pinned Linux and Keruba."""

from __future__ import annotations

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REFERENCE_PATH = ROOT / "compat/run-busybox-reference.py"
TCG_SERIAL_PATH = HERE / "linux_tcg_serial.py"
REFERENCE = runpy.run_path(str(REFERENCE_PATH))
without_calibration_lines = runpy.run_path(str(TCG_SERIAL_PATH))["without_calibration_lines"]
PROFILE = runpy.run_path(str(ROOT / "scripts/linux_x86.py"))
BUILDER = runpy.run_path(str(HERE / "m4/build.py"))
RunError = REFERENCE["RunError"]
ObservationError = REFERENCE["ObservationError"]
PREFIX = REFERENCE["PREFIX"]
BEGIN = PREFIX + b"begin\r\n"
END = PREFIX + b"end\r\n"
PRINTK = rb"\[[ ]*[0-9]+\.[0-9]+\] "
LINUX_FAILURE = re.compile(
    rb"Kernel panic|Attempted to kill init|Unable to handle kernel|Internal error|"
    rb"Call trace:|\bOops\b|\bBUG:|WARNING: CPU:", re.IGNORECASE,
)
KERUBA_FAILURE = re.compile(rb"kernel panic|Keruba boot refused|Keruba fault", re.IGNORECASE)
KERUBA_START = re.compile(
    rb"Keruba x86_64 / PVH 0x(?P<pvh>[1-9a-f][0-9a-f]*)\n"
    rb"Keruba initrd 0x(?P<start>[0-9a-f]+)\.\.0x(?P<end>[0-9a-f]+), 16384 frames\n"
    rb"Keruba CPL3 /init entry=0x(?P<entry>[0-9a-f]+) sp=0x(?P<sp>[0-9a-f]+)\n"
)
STDIN_HEX = [data.hex() for _, data in REFERENCE["DRIVE"]]


def command(qemu, kernel, archive, *, cpus, accel, network):
    argv = PROFILE["qemu_command"](qemu, kernel, archive, cpus=cpus, accel=accel, network=network)
    # Serial-only comparison. A late PS/2 mouse probe can print in the
    # middle of the shell transcript. Omit the unused controller on both
    # machines and keep the original byte-for-byte comparison.
    argv[argv.index("-machine") + 1] += ",i8042=off"
    append = argv.index("-append") + 1
    argv[append] = " ".join(option for option in argv[append].split() if option != "quiet")
    return argv


def exclusive_markers(raw):
    if raw.count(BEGIN) != 1 or raw.count(END) != 1:
        raise ObservationError("missing or duplicate collection boundary")
    before, _, rest = raw.partition(BEGIN)
    _, marker, after = rest.partition(END)
    if not marker or (before and not before.endswith(b"\n")):
        raise ObservationError("collection boundaries are out of order or off the line boundary")
    return before, after


def check_linux_transport(raw, cpus):
    before, after = exclusive_markers(raw)
    if LINUX_FAILURE.search(raw):
        raise ObservationError("Linux error in serial transport")
    records = []
    for region in (before, after):
        if re.fullmatch(rb"(?:" + PRINTK + rb"[^\r\n]*\r?\n)+", region) is None:
            raise ObservationError("unexpected bytes outside Linux collection")
        records.append(region.splitlines())
    boot, shutdown = records
    messages = boot + shutdown

    def unique(prefix, expected):
        indices = [i for i, line in enumerate(messages) if re.match(PRINTK + prefix, line)]
        if len(indices) != 1 or not re.fullmatch(PRINTK + expected, messages[indices[0]]):
            raise ObservationError(f"missing, duplicate or unexpected Linux marker {prefix!r}")
        return indices[0]

    version = re.escape(REFERENCE["LINUX_VERSION"].encode("ascii"))
    banner = unique(rb"Linux version ", rb"Linux version " + version + rb" \(.+\).*")
    cpu_suffix = b"CPU" if cpus == 1 else b"CPUs"
    online = unique(rb"smp: Brought up ", f"smp: Brought up 1 node, {cpus} ".encode() + cpu_suffix)
    # BogoMIPS is a measured rate, which differs by CPU and accelerator.
    activated = unique(rb"smpboot: Total of ", f"smpboot: Total of {cpus} processors activated ".encode()
                       + rb"\([0-9]+\.[0-9]{2} BogoMIPS\)")
    stopped = unique(rb"reboot: Power down", rb"reboot: Power down")
    if not banner < online < activated < len(boot) or stopped != len(messages) - 1:
        raise ObservationError("Linux startup or power-down markers out of order")


def check_keruba_transport(raw, cpus, archive_bytes, entry):
    before, after = exclusive_markers(raw)
    if KERUBA_FAILURE.search(raw):
        raise ObservationError("Keruba error in serial transport")
    workers = f"Keruba SMP online={cpus}\n".encode() if cpus > 1 else b""
    boot = re.fullmatch(KERUBA_START.pattern + workers, before)
    if boot is None:
        raise ObservationError("wrong Keruba PVH, initrd, CPL3 or CPU startup diagnostics")
    pvh, start, end, pc, sp = (int(boot[name], 16) for name in ("pvh", "start", "end", "entry", "sp"))
    if (pvh >= 0x10_0000 or start < 0x4800_0000 or end > 0x6000_0000
            or start % 4096 or end - start != archive_bytes):
        raise ObservationError("Keruba PVH handoff or initrd extent differs from the archive")
    if pc != entry or not 0x3fe8_0000 <= sp < 0x3ff0_0000 or sp % 16:
        raise ObservationError("Keruba initial CPL3 entry or stack differs from the archive profile")
    powerdown = b"Keruba power down\n"
    if not after.endswith(powerdown):
        raise ObservationError("Keruba did not finish with power down")
    counters = after[:-len(powerdown)]
    if counters and not counters.endswith(b"\n"):
        raise ObservationError("Keruba shutdown left an incomplete diagnostic")
    REFERENCE["check_keruba_shutdown"](counters.splitlines(), cpus)


def validate_boot(boot, raw, status, *, guest, cpus, archive_bytes, entry, expected, tcg_diagnostics=False):
    if status != 0:
        raise ObservationError(f"QEMU exited with status {status}")
    if (boot / "qemu-stderr.log").read_bytes():
        raise ObservationError("unexpected QEMU stderr")
    if json.loads((boot / "serial-input.json").read_bytes()) != STDIN_HEX:
        raise ObservationError("interactive input differs from the pinned transcript")
    REFERENCE["validate_timings"](json.loads((boot / "serial-timing.json").read_bytes()))
    payload = raw
    if guest == "linux" and tcg_diagnostics:
        if len(raw) > REFERENCE["SERIAL_LIMIT"]:
            raise ObservationError("serial log exceeds limit")
        terminal_start = REFERENCE["INTERACTIVE_START"] + b"\r\n"
        payload = without_calibration_lines(raw, BEGIN, terminal_start)
    actual = REFERENCE["parse_serial"](payload)
    if guest == "linux":
        check_linux_transport(raw, cpus)
    else:
        check_keruba_transport(raw, cpus, archive_bytes, entry)
    REFERENCE["record_json"](boot / "result.json", actual)
    REFERENCE["compare"](expected, actual)
    return actual


def archive_entry(archive):
    """Check the archive's native init, pinned BusyBox, and serial device."""
    data = archive.read_bytes()
    offset = 0
    required = {b"init", b"bin/busybox", b"dev/ttyS0"}
    entries = {}
    while offset + 110 <= len(data) and data[offset:offset + 6] == b"070701":
        raw_fields = data[offset + 6:offset + 110]
        if not re.fullmatch(rb"[0-9a-fA-F]{104}", raw_fields):
            raise RunError("invalid newc header")
        fields = [int(raw_fields[i:i + 8], 16) for i in range(0, 104, 8)]
        name_start = offset + 110
        name_end = name_start + fields[11]
        start = (name_end + 3) & ~3
        end = start + fields[6]
        if name_end <= name_start or end > len(data) or data[name_end - 1] != 0:
            raise RunError("truncated newc entry")
        name = data[name_start:name_end - 1]
        offset = (end + 3) & ~3
        if name == b"TRAILER!!!":
            if start != end or any(data[offset:]):
                raise RunError("unexpected bytes after newc trailer")
            break
        if name in required:
            if name in entries:
                raise RunError(f"duplicate newc entry {name!r}")
            entries[name] = fields, data[start:end]
    else:
        raise RunError("missing newc trailer")
    if entries.keys() != required:
        raise RunError("archive lacks /init, /bin/busybox or /dev/ttyS0")
    serial, _ = entries[b"dev/ttyS0"]
    if not stat.S_ISCHR(serial[1]) or serial[9:11] != [4, 64]:
        raise RunError("archive /dev/ttyS0 is not the native serial device 4:64")
    if sha256(entries[b"bin/busybox"][1]).hexdigest() != PROFILE["BUSYBOX_SHA"]:
        raise RunError("archive BusyBox differs from the pinned x86-64 binary")
    fields, init = entries[b"init"]
    if (not stat.S_ISREG(fields[1]) or not fields[1] & 0o111 or len(init) < 64
            or init[:7] != b"\x7fELF\x02\x01\x01" or init[16:20] != b"\x02\x00\x3e\x00"):
        raise RunError("archive /init is not an executable x86-64 ELF")
    return int.from_bytes(init[24:32], "little")


def snapshot(source, destination, expected=None):
    shutil.copyfile(source, destination)
    digest = REFERENCE["digest"](destination)
    if expected is not None and digest != expected:
        raise RunError(f"{source} sha256 {digest}, expected {expected}")
    return {"path": str(destination), "sha256": digest}


def run(args):
    diagnostics = getattr(args, "tcg_diagnostics", False)
    if diagnostics and args.accel != "tcg":
        raise RunError("--tcg-diagnostics requires --accel tcg")
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        raise RunError(f"evidence directory is not empty: {out}")
    linux = snapshot(args.linux.expanduser(), out / "linux.bzImage", PROFILE["LINUX_SHA"])
    keruba = snapshot(args.kernel.expanduser(), out / "keruba.elf")
    qemu = REFERENCE["tool_record"](REFERENCE["tool"](args.qemu), ["--version"])
    if args.archive:
        source = args.archive.expanduser().resolve()
    else:
        options = {key: value for key in ("busybox", "busybox_config", "busybox_source", "clang", "linker")
                   if (value := getattr(args, key)) is not None}
        source = BUILDER["build"](out / "build", **options)
    archive = out / "initramfs.cpio"
    archive_info = snapshot(source, archive)
    archive_bytes = archive.stat().st_size
    entry = archive_entry(archive)
    expected = REFERENCE["expected_observation"]()
    launches = {name: command(qemu["path"], kernel["path"], archive, cpus=args.cpus,
                              accel=args.accel, network=args.network)
                for name, kernel in (("linux", linux), ("keruba", keruba))}
    manifest = {
        "schema": "keruba-m4-x86-tcg-diagnostic/1" if diagnostics else "keruba-m4-x86-paired-observation/1",
        "cpus": args.cpus,
        "accel": args.accel, "network": args.network, "archive": {**archive_info, "bytes": archive_bytes},
        "linux": {**linux, "release": REFERENCE["LINUX_VERSION"], "commit": REFERENCE["LINUX_COMMIT"]},
        "keruba": keruba, "qemu": qemu, "qemu_argv": launches, "host_env": REFERENCE["ENV"],
        "deadline_seconds": REFERENCE["OUTPUT_TIMEOUT"], "interrupt_pause_ns": REFERENCE["INTERRUPT_PAUSE_NS"],
        "runner_sha256": REFERENCE["digest"](Path(__file__)),
        "oracle_sha256": REFERENCE["digest"](REFERENCE_PATH), "result": "incomplete", "observations": [],
    }
    if diagnostics:
        manifest["tcg_serial_sha256"] = REFERENCE["digest"](TCG_SERIAL_PATH)
    record = REFERENCE["record_json"]
    require_digest = REFERENCE["require_digest"]
    record(out / "manifest.json", manifest)
    baseline = None
    failures = []
    for guest, kernel in (("linux", linux), ("keruba", keruba)):
        for repetition in (1, 2):
            name = f"{guest}-{repetition}"
            boot = out / name
            boot.mkdir()
            evidence = {"run": name, "guest": guest}
            manifest["observations"].append(evidence)
            try:
                for item in (kernel, archive_info, qemu):
                    require_digest(item["path"], item["sha256"])
                raw, status = REFERENCE["drive_qemu"](launches[guest], boot)
                evidence["qemu_status"] = status
                require_digest(archive, archive_info["sha256"])
                actual = validate_boot(boot, raw, status, guest=guest, cpus=args.cpus,
                                       archive_bytes=archive_bytes, entry=entry, expected=expected,
                                       tcg_diagnostics=diagnostics)
                if baseline is None and guest == "linux":
                    baseline = actual
                elif baseline is not None:
                    REFERENCE["compare"](baseline, actual)
                evidence["result"] = "reference-unavailable" if baseline is None else "pass"
            except (RunError, OSError, ValueError, subprocess.SubprocessError) as error:
                REFERENCE["record_failure"](evidence, error)
                if guest == "linux":
                    evidence["result"] = "reference-error"
                    evidence["detail"] = f"Linux reference capture failed: {error}"
                elif baseline is None and evidence["result"] == "mismatch":
                    evidence["result"] = "reference-unavailable"
                failures.append(f"{name} ({evidence['result']}): {evidence['detail']}")
            finally:
                REFERENCE["finish_evidence"](out, manifest, boot, evidence)
    manifest["result"] = "fail" if failures else "pass"
    record(out / "manifest.json", manifest)
    if failures:
        raise RunError("\n".join(failures))
    return out / "manifest.json"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--qemu", default=PROFILE["DEFAULT_QEMU"])
    parser.add_argument("--linux", type=Path, required=True, help="pinned Linux 6.12.121 x86-64 bzImage")
    parser.add_argument("--kernel", type=Path, required=True, help="Keruba x86-64 PVH ELF")
    parser.add_argument("--archive", type=Path, help="existing x86 M4 archive. Builds one when omitted")
    parser.add_argument("--cpus", type=int, choices=range(1, 5), default=1)
    parser.add_argument("--accel", choices=("kvm", "tcg"), default=PROFILE["DEFAULT_ACCEL"])
    parser.add_argument("--tcg-diagnostics", action="store_true", help="admit known Linux batch printk lines in a local TCG run")
    parser.add_argument("--network", action="store_true", help="attach restricted VirtIO net and RNG to both kernels")
    parser.add_argument("--busybox", type=Path)
    parser.add_argument("--busybox-config", type=Path)
    parser.add_argument("--busybox-source", type=Path)
    parser.add_argument("--clang")
    parser.add_argument("--linker", "--ld")
    try:
        evidence = run(parser.parse_args(argv))
    except (RunError, OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f"x86 BusyBox: {error}", file=sys.stderr)
        return 1
    print(f"Both kernels matched all 21 batch cases and the interactive shell on two fresh boots each\n{evidence}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
