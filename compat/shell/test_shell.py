#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise the shell launcher without taking over the caller's terminal."""
import argparse
import os
from pathlib import Path
import pty
import runpy
import selectors
import signal
import subprocess
import sys
import tempfile
import termios
import time

ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = ROOT / "scripts/linux_shell.py"


def poweroff(args):
    return b"reboot: Power down\r\n" if "--linux-image" in args else b"Keruba power down\n"


def normalize(attrs):
    attrs = list(attrs)
    # macOS may set this transient when canonical mode is restored.
    attrs[3] &= ~getattr(termios, "PENDIN", 0)
    return attrs


def run_pty(args, end_with_eof=False, terminate=False, *, steps=None):
    master, slave = pty.openpty()
    before = normalize(termios.tcgetattr(slave))
    process = subprocess.Popen([sys.executable, "-B", str(LAUNCHER), *args],
                               stdin=slave, stdout=slave, stderr=slave, cwd=ROOT)
    data = bytearray()
    cursor = 0
    selector = selectors.DefaultSelector()
    selector.register(master, selectors.EVENT_READ)

    def wait(token, seconds=30):
        nonlocal cursor
        deadline = time.monotonic() + seconds
        while True:
            found = data.find(token, cursor)
            if found >= 0:
                cursor = found + len(token)
                return
            left = deadline - time.monotonic()
            if left <= 0 or not selector.select(left):
                raise AssertionError(f"timeout waiting for {token!r}: {bytes(data)!r}")
            chunk = os.read(master, 65536)
            if not chunk:
                raise AssertionError(f"EOF waiting for {token!r}: {bytes(data)!r}")
            data.extend(chunk)
            if len(data) > (1 << 20):
                raise AssertionError("PTY output exceeded limit")

    serial = b"/dev/ttyS0" if "--x86_64" in args else b"/dev/ttyAMA0"
    try:
        wait(b"keruba$ ")
        if terminate:
            process.send_signal(signal.SIGTERM)
            if process.wait(timeout=10) == 0:
                raise AssertionError("termination incorrectly returned success")
        elif steps is not None:
            for command, expected in steps:
                os.write(master, command + b"\n")
                wait(expected)
                wait(b"keruba$ ")
        else:
            os.write(master, b"stty speed\n")
            wait(b"\r\n115200\r\n")
            wait(b"keruba$ ")
            os.write(master, b"tty\n")
            wait(b"\r\n" + serial + b"\r\n")
            wait(b"keruba$ ")
            os.write(master, b"readlink /proc/self/fd/0\n")
            wait(b"\r\n" + serial + b"\r\n")
            wait(b"keruba$ ")
            os.write(master, b"ps\n")
            wait(b"COMMAND\r\n")
            wait(b" init\r\n")
            wait(b" -/bin/sh\r\n")
            wait(b"ps\r\n")
            wait(b"keruba$ ")
            # Start a foreground job, suspend it, continue it in the
            # background, then bring it forward and interrupt it.
            os.write(master, b"sleep 30\n")
            time.sleep(0.2)
            os.write(master, b"\x1a")
            wait(b"Stopped")
            wait(b"keruba$ ")
            os.write(master, b"bg\n")
            wait(b"keruba$ ")
            os.write(master, b"jobs\n")
            wait(b"Running")
            wait(b"keruba$ ")
            os.write(master, b"fg\n")
            wait(b"\r\nsleep 30\r\n")
            time.sleep(0.2)
            os.write(master, b"\x03")
            wait(b"keruba$ ")
            os.write(master, b"sleep 0.05 & wait; echo WAIT:$?\n")
            wait(b"WAIT:0\r\n")
            wait(b"keruba$ ")
            os.write(master, b"printf 'READY\\n'; while :; do :; done\n")
            wait(b"\r\nREADY\r\n")
            os.write(master, b"\x03")
            wait(b"keruba$ ")
            os.write(master, b"printf 'ALIVE\\n'; /bin/false; echo $?\n")
            wait(b"ALIVE\r\n1\r\n")
            wait(b"keruba$ ")
        if not terminate:
            os.write(master, b"\x04" if end_with_eof else b"exit\n")
            wait(poweroff(args))
            if process.wait(timeout=10) != 0:
                raise AssertionError("launcher failed after shell exit")
        if before != normalize(termios.tcgetattr(slave)):
            raise AssertionError("host terminal settings were not restored")
    finally:
        selector.close()
        if process.poll() is None:
            process.kill()
            process.wait()
        os.close(master)
        os.close(slave)


