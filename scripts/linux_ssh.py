#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Open an interactive BusyBox SSH console on a disposable local Keruba guest."""

import argparse
import errno
import os
from pathlib import Path
import runpy
import subprocess
import sys
import termios
import time

ROOT = Path(__file__).resolve().parents[1]
DRIVER = runpy.run_path(str(ROOT / "compat/dropbear/run-ssh-reference.py"))
RunError = DRIVER["RunError"]
Interrupted = DRIVER["Interrupted"]
READY = b"Not backgrounding"
SHELL = "PS1='keruba-ssh$ ' exec /bin/sh -i"


def build_kernel(disk=False, *, x86=False):
    build = subprocess.run(
        ["bash", str(ROOT / "scripts/linux_build.sh"), "--network", *(["--x86_64"] if x86 else []), *(["--disk"] if disk else [])],
        cwd=ROOT,
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True, check=True,
    )
    paths = build.stdout.splitlines()
    if not paths:
        raise RunError("network build did not report a kernel Image")
    kernel = Path(paths[-1]).resolve()
    if not kernel.is_file():
        raise RunError(f"network build did not produce {kernel}")
    return kernel


def wait_until_ready(guest, out):
    serial = out / "serial.log"
    deadline = time.monotonic() + DRIVER["TIMEOUT"]
    while time.monotonic() < deadline:
        if guest.process.poll() is not None:
            raise RunError(f"QEMU exited before Dropbear was ready ({guest.process.returncode})")
        DRIVER["discard_archive"](guest.archive, serial)
        if serial.is_file() and READY in serial.read_bytes():
            return
        time.sleep(0.05)
    raise RunError("timed out waiting for the guest SSH listener")


def terminal_session(command, input_fd):
    previous = termios.tcgetattr(input_fd)
    env = {**DRIVER["HOST_ENV"], "TERM": os.environ.get("TERM") or "dumb"}
    try:
        with subprocess.Popen(command, env=env) as ssh:
            try:
                return ssh.wait()
            finally:
                with DRIVER["finish_cleanup"]():
                    if ssh.poll() is None:
                        ssh.terminate()
                        try:
                            ssh.wait(timeout=2)
                        except subprocess.TimeoutExpired:
                            ssh.kill()
                            ssh.wait()
    finally:
        with DRIVER["finish_cleanup"]():
            try:
                termios.tcsetattr(input_fd, termios.TCSANOW, previous)
            except OSError as error:
                # A hangup can remove the terminal before it can be restored.
                if error.errno not in (errno.EIO, errno.ENOTTY):
                    raise


def print_boot_tail(out):
    serial = out / "serial.log"
    if serial.is_file():
        with serial.open("rb") as handle:
            size = serial.stat().st_size
            handle.seek(max(0, size - 4096))
            lines = handle.read().decode("utf-8", errors="replace").splitlines()
        print("\n".join(lines[-12:]), file=sys.stderr)
    qemu = out / "qemu-stderr.log"
    if qemu.is_file() and qemu.stat().st_size:
        with qemu.open("rb") as handle:
            handle.seek(max(0, qemu.stat().st_size - 4096))
            print(handle.read().decode("utf-8", errors="replace").rstrip(), file=sys.stderr)


def run(args, input_fd):
    if args.disk is not None:
        args.disk = args.disk.expanduser().resolve(strict=True)
        if not args.disk.is_file():
            raise RunError("supply a disposable raw ext4 image file")
        mode = "read-only" if args.read_only else "read-write"
        print(f"Mounting {args.disk} at /mnt ({mode})", file=sys.stderr)
    args.kernel = args.kernel.resolve() if args.kernel else build_kernel(args.disk is not None, x86=getattr(args, "x86_64", False))
    DRIVER["checked_artifacts"](args)
    args.applets = runpy.run_path(str(ROOT / "scripts/linux_shell.py"))["APPLETS"]
    if args.disk is not None:
        args.applets += ("mount", "umount", "df")
    results = {}
    with DRIVER["private_directory"](prefix="keruba-ssh-console-") as out:
        try:
            with DRIVER["launch_guest"](args, out, results, cpus=args.cpus) as guest:
                wait_until_ready(guest, out)
                argv = guest.command(SHELL, pty=True)
                argv[1:1] = ["-e", "none"]
                status = terminal_session(argv, input_fd)
                if guest.process.poll() is None and status != 255:
                    DRIVER["request_poweroff"](guest.command(DRIVER["POWEROFF"]), guest.process, out, results)
                return status if status >= 0 else 128 - status
        except Interrupted:
            raise
        except (RunError, OSError, subprocess.SubprocessError):
            print_boot_tail(out)
            raise


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", type=Path, help="use an existing kernel image instead of building Keruba")
    parser.add_argument("--disk", type=Path, help="mount an existing disposable ext4 image at /mnt")
    parser.add_argument("--read-only", action="store_true", help="keep the attached disk read-only")
    DRIVER["add_tool_args"](parser)
    DRIVER["add_cpu_arg"](parser)
    parser.set_defaults(extended=False, pty=True)
    args = parser.parse_args(argv)
    DRIVER["resolve_tools"](parser, args)
    if args.read_only and args.disk is None:
        parser.error("--read-only requires --disk")
    for attribute in ("busybox", "dropbear", "dropbearkey"):
        setattr(args, attribute, getattr(args, attribute).resolve())
    input_fd = sys.stdin.fileno()
    if not os.isatty(input_fd):
        print("Keruba SSH console requires terminal input.", file=sys.stderr)
        return 2
    try:
        with DRIVER["protected_session"]():
            return run(args, input_fd)
    except Interrupted as error:
        return 128 + error.signum
    except KeyboardInterrupt:
        return 130
    except (RunError, OSError, subprocess.SubprocessError) as error:
        print(f"Keruba SSH console: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
