#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot directly to the pinned BusyBox shell on the QEMU serial console."""
from __future__ import annotations
import argparse
import importlib.util
import os
from pathlib import Path
import selectors
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import termios
import tty

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "compat/shell"
spec = importlib.util.spec_from_file_location("keruba_busybox_reference", ROOT / "compat/run-busybox-reference.py")
reference = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = reference
spec.loader.exec_module(reference)

# These applets are enabled in the pinned BusyBox 1.37.0 config. `sh` is the
# configured ash alias. Do not silently use this list with a different binary.
APPLETS = tuple("ash awk basename cat chmod chown clear cmp cp cut date dd diff dirname du echo env false find grep gunzip gzip head hexdump id kill ln ls mkdir mkfifo mknod mv printf ps pwd readlink realpath rm rmdir sed seq sh sleep sort stat stty sync tail tar tee test touch tr true truncate tty uname uniq uptime vi wc which whoami xargs".split())
DEFAULT_BUSYBOX = Path.home() / "keruba-oracle/m4-busybox/build/busybox"

class LauncherError(Exception):
    pass


def tool(name):
    path = shutil.which(name)
    if not path and name == "rustc":
        candidate = Path.home() / ".cargo/bin/rustc"
        if candidate.is_file():
            path = str(candidate)
    if not path:
        raise LauncherError(f"missing executable: {name}")
    # Keep the rustup shim's basename in argv[0].
    return os.path.abspath(path)


def rust_lld():
    rustc = tool("rustc")
    root = subprocess.check_output([rustc, "--print", "sysroot"], text=True).strip()
    info = subprocess.check_output([rustc, "-vV"], text=True)
    host = next((s[6:] for s in info.splitlines() if s.startswith("host: ")), None)
    if not host:
        raise LauncherError("rustc did not report its host")
    linker = Path(root) / "lib/rustlib" / host / "bin/rust-lld"
    if not linker.is_file():
        raise LauncherError(f"missing linker: {linker}")
    return str(linker)


def build_init(directory):
    clang = tool("clang")
    objs = []
    for name in ("start.S", "init.c"):
        obj = directory / (name + ".o")
        command = [clang, *reference.COMPILE, "-c", str(SOURCE / name), "-o", str(obj)]
        subprocess.run(command, check=True)
        objs.append(obj)
    image = directory / "init"
    subprocess.run([rust_lld(), *reference.LINK, *(str(o) for o in objs), "-o", str(image)], check=True)
    reference.elf_inventory(image)
    return image.read_bytes()