def unpack_newc(data):
    entries = {}
    offset = 0
    while offset + 110 <= len(data):
        header = data[offset:offset + 110]
        if header[:6] != b"070701":
            raise AssertionError("invalid newc header")
        fields = [int(header[i:i + 8], 16) for i in range(6, 110, 8)]
        name_size, file_size = fields[11], fields[6]
        name = data[offset + 110:offset + 109 + name_size].decode("ascii")
        offset = (offset + 110 + name_size + 3) & ~3
        if name == "TRAILER!!!":
            if any(data[offset:]):
                raise AssertionError("nonzero trailer padding")
            return entries
        if name in entries or offset + file_size > len(data):
            raise AssertionError("duplicate or truncated newc entry")
        entries[name] = (fields[1], fields[9], fields[10], data[offset:offset + file_size])
        offset = (offset + file_size + 3) & ~3
    raise AssertionError("missing newc trailer")


def run_bounded_pipe(command, input_bytes, timeout):
    process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, cwd=ROOT, start_new_session=True)
    try:
        stdout, stderr = process.communicate(input_bytes, timeout=timeout)
    except subprocess.TimeoutExpired as error:
        # The launcher forwards SIGTERM to its QEMU child; signal the private
        # process group as well so a failed test never leaves a guest running.
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            stdout, stderr = process.communicate(timeout=3)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            stdout, stderr = process.communicate()
        raise AssertionError(f"piped shell timeout: {stdout!r} {stderr!r}") from error
    return subprocess.CompletedProcess(command, process.returncode, stdout, stderr)


def run_pipe(args):
    with tempfile.TemporaryDirectory(prefix="keruba-shell-test-") as directory:
        saved = Path(directory) / "saved.cpio"
        command = [sys.executable, "-B", str(LAUNCHER), *args, "--archive-out", str(saved)]
        data = (b"mkdir /tmp/demo\necho PIPE_OK >/tmp/demo/file\ncat /tmp/demo/file\nls /tmp/demo\n"
                b'test "$(taskset 1 nproc)" = 1 && echo AFFINITY_OK\n')
        result = run_bounded_pipe(command, data, 30)
        if result.returncode or any(b"\r\n" + s + b"\r\n" not in result.stdout
                                    for s in (b"PIPE_OK", b"file", b"AFFINITY_OK")):
            raise AssertionError(f"piped shell failed: {result.returncode} {result.stdout!r} {result.stderr!r}")
        entries = unpack_newc(saved.read_bytes())
        if len(entries) + 1 != 85:
            raise AssertionError(f"unexpected initial inode count: {len(entries) + 1}")
        if entries.get("init") != (0o120777, 0, 0, b"bin/busybox"):
            raise AssertionError("PID 1 is not BusyBox")
        programs = [name for name, (mode, _, _, _) in entries.items() if mode & 0o170000 == 0o100000 and mode & 0o111]
        if programs != ["bin/busybox"]:
            raise AssertionError(f"unexpected executable set: {programs}")
        for name, minor in (("dev/zero", 5), ("dev/full", 7)):
            if entries.get(name) != (0o20666, 1, minor, b""):
                raise AssertionError(f"wrong device node: {name}")
        for name in ("cmp", "truncate", "awk", "uniq", "diff", "gzip", "gunzip", "nproc", "taskset"):
            if entries.get("bin/" + name) != (0o120777, 0, 0, b"busybox"):
                raise AssertionError(f"missing applet symlink: {name}")
        if not result.stdout.endswith(poweroff(args)):
            raise AssertionError("EOF did not shut down the shell")


def tool_steps():
    return [
        (b"cd /tmp", None),
        (b"mkdir -p demo/extract", None),
        (br"printf 'alpha\nbeta\n' > demo/source", None),
        (b"cp demo/source demo/copy", None),
        (b"if cmp -s demo/source demo/copy; then echo CP_OK; else echo CP_FAIL; fi", b"CP_OK"),
        (b"if tar -cf demo/archive.tar -C demo source copy && tar -xf demo/archive.tar -C demo/extract && cmp -s demo/source demo/extract/source && cmp -s demo/copy demo/extract/copy; then echo TAR_OK; else echo TAR_FAIL; fi", b"TAR_OK"),
        (b"if head -c 32 /dev/zero > demo/zero && head -c 32 /dev/zero | cmp -s - demo/zero && test \"$(wc -c < demo/zero)\" -eq 32; then echo ZERO_OK; else echo ZERO_FAIL; fi", b"ZERO_OK"),
        (b"if /bin/echo x > /dev/full 2>/dev/null; then echo FULL_FAIL; else echo FULL_OK; fi", b"FULL_OK"),
        (br"printf 'b\na\na\n' | sort | uniq | awk '{print toupper($0)}' > demo/pipe", None),
        (br"printf 'A\nB\n' > demo/expected", None),
        (b"if cmp -s demo/pipe demo/expected; then echo PIPE_OK; else echo PIPE_FAIL; fi", b"PIPE_OK"),
        (b"if gzip -c demo/source > demo/source.gz && gunzip -c demo/source.gz > demo/plain && cmp -s demo/source demo/plain; then echo GZIP_OK; else echo GZIP_FAIL; fi", b"GZIP_OK"),
        (b"if diff demo/source demo/copy >/dev/null 2>&1; then echo DIFF_EQUAL_OK; else echo DIFF_EQUAL_FAIL; fi", b"DIFF_EQUAL_OK"),
        (b"if truncate -s 4 demo/copy && test \"$(wc -c < demo/copy)\" -eq 4; then echo TRUNCATE_OK; else echo TRUNCATE_FAIL; fi", b"TRUNCATE_OK"),
        (b"if diff demo/source demo/copy >/dev/null 2>&1; then echo DIFF_CHANGE_FAIL; else echo DIFF_CHANGE_OK; fi", b"DIFF_CHANGE_OK"),
    ]


