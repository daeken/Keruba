#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Measure known ABI differences on the default initramfs profile."""

import argparse
from dataclasses import dataclass
from datetime import datetime, timezone
import hashlib
import math
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
RUNNER = HERE.parent / "blocking/check.py"
PAIRED = runpy.run_path(str(RUNNER))
digest = PAIRED["digest"]
write_json = PAIRED["write_json"]

PROFILE = "initramfs"
SCHEMA = "keruba-known-differences/2"
ORIGINAL = {"date": "2026-12-31", "revision": "1ff99ef06f60d3a1524ddeb072db69b319b83d67"}
LAST_ACCEPTED = {"date": "2027-01-01", "revision": "d6b2b82d9c8506de1df241c78c5eed928808f52a"}
# Keep the original outcomes replayable. New differences stay open until
# a paired run on each ABI has been reviewed and its ID added here.
RETIRED = frozenset({"KD-001", "KD-002", "KD-003"})
BUILD = ROOT / "scripts/linux_build.sh"
BUILD_INPUTS = (".cargo", "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "kernel", "crates",
                "scripts/linux_build.sh", "scripts/rust_tools.py")


@dataclass(frozen=True)
class Difference:
    id: str
    record: str
    linux: int
    keruba: int
    owner: str
    retirement: str


DIFFERENCES = (
    Difference("KD-001", "rlimit_data_query", 0, -95, "system/limits",
               "prlimit64(RLIMIT_DATA) returns success and an ordered soft/hard pair on both ABIs."),
    Difference("KD-002", "rlimit_stack_change", 0, -1, "system/limits",
               "A reduced RLIMIT_STACK soft limit reads back correctly, and the original pair can be restored on both ABIs."),
    Difference("KD-003", "shared_anon_fork", 0, -95, "vm/shared",
               "The default profile shares a writable anonymous page through fork on both ABIs."),
)
SUITE = PAIRED["Suite"](__doc__, HERE / "probe.c", SCHEMA, b"GAPS v1 ",
                        {case.record: case.linux for case in DIFFERENCES})


def classify(boots, *, retired=RETIRED):
    groups = {guest: [boot.get("cases", {}) for boot in boots if boot["guest"] == guest]
              for guest in ("linux", "keruba")}
    results = {}
    for case in DIFFERENCES:
        linux = [record.get(case.record) for record in groups["linux"]]
        keruba = [record.get(case.record) for record in groups["keruba"]]
        if set(linux) != {case.linux}:
            status = "reference-error"
        elif not keruba or None in keruba or len(keruba) != len(linux):
            status = "observation-error"
        elif case.id in retired:
            status = "match" if set(keruba) == {case.linux} else "regression"
        elif set(keruba) == {case.keruba}:
            status = "known-difference"
        elif set(keruba) == {case.linux}:
            status = "unexpected-pass"
        else:
            status = "changed-failure"
        results[case.id] = {"record": case.record, "owner": case.owner, "retirement": case.retirement,
                            "expected_linux": case.linux,
                            "expected_keruba": case.linux if case.id in retired else case.keruba,
                            "observed_linux": linux, "observed_keruba": keruba, "status": status}
    return results


def outcome(cases, changed_inputs):
    statuses = {case["status"] for case in cases.values()}
    if changed_inputs or "observation-error" in statuses:
        return "observation-error", 2
    if "reference-error" in statuses:
        return "reference-error", 2
    if not statuses or statuses - {"known-difference", "match"}:
        return "review-needed", 1
    return "accepted", 0


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def kernel_sources():
    files = git("ls-files", "-z", "--cached", "--others", "--exclude-standard", "--", *BUILD_INPUTS)
    fingerprint = hashlib.sha256()
    for name in sorted(set(files.split(b"\0")) - {b""}):
        path = ROOT / name.decode(errors="surrogateescape")
        content = digest(path) if path.is_file() else "missing"
        fingerprint.update(name + b"\0" + content.encode("ascii") + b"\n")
    return {"git_revision": git("rev-parse", "HEAD").decode().strip(),
            "build_inputs_sha256": fingerprint.hexdigest()}


def build_kernel(directory, arch):
    command = [str(BUILD), *(["--x86_64"] if arch == "x86_64" else [])]
    before = kernel_sources()
    built = Path(subprocess.check_output(command, cwd=ROOT, text=True).strip())
    image = directory / ("keruba.elf" if arch == "x86_64" else "keruba.Image")
    shutil.copyfile(built, image)
    if kernel_sources() != before:
        raise ValueError("kernel source changed during the build")
    builder_path = os.pathsep.join((str(Path.home() / ".cargo/bin"), os.environ.get("PATH", os.defpath)))
    rustc = shutil.which("rustc", path=builder_path)
    if rustc is None:
        raise FileNotFoundError("rustc is unavailable on the build path")
    version = subprocess.check_output([rustc, "--version"], cwd=ROOT, text=True).strip()
    return image, {**before, "command": command, "features": ["image"],
                   "rustc": version}


