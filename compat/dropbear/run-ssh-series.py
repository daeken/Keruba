#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check bounded sequential public-key SSH sessions on one local QEMU boot."""

import argparse
import json
from pathlib import Path
import re
import runpy
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
REFERENCE = HERE / "run-ssh-reference.py"
DRIVER = runpy.run_path(str(REFERENCE))
RunError = DRIVER["RunError"]
READY = b"Not backgrounding"
AUTH = re.compile(rb"\[([0-9]+)\].*Pubkey auth succeeded for 'root'.* from 10\.0\.2\.2:[0-9]+$")
EXIT = re.compile(rb"\[([0-9]+)\].*Exit \(root\) from <10\.0\.2\.2:[0-9]+>: Disconnect received$")
MAXIMUM = 30


def rss_kib(pid):
    result = subprocess.run(
        ["/bin/ps", "-o", "rss=", "-p", str(pid)], capture_output=True,
        env=DRIVER["HOST_ENV"], timeout=3, text=True,
    )
    if result.returncode != 0 or not result.stdout.strip().isdigit():
        raise RunError("could not sample QEMU host RSS")
    return int(result.stdout.strip())


def wait_for_listener(guest, serial, deadline):
    while time.monotonic() < deadline:
        if guest.process.poll() is not None:
            raise RunError(f"QEMU exited before Dropbear was ready ({guest.process.returncode})")
        DRIVER["discard_archive"](guest.archive, serial)
        if serial.is_file() and READY in serial.read_bytes():
            return
        time.sleep(0.05)
    raise RunError("timed out waiting for the guest SSH listener")


def command_case(number, nofile):
    name = f"session-{number:02d}"
    input_data = f"input {name}".encode("ascii") + b"\x00\xff\n"
    command = (
        f"/bin/busybox printf 'stdout {name}\\n'; /bin/busybox cat; "
        f"/bin/busybox printf 'stderr {name} nofile=%s\\n' \"$(ulimit -n)\" >&2; exit 37"
    )
    stdout = f"stdout {name}\n".encode("ascii") + input_data
    stderr = f"stderr {name} nofile={nofile}\n".encode("ascii")
    return DRIVER["BatchCase"](name, command, input_data, stdout, stderr, 37)


def check_children(serial, count):
    lines = serial.read_bytes().splitlines()
    authenticated = [match[1] for line in lines if (match := AUTH.fullmatch(line))]
    closed = [match[1] for line in lines if (match := EXIT.fullmatch(line))]
    # Poweroff is one further authorized command and cannot disconnect afterward.
    if len(authenticated) != count + 1 or closed != authenticated[:-1]:
        raise RunError(f"expected {count} normal Dropbear child exits and one poweroff auth, "
                       f"observed {len(closed)} exits and {len(authenticated)} authentications")
    return {"authenticated": len(authenticated), "command_disconnects": len(closed)}


def run(args, out, result):
    result["binaries"] = DRIVER["checked_artifacts"](args)
    started = time.monotonic()
    total_deadline = started + DRIVER["EXTENDED_TIMEOUT"]
    serial = out / "serial.log"
    root = None
    try:
        with DRIVER["launch_guest"](args, out, result, cpus=args.cpus) as guest:
            root = guest.identity.parent
            wait_for_listener(guest, serial, min(total_deadline, time.monotonic() + 14))
            result["rss_kib"] = [{"session": 0, "rss": rss_kib(guest.process.pid)}]
            for number in range(1, args.count + 1):
                case = command_case(number, args.nofile)
                begin = time.monotonic()
                try:
                    DRIVER["exercise"](
                        guest.process, guest.command(case.command), case, guest.archive,
                        out, result, min(total_deadline, begin + 7),
                    )
                finally:
                    if result["sessions"]:
                        result["sessions"][-1]["duration_seconds"] = round(time.monotonic() - begin, 3)
                result["rss_kib"].append({"session": number, "rss": rss_kib(guest.process.pid)})
            argv = guest.command(DRIVER["POWEROFF"])
            DRIVER["request_poweroff"](argv, guest.process, out, result)
        if result["qemu_exit_before_cleanup"] != 0 or not result["poweroff"]["graceful"]:
            raise RunError("QEMU did not power down gracefully after the final session")
        result["dropbear_children"] = check_children(serial, args.count)
    finally:
        result["duration_seconds"] = round(time.monotonic() - started, 3)
        result["credential_scratch_removed"] = root is not None and not root.exists()
    if not result["credential_scratch_removed"]:
        raise RunError("credential scratch directory remained after guest cleanup")


def count_arg(value):
    number = int(value)
    if not 1 <= number <= MAXIMUM:
        raise argparse.ArgumentTypeError(f"session count must be between 1 and {MAXIMUM}")
    return number


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="fresh private evidence directory")
    parser.add_argument("--count", type=count_arg, default=25)
    parser.add_argument("--nofile", type=int, default=64, help="expected guest soft RLIMIT_NOFILE")
    DRIVER["add_tool_args"](parser)
    DRIVER["add_cpu_arg"](parser)
    parser.set_defaults(extended=False, pty=False, applets=())
    args = parser.parse_args(argv)
    DRIVER["resolve_tools"](parser, args)
    for name in ("kernel", "out", "busybox", "dropbear", "dropbearkey"):
        setattr(args, name, getattr(args, name).resolve())
    try:
        args.out.mkdir(mode=0o700)
    except OSError as error:
        print(error, file=sys.stderr)
        return 1
    out = args.out
    result = {
        "schema": "keruba-dropbear-series/1", "result": "incomplete",
        "source_sha256": DRIVER["sha"](Path(__file__)), "driver_sha256": DRIVER["sha"](REFERENCE),
        "kernel": {"path": str(args.kernel)}, "sessions": [], "ssh_attempts": 0,
        "requested_sessions": args.count, "expected_nofile": args.nofile, "cpus": args.cpus,
        "deadline_seconds": DRIVER["EXTENDED_TIMEOUT"],
    }
    try:
        with DRIVER["protected_session"]():
            result["kernel"]["sha256"] = DRIVER["sha"](args.kernel)
            run(args, out, result)
        result["result"] = "pass"
        print(f"{args.count} command sessions matched on one boot in {result['duration_seconds']} s.")
    except (RunError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as error:
        result["result"] = "failure"
        result["detail"] = str(error)
        print(error, file=sys.stderr)
    finally:
        result["evidence_sha256"] = {
            item.name: DRIVER["sha"](item) for item in sorted(out.iterdir()) if item.is_file()
        }
        (out / "manifest.json").write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(out / "manifest.json")
    return 0 if result["result"] == "pass" else 1


if __name__ == "__main__":
    sys.exit(main())
