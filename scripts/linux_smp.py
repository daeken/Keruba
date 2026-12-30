#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the same SMP archive on pinned Linux and Keruba under QEMU MTTCG.

Example:
  python3 -B scripts/linux_smp.py --image ~/keruba-oracle/6.12.121/out/Image \\
    --busybox ~/keruba-oracle/m4-busybox/build/busybox \\
    --kernel target/linux/image/Image --out /tmp/keruba-smp-evidence

The fresh directory retains binaries, commands and raw logs for every boot.
--linux-only runs the reference cases. --selftest exercises the result parser.
"""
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
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[1]
smoke = SimpleNamespace(**runpy.run_path(str(ROOT / "scripts/linux_smoke.py")))
ref = smoke.reference
PROBES = ("smp", "smp-context", "smp-lifetime", "smp-job-control", "smp-times", "smp-stop")
COUNTS = (2, 3, 4)
INIT = b"""#!/bin/sh
/smp
echo smp-status=$?
/smp-context
echo smp-context-status=$?
/smp-lifetime
echo smp-lifetime-status=$?
/smp-job-control
echo smp-job-control-status=$?
/smp-times
echo smp-times-status=$?
/smp-stop
echo smp-poweroff-failed
/bin/busybox poweroff -f
exit 1
"""
MARKERS = (
    b"smp-ok", b"smp-status=0", b"smp-context-ok", b"smp-context-status=0",
    b"smp-lifetime-ok", b"smp-lifetime-status=0", b"smp-job-control-ok", b"smp-job-control-status=0",
    b"smp-times-ok", b"smp-times-status=0", b"smp-stop-ready",
)


def check_result(raw: bytes, stderr: bytes, status: int, cpus: int, linux: bool):
    if status != 0 or stderr:
        raise smoke.SmokeError(f"QEMU status {status}, stderr {stderr!r}")
    lines = raw.splitlines()
    if tuple(line for line in lines if line.startswith(b"smp-")) != MARKERS:
        raise smoke.SmokeError("unexpected guest markers, order or status")
    if linux:
        activated = re.compile(rb".*SMP: Total of (\d+) processors activated\.")
        counts = [int(m.group(1)) for line in lines if (m := activated.fullmatch(line))]
        if counts != [cpus]:
            raise smoke.SmokeError(f"Linux activated processor counts {counts}, expected {cpus}")
        if re.fullmatch(rb"\[\s*[0-9.]+\] reboot: Power down", lines[-1]) is None:
            raise smoke.SmokeError("Linux did not end with power down")
        if any(bad in raw for bad in (b"Kernel panic", b"Oops:", b"BUG:", b"Call trace:")):
            raise smoke.SmokeError("unexpected Linux kernel diagnostic")
        return {"online": cpus}

    # Kernel diagnostics are LF-terminated. The terminal supplies CRLF
    # for guest output. Require the entire startup, output and shutdown.
    pattern = (smoke.BOOT
               + rb"Keruba MMU A=(\d+) B=(\d+) reissued=(\d+) stale=denied zero=4096\n"
               + rb"Keruba EL0 /init entry=0x[0-9a-f]+ sp=0x[0-9a-f]+\n"
               + f"Keruba SMP online={cpus}\n".encode()
               + b"".join(line + b"\r\n" for line in MARKERS)
               + rb"Keruba SMP outstanding_at_stop=(\d+)\n"
               + b"".join(f"Keruba SMP cpu={cpu} ".encode() + rb"runs=(\d+) timer=(\d+)\n"
                          for cpu in range(cpus))
               + rb"Keruba SMP parked=(\d+) migrations=(\d+) overlap_ns=(\d+)\n"
               + rb"Keruba MMU drained=(\d+) frame=(\d+) old=(\d+) new=(\d+) zero=4096\n"
               + smoke.POST)
    match = re.fullmatch(pattern, raw)
    if not match:
        raise smoke.SmokeError("startup, guest output or shutdown differs from the SMP contract")
    first, second, reused, pending, *counters = map(int, match.groups())
    per_cpu = [{"runs": counters[i], "timer": counters[i + 1]} for i in range(0, 2 * cpus, 2)]
    parked, moves, overlap, retired, frame, old, new = counters[2 * cpus:]
    if any(not 0 < cpu["timer"] <= cpu["runs"] for cpu in per_cpu):
        raise smoke.SmokeError(f"invalid per-CPU entry or timer counters {per_cpu}")
    if parked != cpus - 1 or pending > parked or not moves or not overlap:
        raise smoke.SmokeError("parking, migration or overlap evidence is missing")
    if (first == second or first != reused or max(first, second, frame) >= 16384
            or not 0 < old < new or not retired):
        raise smoke.SmokeError("wrong frame reuse or lease order")
    return {"online": cpus, "per_cpu": per_cpu, "parked": parked, "outstanding_at_stop": pending,
            "migrations": moves, "overlap_ns": overlap, "retired": retired,
            "frame": frame, "old_lease": old, "fresh_lease": new}


def selftest():
    output = b"".join(line + b"\r\n" for line in MARKERS)
    linux = (b"[ 0.1] SMP: Total of 2 processors activated.\n" + output
             + b"[ 1.0] reboot: Power down\n")
    keruba = (b"Keruba arm64 / FDT 0x48200000\nKeruba initrd 0x48000000..0x48143200, 16384 frames\n"
              b"Keruba MMU A=0 B=1 reissued=0 stale=denied zero=4096\n"
              b"Keruba EL0 /init entry=0x400078 sp=0x3feffe90\nKeruba SMP online=2\n" + output
              + b"Keruba SMP outstanding_at_stop=1\nKeruba SMP cpu=0 runs=1 timer=1\n"
              b"Keruba SMP cpu=1 runs=2 timer=2\nKeruba SMP parked=1 migrations=1 overlap_ns=2\n"
              b"Keruba MMU drained=9 frame=0 old=2 new=3 zero=4096\nKeruba power down\n")
    check_result(linux, b"", 0, 2, True)
    check_result(keruba, b"", 0, 2, False)
    for before, after in (
        (b"timer=1", b"timer=0"), (b"timer=2", b"timer=3"), (b"cpu=1", b"cpu=0"),
        (b"parked=1", b"parked=0"), (b"migrations=1", b"migrations=0"),
        (b"overlap_ns=2", b"overlap_ns=0"), (b"at_stop=1", b"at_stop=2"),
        (b"new=3", b"new=2"), (b"reissued=0", b"reissued=1"),
        (b"smp-status=0", b"smp-status=1"), (b"smp-lifetime-ok\r\n", b""),
        (b"smp-context-status=0", b"smp-context-status=17"), (b"smp-context-ok\r\n", b""),
        (b"smp-job-control-status=0", b"smp-job-control-status=1"), (b"smp-job-control-ok\r\n", b""),
        (b"smp-times-status=0", b"smp-times-status=1"), (b"smp-times-ok\r\n", b""),
        (b"smp-stop-ready", b"smp-stop-ready\r\nsmp-stop-ready"),
        (b"Keruba power down", b"smp-poweroff-failed"),
    ):
        try:
            check_result(keruba.replace(before, after), b"", 0, 2, False)
        except smoke.SmokeError:
            continue
        raise smoke.SmokeError(f"result parser accepted altered {before!r}")
    print("SMP result parser selftest passed")


def build_probes(out: Path, clang: str, linker: str):
    for source in ["guest-start.S", "smp-registers.S"] + [name + ".c" for name in PROBES]:
        subprocess.run([clang, *ref.COMPILE, "-c", str(ROOT / "compat/smoke" / source),
                        "-o", str(out / (source + ".o"))], check=True)
    for name in PROBES:
        binary = out / (name + ".elf")
        objects = [out / "guest-start.S.o", out / (name + ".c.o")]
        if name == "smp-context":
            objects.append(out / "smp-registers.S.o")
        subprocess.run([linker, *ref.LINK, *map(str, objects), "-o", str(binary)], check=True)
        ref.elf_inventory(binary)


def archive(out: Path):
    E = ref.Entry
    entries = [
        E("bin", stat.S_IFDIR | 0o755),
        E("dev", stat.S_IFDIR | 0o755),
        E("bin/busybox", stat.S_IFREG | 0o755, (out / "busybox").read_bytes()),
        E("bin/sh", stat.S_IFLNK | 0o777, b"busybox"),
        E("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        E("dev/null", stat.S_IFCHR | 0o666, major=1, minor=3),
        E("init", stat.S_IFREG | 0o755, INIT),
    ]
    entries.extend(E(name, stat.S_IFREG | 0o755, (out / (name + ".elf")).read_bytes()) for name in PROBES)
    return ref.pack_newc(entries)


def qemu_command(qemu, image, initramfs, cpus, network):
    if network:
        driver = runpy.run_path(str(ROOT / "compat/dropbear/run-ssh-reference.py"))
        command = driver["qemu_command"](qemu, image, str(initramfs), None, None, cpus=cpus)
    else:
        shell = runpy.run_path(str(ROOT / "scripts/linux_shell.py"))
        command = shell["qemu_command"](qemu, image, initramfs, cpus=cpus)
    command[command.index("-append") + 1] += " keruba.audit=memory"
    return command


def cases(paired, network):
    profiles = [("linux", "linux", True, False)]
    if paired:
        profiles.append(("keruba", "keruba", False, False))
    if network:
        profiles.extend([("linux-network", "linux", True, True),
                         ("keruba-network", "network", False, True)])
    for profile, image, linux, net in profiles:
        for cpus in COUNTS:
            yield f"{profile}-{cpus}", image + ".Image", linux, net, cpus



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
    kernels = {"linux.Image": linux_hash}
    if not args.linux_only:
        kernels["keruba.Image"] = snapshot(args.kernel, out / "keruba.Image")
    if args.network_kernel:
        kernels["network.Image"] = snapshot(args.network_kernel, out / "network.Image")
    build_probes(out, clang, linker)
    initramfs = out / "initramfs.cpio"
    initramfs.write_bytes(archive(out))
    metadata = {"qemu": version, "qemu_sha256": ref.digest(Path(qemu)), "kernels": kernels,
                "busybox_sha256": busybox_hash, "runner_sha256": ref.digest(Path(__file__)),
                "probes": {name: ref.digest(out / (name + ".elf")) for name in PROBES},
                "archive_sha256": ref.digest(initramfs), "cases": {}}
    failures = []
    for case_name, name, is_linux, net, cpus in cases(not args.linux_only, bool(args.network_kernel)):
        case = out / case_name
        case.mkdir()
        image = out / name
        command = qemu_command(qemu, image, initramfs, cpus, net)
        record = {"command": command}
        try:
            if ref.digest(image) != kernels[name] or ref.digest(initramfs) != metadata["archive_sha256"]:
                raise smoke.SmokeError("kernel or archive changed during run")
            raw, stderr, status = smoke.boot(command, args.timeout, case)
            record.update(qemu_status=status, serial_sha256=sha256(raw).hexdigest())
            record["observed"] = check_result(raw, stderr, status, cpus, is_linux)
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
    parser.add_argument("--network-kernel", type=Path, help="also compare the VirtIO build and Linux with those devices")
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
        if args.network_kernel and args.linux_only:
            parser.error("--network-kernel requires a paired run")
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
