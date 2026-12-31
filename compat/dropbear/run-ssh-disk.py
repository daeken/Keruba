#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exchange one journaled data disk across four private, local Dropbear boots."""

import argparse
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
CONSOLE = runpy.run_path(str(ROOT / "scripts/linux_ssh.py"))
SSH = CONSOLE["DRIVER"]
DISK = runpy.run_path(str(ROOT / "compat/ext4/fixture.py"))
RunError = SSH["RunError"]
disk_shutdown_error = runpy.run_path(str(ROOT / "compat/disk_shutdown.py"))["disk_shutdown_error"]
INITIAL = SSH["BULK"][:65539]
APPEND = SSH["BULK"][-8193:]


def source_fingerprints():
    return {path: SSH["sha"](ROOT / path) for path in (
        "compat/disk_shutdown.py",
        "compat/dropbear/run-ssh-disk.py", "compat/dropbear/run-ssh-reference.py",
        "scripts/linux_ssh.py", "scripts/linux_disk.py", "compat/ext4/fixture.py",
    )}


def exchange(phase, cpus):
    # Use the same output contract for both read-only guests. The streams
    # contain every byte, including zeros and non-ASCII values.
    setup = """set -eu
umask 077
b=/bin/busybox
$b nproc
$b cat /proc/1/comm
"""
    output = f"{cpus}\ndropbear\n".encode()
    if phase == "create":
        data = INITIAL
        content = INITIAL
        edit = """$b mkdir /mnt/work
$b cat >/mnt/work/tmp
$b ln /mnt/work/tmp /mnt/alias
$b mv /mnt/work/tmp /mnt/work/data
"""
    elif phase == "append":
        data = APPEND
        content = INITIAL + APPEND
        output += INITIAL
        edit = """$b cat /mnt/work/data
$b cat >>/mnt/alias
"""
    elif phase == "inspect":
        data = b""
        content = INITIAL + APPEND
        edit = """if (echo changed >/mnt/work/new) 2>/dev/null; then exit 91; fi
"""
    else:
        raise ValueError(phase)
    verify = """$b stat -c '%a %h %s' /mnt/work/data
$b cat /mnt/work/data
$b cat /mnt/alias
$b sync
$b umount /mnt
"""
    output += f"600 2 {len(content)}\n".encode() + content * 2
    return SSH["BatchCase"](phase, setup + edit + verify, data, output, b"", 0)


def check_poweroff(record, serial):
    if error := disk_shutdown_error(serial):
        record["poweroff"].update(graceful=False, detail=error)
        raise RunError(error)
    if record["qemu_exit_before_cleanup"] != 0 or not record["poweroff"]["graceful"]:
        raise RunError("missing guest poweroff")


def boot(args, fixture, out, case, record, previous):
    out.mkdir(mode=0o700)
    record["kernel_sha256"] = SSH["sha"](args.kernel)
    record["before"] = SSH["sha"](args.disk)
    if record["before"] != previous:
        raise RunError("the disk changed between boots")
    with SSH["launch_guest"](args, out, record, fixture, cpus=args.cpus) as guest:
        CONSOLE["wait_until_ready"](guest, out)
        # A lost response cannot safely be retried after an append.
        run = subprocess.run(guest.command(case.command), input=case.input, capture_output=True,
                             env=SSH["HOST_ENV"], timeout=SSH["TIMEOUT"])
        (out / "stdout.bin").write_bytes(run.stdout)
        (out / "stderr.bin").write_bytes(run.stderr)
        record["status"] = run.returncode
        record["input_sha256"] = hashlib.sha256(case.input).hexdigest()
        record["output_sha256"] = hashlib.sha256(run.stdout).hexdigest()
        SSH["compare"](run, case)
        SSH["request_poweroff"](guest.command(SSH["POWEROFF"]), guest.process, out, record)
    check_poweroff(record, (out / "serial.log").read_bytes())
    record["after"] = SSH["sha"](args.disk)
    if args.read_only and record["after"] != record["before"]:
        raise RunError("read-only guest changed the disk")
    if not args.read_only and record["after"] == record["before"]:
        raise RunError("writable guest left the disk unchanged")
    (out / "e2fsck.log").write_text(DISK["check"](args.disk, x86=args.x86_64))
    record["evidence_sha256"] = {p.name: SSH["sha"](p) for p in sorted(out.iterdir()) if p.is_file()}
    record["result"] = "pass"


def run(args, results):
    results["binaries"] = SSH["checked_artifacts"](args)
    expected = SSH["X86"]["LINUX_SHA"] if args.x86_64 else SSH["M4"]["LINUX_IMAGE_SHA"]
    if SSH["sha"](args.linux_image) != expected:
        raise RunError("expected the pinned Linux Image")
    args.disk = args.out / "data.img"
    previous = DISK["create"](args.disk, journal=True, inodes=4096, empty=True, x86=args.x86_64)
    for readonly, phases in ((False, ("create", "append")), (True, ("inspect", "inspect"))):
        args.read_only = readonly
        with SSH["prepare_fixture"](args) as fixture:
            for who, phase in zip(("keruba", "linux"), phases, strict=True):
                args.kernel = args.keruba if who == "keruba" else args.linux_image
                name = f"{who}-{phase}"
                print(name, flush=True)
                record = results["boots"][name] = {"phase": phase, "result": "incomplete"}
                boot(args, fixture, args.out / name, exchange(phase, args.cpus), record, previous)
                previous = record["after"]
        if fixture.root.exists():
            raise RunError("private SSH scratch directory remained after cleanup")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", dest="keruba", type=Path, required=True,
                        help="Keruba Image built with --network --disk")
    parser.add_argument("--linux-image", type=Path)
    parser.add_argument("--out", type=Path, required=True, help="fresh private output directory")
    SSH["add_tool_args"](parser)
    SSH["add_cpu_arg"](parser)
    parser.set_defaults(extended=False, pty=False, applets=())
    args = parser.parse_args(argv)
    SSH["resolve_tools"](parser, args)
    args.linux_image = args.linux_image or (SSH["X86"]["GUESTBIN"] / "bzImage" if args.x86_64 else SSH["ORACLE"] / "6.12.121/out/Image")
    for key in ("keruba", "linux_image", "out", "busybox", "dropbear", "dropbearkey"):
        setattr(args, key, getattr(args, key).expanduser().resolve())
    try:
        args.out.mkdir(mode=0o700, parents=True)
    except OSError as exc:
        parser.error(str(exc))
    results = {
        "schema": "keruba-ssh-disk/1", "cpus": args.cpus, "result": "incomplete", "boots": {},
        "source_sha256": source_fingerprints(),
    }
    try:
        with SSH["protected_session"]():
            run(args, results)
        results["result"] = "pass"
    except (RuntimeError, RunError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as exc:
        results.update(result="failure", detail=str(exc))
        print(exc, file=sys.stderr)
    finally:
        (args.out / "manifest.json").write_text(json.dumps(results, indent=2) + "\n")
    print(f"SSH disk check {results['result']} in {args.out}")
    return 0 if results["result"] == "pass" else 1


if __name__ == "__main__":
    sys.exit(main())