def run_tools(args, busybox_size):
    steps = tool_steps() + [
        (b"if dd if=/bin/busybox of=demo/chunk bs=4096 count=5 conv=fsync 2>/dev/null "
         b"&& test \"$(wc -c < demo/chunk)\" -eq 20480 && sync -f demo/chunk && sync; "
         b"then echo SYNC_OK; else echo SYNC_FAIL; fi", b"SYNC_OK"),
        (b"if cat /bin/busybox > demo/binary && cmp -s /bin/busybox demo/binary "
         b"&& test \"$(cat demo/binary | wc -c)\" -eq %d; "
         b"then echo CAT_OK; else echo CAT_FAIL; fi" % busybox_size, b"CAT_OK"),
    ]
    command = [sys.executable, "-B", str(LAUNCHER), *args]
    data = bytearray()
    cursor = 0
    with tempfile.TemporaryFile() as stderr:
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=stderr, cwd=ROOT, start_new_session=True)
        selector = selectors.DefaultSelector()
        selector.register(process.stdout, selectors.EVENT_READ)
        def prompt(timeout=15, needle=b"keruba$ "):
            nonlocal cursor
            deadline = time.monotonic() + timeout
            while True:
                at = data.find(needle, cursor)
                if at >= 0:
                    segment = bytes(data[cursor:at + len(needle)])
                    cursor = at + len(needle)
                    return segment
                left = deadline - time.monotonic()
                if left <= 0 or not selector.select(left):
                    raise AssertionError(f"shell prompt timeout: {bytes(data)!r}")
                chunk = os.read(process.stdout.fileno(), 65536)
                if not chunk:
                    raise AssertionError(f"shell exited before prompt: {bytes(data)!r}")
                data.extend(chunk)
                if len(data) > 1 << 20:
                    raise AssertionError("shell output exceeded limit")
        try:
            prompt(30)
            for line, marker in steps:
                process.stdin.write(line + b"\n")
                process.stdin.flush()
                output = prompt()
                if marker is not None and output.count(b"\r\n" + marker + b"\r\n") != 1:
                    raise AssertionError(f"{marker!r} missing for {line!r}: {output!r}")
                if b"_FAIL\r\n" in output:
                    raise AssertionError(f"explicit failure for {line!r}: {output!r}")
            # BusyBox read -t 0 polls without consuming. Mark a complete,
            # unread record before starting head, so a reader cannot drain
            # the line before the serial driver transmits its stop byte.
            cases = [(n, True) for n in (1024, 3967, 3968, 4094, 4095, 4096, 5000, 1)] + [(5000, False)]
            for length, ixoff in cases:
                mode = b"ixoff" if ixoff else b"-ixoff"
                process.stdin.write(b"stty -echo icanon " + mode + b"; echo SEND; "
                                    b"until read -t 0 line; do :; done; echo DRAIN; "
                                    b"head -n1 | wc -c; stty echo ixoff\n")
                process.stdin.flush()
                prompt(needle=b"\r\nSEND\r\n")
                process.stdin.write(b"x" * length + b"\n")
                process.stdin.flush()
                output = prompt()
                flow = ixoff and length + 1 > 3968
                before_read = b"\x13DRAIN\r\n\x11" if flow else b"DRAIN\r\n"
                expected = before_read + f"{min(length + 1, 4096)}\r\nkeruba$ ".encode()
                if output != expected:
                    raise AssertionError(f"canonical input of {length} bytes, {mode!r}: {output!r}")
            process.stdin.close()
            process.stdin = None
            remaining, _ = process.communicate(timeout=15)
            data.extend(remaining)
            if process.returncode or not data.endswith(poweroff(args)):
                raise AssertionError(f"shell did not shut down cleanly: {process.returncode} {bytes(data)!r}")
        finally:
            selector.close()
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()


