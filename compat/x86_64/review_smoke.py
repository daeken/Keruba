#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Review a complete x86-64 smoke capture, including paired SMP on 2–4 CPUs."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import runpy
import sys
from types import SimpleNamespace

HERE = Path(__file__).resolve().parent
RUNNER = HERE / "check_smoke.py"
CHECK = runpy.run_path(str(RUNNER))
PROFILE = CHECK["linux_x86"]
SCHEMA = "keruba-x86-smoke-review/1"
CAPTURE_SCHEMA = "keruba-x86-smoke/1"
BOOT_FILES = {"serial.bin", "qemu-stderr.bin"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def read_file(path, *, limit=None):
    require(path.is_file() and not path.is_symlink(), f"missing or invalid artifact: {path}")
    if limit is not None:
        require(path.stat().st_size <= limit, f"artifact exceeds {limit} bytes: {path}")
    return path.read_bytes()


def input_snapshots(out, recorded, profile):
    kernels = {"keruba.elf"}
    if profile.cpus > 1:
        kernels.add("linux.bzImage")
    require(set(recorded["kernels"]) == kernels,
            "expected Keruba and, for SMP, the pinned Linux kernel")
    actual = {}
    for filename in sorted(kernels):
        data = read_file(out / filename)
        actual[filename] = sha256(data).hexdigest()
        if filename == "keruba.elf":
            require(CHECK["elf_info"](data, filename).pvh, "Keruba kernel is missing its Xen PVH note")
        else:
            require(actual[filename] == PROFILE.LINUX_SHA, "Linux snapshot differs from the x86-64 pin")
    require(recorded["kernels"] == actual, "kernel digest differs from the capture")

    directory = out / "probes"
    require(directory.is_dir() and not directory.is_symlink(), "missing probe snapshots")
    busybox = directory / "busybox"
    busybox_data = read_file(busybox)
    require(sha256(busybox_data).hexdigest() == PROFILE.BUSYBOX_SHA == recorded["busybox_sha256"],
            "expected the pinned x86-64 BusyBox snapshot")
    require(not CHECK["elf_info"](busybox_data, busybox).pvh, "expected userspace BusyBox ELF")

    native = tuple(runpy.run_path(str(HERE / "smoke/build.py"))["PROGRAMS"])
    names = native
    if profile.cpus > 1:
        smp = tuple(runpy.run_path(str(HERE / "smp/build.py"))["PROBES"])
        require(smp == CHECK["smp"].PROBES, "native SMP builder differs from the shared SMP archive")
        names += smp
    expected = {f"{name}.elf" for name in names}
    require(set(recorded["probes"]) == expected == {path.name for path in directory.glob("*.elf")},
            "incomplete or unexpected native probe snapshots")
    probes = {}
    for name in names:
        filename = f"{name}.elf"
        data = read_file(directory / filename)
        require(sha256(data).hexdigest() == recorded["probes"][filename],
                f"{filename}: digest differs from the capture")
        require(not CHECK["elf_info"](data, filename).pvh, f"{filename}: expected userspace ELF")
        if name in native:
            probes[name] = data
    return actual, probes, busybox


def case_archive(directory, case):
    if case.archive is None:
        return None
    digest = sha256(case.archive).hexdigest()
    path = directory / f"{digest}.cpio"
    require(read_file(path, limit=len(case.archive)) == case.archive,
            f"{case.name}: archive differs from the reconstructed fixture")
    return digest


def review_boot(out, case, record, command, kernel_digest, archive_digest):
    name = case.name
    require(record["command"] == command, f"{name}: command differs from the expected q35 profile")
    require(record["kernel_sha256"] == kernel_digest and record["archive_sha256"] == archive_digest,
            f"{name}: recorded kernel or archive digest differs")
    inputs = [data.hex() for _, data in case.drive]
    require(record["serial_input_hex"] == inputs, f"{name}: recorded serial input differs")
    require(record["result"] == "pass" and type(record["qemu_status"]) is int and record["qemu_status"] == 0,
            f"{name}: expected a successful QEMU exit")
    folder = out / name
    require(folder.is_dir() and not folder.is_symlink() and {path.name for path in folder.iterdir()} == BOOT_FILES,
            f"{name}: missing or unexpected boot logs")
    raw = read_file(folder / "serial.bin", limit=CHECK["smoke"].LIMIT)
    stderr = read_file(folder / "qemu-stderr.bin", limit=CHECK["smoke"].LIMIT)
    require(not stderr and type(record["stderr_bytes"]) is int and record["stderr_bytes"] == 0,
            f"{name}: unexpected QEMU stderr")
    digest = sha256(raw).hexdigest()
    require(type(record["serial_bytes"]) is int and record["serial_bytes"] == len(raw)
            and record["serial_sha256"] == digest, f"{name}: serial length or digest differs")
    try:
        observed = case.check(raw)
    except CHECK["SmokeError"] as error:
        raise ValueError(f"{name}: {error}") from error
    require(json.dumps(observed, sort_keys=True) == json.dumps(record["observed"], sort_keys=True),
            f"{name}: saved observation differs from the serial log")
    return {
        "guest": "linux" if case.linux else "keruba",
        "archive_sha256": archive_digest,
        "serial_sha256": digest,
        "observed": observed,
    }


def review(out: Path):
    """Recompute the observations from the retained files and current oracles."""
    out = out.expanduser().resolve(strict=True)
    results = read_file(out / "results.json")
    recorded = json.loads(results)
    require(recorded["schema"] == CAPTURE_SCHEMA, "expected an x86-64 smoke capture")
    runner_digest = CHECK["ref"].digest(RUNNER)
    require(recorded["runner_sha256"] == runner_digest, "capture runner differs from this checkout")
    cpus, accel, network = (recorded[key] for key in ("cpus", "accel", "network"))
    require(type(cpus) is int and 1 <= cpus <= 4 and accel in ("kvm", "tcg") and type(network) is bool,
            "invalid capture CPU, accelerator or network profile")
    profile = SimpleNamespace(cpus=cpus, accel=accel, network=network)
    version, qemu_digest = recorded["qemu_version"], recorded["qemu_sha256"]
    require(re.fullmatch(r"QEMU emulator version \S+(?: .+)?", version)
            and re.fullmatch(r"[0-9a-f]{64}", qemu_digest), "invalid recorded QEMU identity")

    kernels, probes, busybox = input_snapshots(out, recorded, profile)
    cases = CHECK["probe_cases"](probes, cpus)
    cases.extend(CHECK["busybox_cases"](busybox.parent, busybox, cpus=cpus, linux=cpus > 1))
    runs = recorded["cases"]
    require(set(runs) == {case.name for case in cases}, "incomplete or unexpected smoke cases")

    # All launch records share one absolute origin. Replay their argument
    # construction there and read the hashed artifacts from this directory.
    first = runs["fixture"]["command"]
    require(isinstance(first, list) and first.count("-kernel") == 1 and
            first.index("-kernel") + 1 < len(first), "missing initial QEMU launch record")
    qemu = first[0]
    origin = Path(first[first.index("-kernel") + 1]).parent
    require(origin.is_absolute() and Path(qemu).is_absolute(), "expected absolute capture paths")
    archives = out / "archives"
    require(archives.is_dir() and not archives.is_symlink(), "missing archive snapshots")
    reviewed = {}
    archive_files = set()
    for case in cases:
        kernel = "linux.bzImage" if case.linux else "keruba.elf"
        digest = case_archive(archives, case)
        archive = None
        if digest is not None:
            filename = f"{digest}.cpio"
            archive = origin / "archives" / filename
            archive_files.add(filename)
        command = CHECK["guest_command"](qemu, origin / kernel, archive, profile, case.cmdline)
        reviewed[case.name] = review_boot(out, case, runs[case.name], command, kernels[kernel], digest)
    require({path.name for path in archives.iterdir()} == archive_files, "unexpected archive snapshots")
    linux_count = sum(case.linux for case in cases)
    return {
        "schema": SCHEMA,
        "results_sha256": sha256(results).hexdigest(),
        "runner_sha256": runner_digest,
        "cpus": cpus,
        "accel": accel,
        "network": network,
        "qemu_version": version,
        "qemu_sha256": qemu_digest,
        "busybox_sha256": PROFILE.BUSYBOX_SHA,
        "kernels": kernels,
        "counts": {"cases": len(reviewed), "keruba": len(reviewed) - linux_count, "linux": linux_count},
        "cases": reviewed,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="directory from check_smoke.py")
    try:
        report = review(parser.parse_args(argv).directory)
    except (CHECK["SmokeError"], OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, f"Incomplete or inconsistent x86-64 smoke evidence: {error}\n")
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
