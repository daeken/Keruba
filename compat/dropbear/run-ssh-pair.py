#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot one private Dropbear archive twice per kernel and compare SSH observations."""

import argparse
from copy import copy
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys

HERE = Path(__file__).resolve().parent
REFERENCE = HERE / "run-ssh-reference.py"
DRIVER = runpy.run_path(str(REFERENCE))
RunError = DRIVER["RunError"]
COMPARE_FILES = (
    "ssh-unauthorized-stdout.bin", "ssh-unauthorized-stderr.bin",
    "ssh-stdout.bin", "ssh-stderr.bin",
    "ssh-bulk-stdout.bin", "ssh-bulk-stderr.bin",
    "ssh-pty-transcript.bin", "ssh-pty-stderr.bin",
)
SESSION_STATUS = (("unauthorized", 255), ("command", 37), ("bulk", 0), ("pty", 23))
FORWARD = re.compile(
    r"user,id=net0,restrict=on,ipv6=off,hostfwd=tcp:127\.0\.0\.1:([0-9]+)-10\.0\.2\.15:22"
)


def write_manifest(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def launch_profile(argv):
    profile = list(argv)
    for flag in ("-kernel", "-serial"):
        profile[profile.index(flag) + 1] = "<run input>"
    position = profile.index("-netdev") + 1
    match = FORWARD.fullmatch(profile[position])
    if match is None or not 1 <= int(match[1]) <= 65535:
        raise RunError("QEMU launch has an unexpected host-forward rule")
    start, end = match.span(1)
    item = profile[position]
    profile[position] = item[:start] + "<port>" + item[end:]
    return profile


def launch_differences(reference, candidate):
    if len(reference) != len(candidate) or launch_profile(reference) != launch_profile(candidate):
        raise RunError("QEMU launches differ outside the kernel, serial file and loopback port")
    return [
        {"position": i, "option": reference[i - 1], "reference": before, "candidate": after}
        for i, (before, after) in enumerate(zip(reference, candidate))
        if before != after
    ]


def check_boot(results, boot, guest):
    observed = tuple((item["name"], item["status"]) for item in results["sessions"])
    if observed != SESSION_STATUS or any(item.get("result") != "pass" for item in results["sessions"]):
        raise RunError("SSH sessions did not all reach their expected statuses")
    if results["qemu_exit_before_cleanup"] != 0 or not results["poweroff"].get("graceful"):
        raise RunError("guest did not record graceful poweroff before QEMU exit 0")
    authority = b"reboot: Power down" if guest == "linux" else b"Keruba power down"
    serial = (boot / "serial.log").read_bytes().splitlines()
    if guest == "linux":
        match = rb"\[\s*[0-9]+\.[0-9]+\] " + authority
    else:
        match = authority
    authority_lines = [index for index, line in enumerate(serial) if re.fullmatch(match, line)]
    if len(authority_lines) != 1:
        raise RunError(f"{guest} serial lacks its unique shutdown authority")
    if serial.count(b"KERUBA-SSH v1 poweroff requested") != 1:
        raise RunError("serial lacks its unique authenticated poweroff request")
    if serial.index(b"KERUBA-SSH v1 poweroff requested") >= authority_lines[0]:
        raise RunError("serial shutdown authority preceded its authenticated request")
    return {name: (boot / name).read_bytes() for name in COMPARE_FILES}


def compare_raw(baseline, actual):
    differences = []
    for name in COMPARE_FILES:
        expected, observed = baseline[name], actual[name]
        if expected == observed:
            continue
        common = next(
            (index for index, (left, right) in enumerate(zip(expected, observed)) if left != right),
            min(len(expected), len(observed)),
        )
        differences.append({
            "file": name, "first_difference": common,
            "reference_bytes": len(expected), "candidate_bytes": len(observed),
            "reference_byte": expected[common:common + 1].hex(),
            "candidate_byte": observed[common:common + 1].hex(),
        })
    return differences


def run(args, out, manifest):
    image = args.linux
    expected_linux = DRIVER["X86"]["LINUX_SHA"] if getattr(args, "x86_64", False) else DRIVER["M4"]["LINUX_IMAGE_SHA"]
    if DRIVER["sha"](image) != expected_linux:
        raise RunError("Linux Image differs from the pinned M4 reference")
    kernels = {"linux": image, "keruba": args.keruba}
    manifest["kernels"] = {
        name: {"path": str(path), "sha256": DRIVER["sha"](path)}
        for name, path in kernels.items()
    }
    manifest["binaries"] = DRIVER["checked_artifacts"](args)
    control = None
    failures = []
    with DRIVER["prepare_fixture"](args) as fixture:
        manifest["archive"] = {"sha256": fixture.archive_sha256, "bytes": fixture.archive_size}
        write_manifest(out / "manifest.json", manifest)
        for guest, kernel in kernels.items():
            launch = copy(args)
            launch.kernel = kernel
            for attempt in (1, 2):
                boot = out / f"{guest}-{attempt}"
                boot.mkdir(mode=0o700)
                results = {"guest": guest, "boot": boot.name, "sessions": [], "ssh_attempts": 0}
                manifest["boots"].append(results)
                try:
                    if DRIVER["sha"](kernel) != manifest["kernels"][guest]["sha256"]:
                        raise RunError(f"{guest} kernel changed before boot")
                    DRIVER["execute"](launch, boot, results, fixture)
                    actual = check_boot(results, boot, guest)
                    if control is None and guest == "linux":
                        control = (results, actual)
                    if control is None:
                        raise RunError("no accepted Linux control boot")
                    baseline, expected = control
                    results["launch_differences"] = launch_differences(baseline["qemu_argv"], results["qemu_argv"])
                    for artifact in ("archive", "qemu", "ssh", "dropbearkey_container"):
                        if results[artifact] != baseline[artifact]:
                            raise RunError(f"{artifact} changed across differential boots")
                    results["raw_differences"] = compare_raw(expected, actual)
                    if results["raw_differences"]:
                        raise RunError("raw SSH observations differ from the reference boot")
                    results["result"] = "pass"
                except DRIVER["Interrupted"] as error:
                    results["result"] = "failure"
                    results["detail"] = str(error)
                    raise
                except (RunError, OSError, subprocess.SubprocessError) as error:
                    results["result"] = "failure"
                    results["detail"] = str(error)
                    failures.append(f"{boot.name}: {error}")
                finally:
                    results["evidence_sha256"] = {
                        path.name: DRIVER["sha"](path) for path in sorted(boot.iterdir()) if path.is_file()
                    }
                    write_manifest(boot / "manifest.json", results)
                    write_manifest(out / "manifest.json", manifest)
    if failures:
        raise RunError("\n".join(failures))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    default_linux = DRIVER["ORACLE"] / "6.12.121/out/Image"
    parser.add_argument("--linux", type=Path)
    parser.add_argument("--keruba", type=Path, required=True, help="Keruba network kernel")
    parser.add_argument("--out", type=Path, required=True, help="fresh private evidence directory")
    DRIVER["add_tool_args"](parser)
    parser.set_defaults(extended=True, pty=True, applets=())
    args = parser.parse_args(argv)
    DRIVER["resolve_tools"](parser, args)
    args.linux = args.linux or (DRIVER["X86"]["GUESTBIN"] / "bzImage" if args.x86_64 else default_linux)
    for name in ("linux", "keruba", "out", "busybox", "dropbear", "dropbearkey"):
        setattr(args, name, getattr(args, name).resolve())
    out = args.out
    try:
        out.mkdir(mode=0o700)
    except OSError as error:
        print(error, file=sys.stderr)
        return 1
    manifest = {
        "schema": "keruba-dropbear-pair/1", "result": "incomplete", "boots": [],
        "source_sha256": DRIVER["sha"](Path(__file__)),
        "driver_sha256": DRIVER["sha"](REFERENCE),
        "init_sha256": DRIVER["sha"](HERE / "init.sh"),
        "newc_builder_sha256": DRIVER["sha"](DRIVER["M4_RUNNER"]),
        "linux_release": DRIVER["M4"]["LINUX_VERSION"],
        "linux_commit": DRIVER["M4"]["LINUX_COMMIT"],
    }
    try:
        with DRIVER["protected_session"]():
            run(args, out, manifest)
        manifest["result"] = "pass"
        print("Two Linux and two Keruba boots matched SSH bytes, statuses and graceful poweroff.")
    except (RunError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as error:
        manifest["result"] = "failure"
        manifest["detail"] = str(error)
        print(error, file=sys.stderr)
    finally:
        write_manifest(out / "manifest.json", manifest)
    print(out / "manifest.json")
    return 0 if manifest["result"] == "pass" else 1


if __name__ == "__main__":
    sys.exit(main())
