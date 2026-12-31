#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Stress immediate Ctrl-C after a shell output marker; retain raw evidence."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import pty
import runpy
import selectors
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = ROOT / "scripts/linux_shell.py"
COMMANDS = {
    "printf": b"printf 'RACE_READY\\n'; while :; do :; done\n",
    "echo": b"echo RACE_READY; while :; do :; done\n",
}
MARKER = b"\r\nRACE_READY\r\n"
EXPECTED_TAIL = b"^C\r\nkeruba$ "


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run(args, out):
    workload = COMMANDS[args.writer]
    selected = (args.kernel or args.linux_image).resolve(strict=True)
    image_hash = digest(selected)
    image = out / "kernel.Image"
    shutil.copyfile(selected, image)
    if digest(image) != image_hash or digest(selected) != image_hash:
        raise OSError("kernel image changed while being snapshotted")
    master, slave = pty.openpty()
    selector = selectors.DefaultSelector()
    selector.register(master, selectors.EVENT_READ)
    mode = ["--linux-image" if args.linux_image else "--kernel", str(image)]
    command = [sys.executable, "-B", str(LAUNCHER), *mode, "--cpus", str(args.cpus),
               "--archive-out", str(out / "initramfs.cpio")]
    if args.x86_64:
        command += ["--x86_64", "--accel", args.accel]
    if args.busybox:
        command += ["--busybox", str(args.busybox.resolve())]
    if args.qemu:
        command += ["--qemu", args.qemu]
    process = None
    raw = bytearray()
    cursor = 0
    events = []
    errors = []
    duplicates = []
    metadata = {"command": command, "cpus": args.cpus, "writer": args.writer, "workload_hex": workload.hex(),
                "requested_iterations": args.iterations,
                "pause_ms": args.pause_ms, "iterations": events}
    metadata["launcher_sha256"] = digest(LAUNCHER)
    metadata["test_sha256"] = digest(Path(__file__))
    metadata["kernel_source"] = str(selected)
    metadata["kernel_sha256"] = image_hash
    metadata["kernel_snapshot"] = str(image)

    def wait(needle, seconds=10):
        nonlocal cursor
        deadline = time.monotonic() + seconds
        while True:
            hit = raw.find(needle, cursor)
            if hit >= 0:
                start = cursor
                cursor = hit + len(needle)
                return bytes(raw[start:cursor])
            left = deadline - time.monotonic()
            if left <= 0 or not selector.select(left):
                raise TimeoutError(f"waiting for {needle!r}")
            try:
                data = os.read(master, 65536)
            except OSError as error:
                raise EOFError("serial closed before expected marker") from error
            if not data:
                raise EOFError("serial closed before expected marker")
            raw.extend(data)
            if len(raw) > 4_000_000:
                raise RuntimeError("serial evidence exceeded 4 MB")

    try:
        process = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, cwd=ROOT)
        os.close(slave)
        slave = None
        wait(b"keruba$ ", 30)
        for i in range(args.iterations):
            if os.write(master, workload) != len(workload):
                raise OSError("short command write")
            echo = wait(MARKER)
            seen = time.monotonic_ns()
            if args.pause_ms:
                time.sleep(args.pause_ms / 1000)
            os.write(master, b"\x03")
            sent = time.monotonic_ns()
            tail = wait(b"keruba$ ")
            if echo != workload[:-1] + MARKER:
                raise ValueError(f"unexpected command echo or marker at {i}: {echo!r}")
            events.append({"iteration": i, "ready_ns": seen, "ctrlc_ns": sent,
                           "tail_hex": tail.hex(), "matches": tail == EXPECTED_TAIL})
            if tail != EXPECTED_TAIL:
                errors.append(i)
            if b"RACE_READY" in tail:
                duplicates.append(i)
        os.write(master, b"exit\n")
        wait(b"reboot: Power down\r\n" if args.linux_image else b"Keruba power down\n")
        metadata["launcher_status"] = process.wait(timeout=10)
        # Collect remaining bytes after guest shutdown before closing the PTY.
        os.set_blocking(master, False)
        while True:
            try:
                chunk = os.read(master, 65536)
            except (BlockingIOError, OSError):
                break
            if not chunk:
                break
            raw.extend(chunk)
            if len(raw) > 4_000_000:
                raise RuntimeError("serial evidence exceeded 4 MB")
        if metadata["launcher_status"] != 0:
            raise RuntimeError(f"launcher exited {metadata['launcher_status']}")
        print(f"Completed {len(events)} iterations; unexpected tails: {len(errors)} {errors}; duplicate READY: {len(duplicates)} {duplicates}")
        return 1 if errors else 0
    except (OSError, TimeoutError, EOFError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        metadata["error"] = str(error)
        print(f"immediate Ctrl-C test: {error}", file=sys.stderr)
        return 1
    finally:
        if process is not None and process.poll() is None:
            process.kill()
            process.wait()
        metadata["unexpected_tail_iterations"] = errors
        metadata["duplicate_ready_iterations"] = duplicates
        archive = out / "initramfs.cpio"
        if archive.is_file():
            metadata["archive_sha256"] = digest(archive)
        (out / "serial.bin").write_bytes(raw)
        (out / "events.json").write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
        selector.close()
        os.close(master)
        if slave is not None:
            os.close(slave)
        print(f"Evidence: {out}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    images = parser.add_mutually_exclusive_group(required=True)
    images.add_argument("--kernel", type=Path, help="existing Keruba Image")
    images.add_argument("--linux-image", type=Path, help="Linux Image for comparison")
    parser.add_argument("--cpus", type=int, choices=range(1, 5), default=1)
    parser.add_argument("--iterations", type=int, default=500)
    parser.add_argument("--writer", choices=COMMANDS, default="printf",
                        help="ash builtin to print the marker (default: printf)")
    parser.add_argument("--pause-ms", type=float, default=0, help="host delay after marker (default: immediate)")
    parser.add_argument("--out", type=Path, help="new evidence directory outside repository")
    profile = runpy.run_path(str(ROOT / "scripts/linux_x86.py"))
    profile["options"](parser)
    parser.add_argument("--busybox", type=Path)
    parser.add_argument("--qemu")
    args = parser.parse_args()
    profile["defaults"](parser, args)
    if not 1 <= args.iterations <= 10000 or not math.isfinite(args.pause_ms) or args.pause_ms < 0:
        parser.error("iterations must be 1..10000 and pause must be finite and nonnegative")
    try:
        if args.out:
            out = args.out.resolve()
            if out.is_relative_to(ROOT):
                parser.error("evidence directory must be outside the repository")
            out.mkdir(parents=True, exist_ok=False)
        else:
            out = Path(tempfile.mkdtemp(prefix="keruba-immediate-ctrlc-"))
        return run(args, out)
    except OSError as error:
        print(f"immediate Ctrl-C test: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