def run(args):
    x86 = args.arch == "x86_64"
    oracle = Path.home() / "keruba-oracle"
    default = oracle / ("x86_64/guestbin/bzImage" if x86 else "6.12.121/out/Image")
    linux = (args.linux or default).expanduser().resolve(strict=True)
    pinned = PAIRED["x86_tools"]()["LINUX_SHA"] if x86 else PAIRED["arm_tools"]()["LINUX_IMAGE_SHA"]
    if digest(linux) != pinned:
        raise ValueError(f"wrong pinned Linux 6.12.121 reference image: {linux}")
    qemu = PAIRED["executable"](args.qemu or f"qemu-system-{args.arch}")
    directory = PAIRED["fresh"](args.out)
    keruba, source = build_kernel(directory, args.arch)
    fixture = directory / "fixture"
    compiler = argparse.Namespace(out=fixture, arch=args.arch, profile=PROFILE,
                                  clang=args.clang, linker=args.linker)
    PAIRED["build"](compiler, suite=SUITE)
    payload = fixture / "initramfs.cpio"
    commands = {guest: PAIRED["command"](qemu, kernel, payload, args.arch, PROFILE, 1, args.accel)
                for guest, kernel in (("linux", linux), ("keruba", keruba))}
    linux_command = commands["linux"]
    if not x86:
        linux_command[linux_command.index("-append") + 1] += " quiet"
    smoke = ROOT / ("compat/x86_64/smoke" if x86 else "compat/smoke")
    paths = {"linux": linux, "keruba": keruba, "payload": payload, "qemu": Path(qemu),
             "comparator": Path(__file__), "paired_runner": RUNNER, "probe": SUITE.source,
             "raw_call_header": smoke / "raw-call.h", "guest_build": fixture / "build.json"}
    inputs = {name: {"path": str(path), "sha256": digest(path)} for name, path in paths.items()}
    if inputs["linux"]["sha256"] != pinned:
        raise ValueError(f"Linux reference image changed before the first boot: {linux}")
    report = {
        "schema": SCHEMA, "last_accepted_at": LAST_ACCEPTED,
        "tested_on_this_build": {"utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
                                 "keruba_source": source, "inputs": inputs},
        "arch": args.arch, "profile": PROFILE, "cpus": 1, "boots_per_kernel": args.boots,
        "timeout_seconds": args.timeout, "linux_version": "6.12.121",
        "machine": linux_command[linux_command.index("-machine") + 1],
        "accelerator": linux_command[linux_command.index("-accel") + 1],
        "qemu_version": PAIRED["version"](qemu), "boots": [], "result": "incomplete",
    }
    output = directory / "manifest.json"
    write_json(output, report)
    for guest, command in commands.items():
        for index in range(1, args.boots + 1):
            name = f"{guest}-{index}"
            capture = PAIRED["boot"](directory / name, command, guest, args.timeout, suite=SUITE)
            report["boots"].append({"name": name, **capture})
            write_json(output, report)
    cases = classify(report["boots"])
    changed = [name for name, path in paths.items()
               if not path.is_file() or digest(path) != inputs[name]["sha256"]]
    result, status = outcome(cases, changed)
    report.update(cases=cases, changed_inputs=changed, result=result)
    write_json(output, report)
    for case_id, case in cases.items():
        print(f"{case_id} {case['status']} {case['record']}: Linux {case['observed_linux']}, "
              f"Keruba {case['observed_keruba']}")
    for capture in report["boots"]:
        error = capture.get("error") or capture.get("probe_failure")
        if error:
            print(f"{capture['name']}: {error}", file=sys.stderr)
    print(f"{result}: {output}")
    return status


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=PAIRED["ARCHES"], required=True)
    parser.add_argument("--out", type=Path, required=True, help="fresh evidence directory")
    parser.add_argument("--linux", type=Path, help="pinned Linux reference image path")
    parser.add_argument("--qemu", help="QEMU executable override")
    parser.add_argument("--accel", choices=("kvm", "tcg"), help="x86-64 accelerator")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--linker")
    parser.add_argument("--boots", type=int, choices=(1, 2), default=2)
    parser.add_argument("--timeout", type=float, default=60, help="maximum seconds per boot")
    args = parser.parse_args(argv)
    if args.accel and args.arch != "x86_64":
        parser.error("--accel is for the x86-64 launcher")
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout must be positive and finite")
    try:
        return run(args)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(2, f"known differences: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