def archive(init, busybox):
    e = reference.Entry
    entries = [
        e("bin", stat.S_IFDIR | 0o755), e("dev", stat.S_IFDIR | 0o755),
        e("etc", stat.S_IFDIR | 0o755), e("root", stat.S_IFDIR | 0o700),
        e("tmp", stat.S_IFDIR | 0o1777), e("proc", stat.S_IFDIR | 0o555),
        e("init", stat.S_IFREG | 0o755, init),
        e("bin/busybox", stat.S_IFREG | 0o755, busybox),
        e("etc/passwd", stat.S_IFREG | 0o644, b"root:x:0:0:root:/root:/bin/sh\n"),
        e("etc/group", stat.S_IFREG | 0o644, b"root:x:0:\n"),
        e("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        e("dev/null", stat.S_IFCHR | 0o666, major=1, minor=3),
        e("dev/zero", stat.S_IFCHR | 0o666, major=1, minor=5),
        e("dev/full", stat.S_IFCHR | 0o666, major=1, minor=7),
        e("dev/tty", stat.S_IFCHR | 0o666, major=5, minor=0),
        e("dev/ttyAMA0", stat.S_IFCHR | 0o600, major=204, minor=64),
    ]
    entries.extend(e("bin/" + name, stat.S_IFLNK | 0o777, b"busybox") for name in APPLETS)
    if len(set(item.name for item in entries)) != len(entries) or len(entries) + 1 > 85:
        raise LauncherError("archive entries exceed the small filesystem profile")
    return reference.pack_newc(entries)


def bridge(command):
    """Relay raw terminal bytes. On non-terminal EOF, send a shell exit."""
    input_fd = sys.stdin.fileno()
    output_fd = sys.stdout.fileno()
    interactive = os.isatty(input_fd)
    old_termios = termios.tcgetattr(input_fd) if interactive else None
    input_mode = os.fstat(input_fd).st_mode
    regular = stat.S_ISREG(input_mode) or (stat.S_ISCHR(input_mode) and not interactive)
    pending = bytearray()
    eof = False
    ready = False
    scan_tail = b""
    process = None
    host_signal = None
    old_handlers = {}
    def forward(signum, _frame):
        nonlocal host_signal
        host_signal = signum
        if process is None:
            raise SystemExit(128 + signum)
        if process.poll() is None:
            try:
                process.send_signal(signum)
            except ProcessLookupError:
                pass
    try:
        for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            old_handlers[signum] = signal.signal(signum, forward)
        if interactive:
            tty.setraw(input_fd)
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=None, env=reference.ENV)
        with selectors.DefaultSelector() as selector:
            selector.register(process.stdout, selectors.EVENT_READ, "guest")
            reading = False
            writing = False
            while selector.get_map():
                if regular and not eof and len(pending) < 65536:
                    chunk = os.read(input_fd, 4096)
                    if chunk:
                        pending.extend(chunk)
                    else:
                        eof = True
                        pending.extend(b"\nexit\n")
                want_input = not regular and not eof and len(pending) < 65536
                if want_input and not reading:
                    selector.register(input_fd, selectors.EVENT_READ, "host")
                    reading = True
                elif not want_input and reading:
                    selector.unregister(input_fd)
                    reading = False
                if pending and ready and not writing:
                    selector.register(process.stdin, selectors.EVENT_WRITE, "input")
                    writing = True
                elif (not pending or not ready) and writing:
                    selector.unregister(process.stdin)
                    writing = False
                for key, _ in selector.select():
                    if key.data == "guest":
                        data = os.read(key.fd, 65536)
                        if not data:
                            selector.unregister(process.stdout)
                            if reading:
                                selector.unregister(input_fd)
                            if writing:
                                selector.unregister(process.stdin)
                            status = process.wait()
                            if host_signal is not None:
                                return 128 + host_signal
                            if not ready and status == 0:
                                print("linux shell: guest exited before the shell prompt", file=sys.stderr)
                                return 1
                            return status
                        if not ready:
                            observed = scan_tail + data
                            ready = b"keruba$ " in observed
                            scan_tail = observed[-7:]
                        while data:
                            written = os.write(output_fd, data)
                            data = data[written:]
                    elif key.data == "host":
                        data = os.read(input_fd, 4096)
                        if data:
                            pending.extend(data)
                        else:
                            eof = True
                            if not interactive:
                                pending.extend(b"\nexit\n")
                    else:
                        try:
                            size = os.write(key.fd, pending[:4096])
                            del pending[:size]
                        except BrokenPipeError:
                            selector.unregister(process.stdin)
                            writing = False
                            pending.clear()
                            eof = True
            return process.wait()
    finally:
        if process is not None and process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
        if old_termios is not None:
            termios.tcsetattr(input_fd, termios.TCSANOW, old_termios)
        for signum, handler in old_handlers.items():
            signal.signal(signum, handler)


def run(args):
    qemu = tool(args.qemu)
    version = subprocess.check_output([qemu, "--version"], text=True).splitlines()[0]
    expected = "QEMU emulator version " + reference.QEMU_VERSION
    if version != expected and not version.startswith(expected + " "):
        raise LauncherError(f"QEMU {reference.QEMU_VERSION} required; got {version}")
    busybox = args.busybox.expanduser().resolve(strict=True)
    reference.require_digest(busybox, reference.BUSYBOX_SHA)
    if args.kernel:
        kernel = args.kernel.expanduser().resolve(strict=True)
    elif args.linux_image:
        kernel = args.linux_image.expanduser().resolve(strict=True)
    else:
        build = subprocess.run([str(ROOT / "scripts/linux_build.sh")], cwd=ROOT,
                               stdout=subprocess.PIPE, check=True)
        kernel = Path(os.fsdecode(build.stdout.splitlines()[-1])).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="keruba-shell-") as name:
        work = Path(name)
        init = build_init(work)
        data = archive(init, busybox.read_bytes())
        image = work / "initramfs.cpio"
        image.write_bytes(data)
        if args.archive_out:
            destination = args.archive_out.expanduser()
            with destination.open("xb") as f:
                f.write(data)
            print(f"Archive saved to {destination}", file=sys.stderr)
        command = reference.qemu_command(qemu, kernel, image)
        print("Serial shell: type 'exit' or Ctrl-D to shut down; Ctrl-C interrupts the guest command.", file=sys.stderr, flush=True)
        if not os.isatty(sys.stdin.fileno()):
            print("Input EOF sends 'exit' to the guest shell.", file=sys.stderr, flush=True)
        status = bridge(command)
        return status if status >= 0 else 128 - status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--kernel", type=Path, help="use an existing Keruba raw Image")
    group.add_argument("--linux-image", type=Path, help="boot an existing Linux Image with the same archive")
    parser.add_argument("--busybox", type=Path, default=DEFAULT_BUSYBOX, help="pinned BusyBox binary")
    parser.add_argument("--archive-out", type=Path, help="save the generated initramfs to a new file")
    parser.add_argument("--qemu", default="qemu-system-aarch64")
    args = parser.parse_args()
    try:
        return run(args)
    except (LauncherError, reference.RunError, OSError, subprocess.SubprocessError) as error:
        print(f"linux shell: {error}", file=sys.stderr)
        return 1

if __name__ == "__main__":
    raise SystemExit(main())
