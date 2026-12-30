#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the same SMP probe archive on pinned Linux and Keruba under QEMU MTTCG.

Example:
  python3 scripts/linux_smp.py --image ~/keruba-oracle/6.12.121/out/Image \\
    --busybox ~/keruba-oracle/m4-busybox/build/busybox \\
    --kernel target/linux/image/Image --out /tmp/keruba-smp-evidence

The fresh output directory retains the archive, probe, commands, raw serial and
QEMU stderr for Linux and Keruba at 2, 3 and 4 CPUs. --linux-only runs just the
reference; --selftest checks the result parser without QEMU or fixtures.
"""
from __future__ import annotations

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys

import linux_smoke as smoke

ROOT = smoke.ROOT
ref = smoke.reference


def check_result(raw: bytes, stderr: bytes, status: int, cpus: int, linux: bool):
    if status != 0 or stderr:
        raise smoke.SmokeError(f"QEMU status {status}, stderr {stderr!r}")
    lines = raw.splitlines()
    for wanted in (b"smp-ok", b"smp-status=0"):
        if lines.count(wanted) != 1:
            raise smoke.SmokeError(f"expected exactly one {wanted!r}")
    if lines.index(b"smp-ok") >= lines.index(b"smp-status=0"):
        raise smoke.SmokeError("probe status precedes probe output")
    if any(b"smp-fail-" in line or b"smp-poweroff-failed" in line for line in lines):
        raise smoke.SmokeError("guest reported failure")
    if linux:
        activated = re.compile(rb".*SMP: Total of (\d+) processors activated\.")
        counts = [int(m.group(1)) for line in lines if (m := activated.fullmatch(line))]
        if counts != [cpus]:
            raise smoke.SmokeError(f"Linux activated processor counts {counts}, expected {cpus}")
        if not lines or re.fullmatch(rb"\[\s*[0-9.]+\] reboot: Power down", lines[-1]) is None:
            raise smoke.SmokeError("Linux did not end with power down")
    else:
        if not lines or lines[-1] != b"Keruba power down":
            raise smoke.SmokeError("Keruba did not end with power down")
        online = [int(m.group(1)) for line in lines
                  if (m := re.fullmatch(rb"Keruba SMP online=(\d+)", line))]
        if online != [cpus]:
            raise smoke.SmokeError(f"online CPU counts {online}, expected {cpus}")
        per_cpu = {}
        for line in lines:
            match = re.fullmatch(rb"Keruba SMP cpu=(\d+) runs=(\d+) timer=(\d+)", line)
            if match:
                cpu, runs, timer = map(int, match.groups())
                if cpu in per_cpu or runs == 0 or timer == 0:
                    raise smoke.SmokeError(f"invalid CPU counters: {line!r}")
                per_cpu[cpu] = (runs, timer)
        if set(per_cpu) != set(range(cpus)):
            raise smoke.SmokeError(f"missing or unexpected CPU counters: {per_cpu}")
        parked = [tuple(map(int, m.groups())) for line in lines if
                  (m := re.fullmatch(rb"Keruba SMP parked=(\d+) migrations=(\d+) overlap_ns=(\d+)", line))]
        if len(parked) != 1 or parked[0][0] != cpus - 1 or min(parked[0][1:]) <= 0:
            raise smoke.SmokeError(f"invalid parking, migration or overlap counters: {parked}")


def selftest():
    linux = (b"[ 0.1] SMP: Total of 2 processors activated.\n"
             b"smp-ok\nsmp-status=0\n[ 1.0] reboot: Power down\n")
    keruba = (b"Keruba SMP online=2\nKeruba SMP cpu=0 runs=1 timer=1\n"
              b"Keruba SMP cpu=1 runs=2 timer=2\nsmp-ok\nsmp-status=0\n"
              b"Keruba SMP parked=1 migrations=1 overlap_ns=2\nKeruba power down\n")
    check_result(linux, b"", 0, 2, True)
    check_result(keruba, b"", 0, 2, False)
    for altered in (keruba.replace(b"timer=1", b"timer=0"),
                    keruba.replace(b"cpu=1", b"cpu=0"),
                    keruba.replace(b"parked=1", b"parked=0"),
                    keruba.replace(b"migrations=1", b"migrations=0"),
                    keruba.replace(b"overlap_ns=2", b"overlap_ns=0"),
                    keruba.replace(b"smp-status=0", b"smp-status=1"),
                    keruba.replace(b"Keruba power down", b"smp-poweroff-failed\nKeruba power down")):
        try:
            check_result(altered, b"", 0, 2, False)
        except smoke.SmokeError:
            continue
        raise smoke.SmokeError("result parser accepted a planted mismatch")
    print("SMP result parser selftest passed")


def build_probe(out: Path, clang: str, linker: str):
    sources = ("guest-start.S", "smp.c")
    objects = []
    for source in sources:
        obj = out / (source + ".o")
        subprocess.run([clang, *ref.COMPILE, "-c", str(ROOT / "compat/smoke" / source),
                        "-o", str(obj)], check=True)
        objects.append(str(obj))
    binary = out / "smp.elf"
    subprocess.run([linker, *ref.LINK, *objects, "-o", str(binary)], check=True)
    ref.elf_inventory(binary)
    return binary


def archive(out: Path, probe: Path, busybox: Path):
    E = ref.Entry
    entries = [
        E("bin", stat.S_IFDIR | 0o755),
        E("dev", stat.S_IFDIR | 0o755),
        E("bin/busybox", stat.S_IFREG | 0o755, busybox.read_bytes()),
        E("bin/sh", stat.S_IFLNK | 0o777, b"busybox"),
        E("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        E("dev/null", stat.S_IFCHR | 0o666, major=1, minor=3),
        E("smp", stat.S_IFREG | 0o755, probe.read_bytes()),
        E("init", stat.S_IFREG | 0o755,
          b"#!/bin/sh\n/smp\nstatus=$?\necho smp-status=$status\n"
          b"/bin/busybox poweroff -f\necho smp-poweroff-failed\nexit 1\n"),
    ]
    result = out / "initramfs.cpio"
    result.write_bytes(ref.pack_newc(entries))
    return result


def snapshot(source: Path, destination: Path, expected=None):
    source = source.resolve(strict=True)
    before = ref.digest(source)
    if expected and before != expected:
        raise smoke.SmokeError(f"{source}: sha256 {before}, expected {expected}")
    shutil.copyfile(source, destination)
    if ref.digest(destination) != before or ref.digest(source) != before:
        raise smoke.SmokeError(f"fixture changed while copying: {source}")
    return before


def run(args, out: Path):
    qemu = smoke.executable(args.qemu)
    version = subprocess.check_output([qemu, "--version"], text=True).splitlines()[0]
    if re.match(r"^QEMU emulator version " + re.escape(ref.QEMU_VERSION) + r"(?:\s|$)", version) is None:
        raise smoke.SmokeError(f"QEMU must be {ref.QEMU_VERSION}; got {version}")
    clang = smoke.executable(args.clang)
    linker = smoke.executable(args.linker) if args.linker else smoke.linker_for(smoke.executable("rustc"))
    linux = out / "linux.Image"
    busybox = out / "busybox"
    linux_hash = snapshot(args.image, linux, ref.LINUX_IMAGE_SHA)
    busybox_hash = snapshot(args.busybox, busybox, ref.BUSYBOX_SHA)
    kernels = [("linux", linux, True)]
    kernel_hash = None
    if not args.linux_only:
        kernel = out / "keruba.Image"
        kernel_hash = snapshot(args.kernel, kernel)
        kernels.append(("keruba", kernel, False))
    probe = build_probe(out, clang, linker)
    initramfs = archive(out, probe, busybox)
    metadata = {"qemu": version, "linux_sha256": linux_hash, "busybox_sha256": busybox_hash,
                "keruba_sha256": kernel_hash, "probe_sha256": ref.digest(probe),
                "archive_sha256": ref.digest(initramfs), "cases": {}}
    failures = []
    for name, image, is_linux in kernels:
        for cpus in (2, 3, 4):
            case_name = f"{name}-{cpus}"
            case = out / case_name
            case.mkdir()
            command = ref.qemu_command(qemu, image, initramfs)
            command[command.index("-smp") + 1] = str(cpus)
            command[command.index("tcg,thread=single")] = "tcg,thread=multi"
            record = {"command": command}
            try:
                raw, stderr, status = smoke.boot(command, args.timeout, case)
                record.update(qemu_status=status, serial_sha256=sha256(raw).hexdigest())
                check_result(raw, stderr, status, cpus, is_linux)
                record["result"] = "pass"
                print(f"PASS {case_name}", flush=True)
            except (smoke.SmokeError, OSError) as error:
                record.update(result="fail", error=str(error))
                failures.append(case_name)
                print(f"FAIL {case_name}: {error}", file=sys.stderr, flush=True)
            metadata["cases"][case_name] = record
            (out / "results.json").write_text(json.dumps(metadata, indent=2) + "\n")
    if failures:
        raise smoke.SmokeError("failed cases: " + ", ".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--image", type=Path, help="pinned Linux 6.12.121 Image")
    parser.add_argument("--busybox", type=Path, help="pinned static AArch64 BusyBox")
    parser.add_argument("--kernel", type=Path, help="Keruba raw Image")
    parser.add_argument("--out", type=Path, help="fresh directory for retained evidence")
    parser.add_argument("--qemu", default="qemu-system-aarch64")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--linker", help="override rust-lld path")
    parser.add_argument("--timeout", type=float, default=30, help="per-boot timeout in seconds (default: 30)")
    parser.add_argument("--linux-only", action="store_true", help="run reference cases without Keruba")
    parser.add_argument("--selftest", action="store_true", help="test result parser without fixtures or QEMU")
    args = parser.parse_args()
    try:
        if args.selftest:
            selftest()
            return 0
        if not args.image or not args.busybox or not args.out or (not args.linux_only and not args.kernel):
            parser.error("--image, --busybox and --out are required; --kernel is required unless --linux-only")
        if args.timeout <= 0:
            raise smoke.SmokeError("timeout must be positive")
        out = args.out.resolve()
        out.mkdir(parents=True, exist_ok=False)
        run(args, out)
        print(f"evidence: {out}")
        return 0
    except (smoke.SmokeError, OSError, subprocess.SubprocessError, ValueError) as error:
        print(f"linux SMP: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