def bulk_case():
    # Keep the entire command burst. Have ash parse it as one compound
    # command so input echo cannot interrupt an earlier applet's result.
    steps = tool_steps()
    commands = b"".join(line + b"\n" for line, _ in steps)
    payload = (b"(\nset -e\nprintf 'BULK_%s\\n' BEGIN\n" + commands
               + b"); printf 'BULK_%s=%s\\n' EXIT \"$?\"\n")
    markers = b"".join(marker + b"\r\n" for _, marker in steps if marker is not None)
    return payload, b"\r\nBULK_BEGIN\r\n" + markers + b"BULK_EXIT=0\r\nkeruba$ "


def check_bulk(result, expected, powerdown):
    raw = result.stdout
    unexpected = [marker for _, marker in tool_steps() if marker is not None
                  and raw.count(b"\r\n" + marker + b"\r\n") != 1]
    if (result.returncode or raw.count(b"BULK_BEGIN") != 1 or raw.count(b"BULK_EXIT=") != 1
            or unexpected or raw.count(expected) != 1 or b"_FAIL\r\n" in raw):
        raise AssertionError(f"bulk shell input failed, missing or repeated {unexpected}: "
                             f"{result.returncode} {raw!r} {result.stderr!r}")
    if raw.count(powerdown) != 1 or not raw.endswith(powerdown):
        raise AssertionError(f"bulk shell did not power off cleanly: {raw[-500:]!r}")


def run_bulk(args):
    payload, expected = bulk_case()
    result = run_bounded_pipe([sys.executable, "-B", str(LAUNCHER), *args], payload, 40)
    check_bulk(result, expected, poweroff(args))


def smp_steps(cpu_option):
    if cpu_option not in ("2", "3", "4"):
        raise ValueError("KERUBA_SMP_CPUS must be 2, 3 or 4")
    cpus = int(cpu_option)
    last_cpu = 1 << (cpus - 1)
    parent_mask = b'mask=$(taskset -p $$); printf "SMP_PARENT=%s\\n" "${mask##* }"'
    parent_expected = f"\r\nSMP_PARENT={(1 << cpus) - 1:x}\r\n".encode()
    return (
        (b'printf "SMP_NPROC=%s\\n" "$(nproc)"', f"\r\nSMP_NPROC={cpus}\r\n".encode()),
        (parent_mask, parent_expected),
        (f"taskset {last_cpu:x} sh -c '".encode()
         + b'mask=$(taskset -p $$); printf "SMP_BOUND=%s:%s\\n" "${mask##* }" "$(nproc)"' + b"'",
         f"\r\nSMP_BOUND={last_cpu:x}:1\r\n".encode()),
        (parent_mask, parent_expected),
        (br'''printf "SMP_PROCESSORS=%s\n" "$(grep -c '^processor[[:space:]]*:' /proc/cpuinfo)"''',
         f"\r\nSMP_PROCESSORS={cpus}\r\n".encode()),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--kernel", type=Path)
    group.add_argument("--linux-image", type=Path)
    profile = runpy.run_path(str(ROOT / "scripts/linux_x86.py"))
    profile["options"](parser)
    parser.add_argument("--qemu")
    parser.add_argument("--busybox", type=Path)
    args = parser.parse_args()
    profile["defaults"](parser, args)
    launch_args = ["--kernel", str(args.kernel.resolve())] if args.kernel else ["--linux-image", str(args.linux_image.resolve())]
    if args.x86_64:
        launch_args.extend(["--x86_64", "--accel", args.accel])
    if args.busybox:
        launch_args.extend(["--busybox", str(args.busybox.resolve())])
    if args.qemu:
        launch_args.extend(["--qemu", args.qemu])
    smp_cpus = os.environ.get("KERUBA_SMP_CPUS")
    if smp_cpus is not None:
        try:
            steps = smp_steps(smp_cpus)
        except ValueError as error:
            parser.error(str(error))
    run_pty(launch_args)
    run_pty(launch_args, end_with_eof=True)
    run_pty(launch_args, terminate=True)
    run_pipe(launch_args)
    # The launcher checks the architecture-specific hash before booting.
    binary = args.busybox or runpy.run_path(str(LAUNCHER))["DEFAULT_BUSYBOX"]
    run_tools(launch_args, binary.expanduser().stat().st_size)
    run_bulk(launch_args)
    print("PASS stty speed, tty, proc links, ps, job control, Ctrl-C, wait, exit, Ctrl-D, SIGTERM restoration, piped EOF, bulk and canonical input, cp/tar/cmp, zero/full, dd/sync, binary cat and applet pipelines")
    if smp_cpus is not None:
        run_pty([*launch_args, "--cpus", smp_cpus], steps=steps)
        print(f"PASS {smp_cpus}-CPU serial shell affinity, CPU reporting, and shutdown")

if __name__ == "__main__":
    main()
