#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run BusyBox with one disposable raw ext4 image on a modern VirtIO block device."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import stat
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SHELL = runpy.run_path(str(ROOT / "scripts/linux_shell.py"))
REF = SHELL["reference"]
VDA_MAJOR = 254
X86 = SHELL["X86"]


def qemu_command(qemu, kernel, archive, disk, *, cpus=1, readonly=False, root=False, x86=False,
                 accel=None, bootstrap=False):
    """The JSON form keeps paths containing commas distinct from QEMU options."""
    if x86:
        # The developer profile needs the NIC even for a disk-only test.
        # Leave the user-mode network restricted, with no port forwarding.
        command = X86["qemu_command"](qemu, kernel, archive, cpus=cpus, disk=disk, readonly=readonly,
                                     root=root, accel=accel or X86["DEFAULT_ACCEL"], network=bootstrap)
        if bootstrap:
            command[command.index("-m") + 1] = "3072M"
        return command
    if bootstrap:
        raise ValueError("this disk fixture supports --bootstrap on x86-64 only")
    command = SHELL["qemu_command"](qemu, kernel, archive, cpus=cpus)
    machine = command.index("-machine") + 1
    command[machine] = command[machine].replace("virtio-mmio-transports=0", "virtio-mmio-transports=32")
    if root:
        start = command.index("-initrd")
        del command[start:start+2]
        command[command.index("-append") + 1] = (
            "console=ttyAMA0,115200n8 root=/dev/vda rootwait rootfstype=ext4 "
            + ("ro" if readonly else "rw") + " init=/sbin/init panic=1"
        )
    return [*command, "-global", "virtio-mmio.force-legacy=false", *block_options(disk, readonly)]


def fixture_command(*args, **kwargs):
    """Start test guests on a common RTC, after the pinned filesystem epoch."""
    # A wall-clock guest can run a second ahead of the separate offline
    # checker and produce a spurious last-mount-in-the-future warning.
    command = qemu_command(*args, **kwargs)
    if kwargs.get("x86"):
        # Recovery cases require Linux's full journal replay message.
        index = command.index("-append") + 1
        command[index] = command[index].replace(" quiet ", " ")
    return [*command, "-rtc", "base=2025-01-01T00:00:00,clock=vm"]


def block_options(disk, readonly):
    """Attach one raw data file using the modern MMIO block transport."""
    # Keep a launch path spelled as it was on its original host during review.
    device = {"driver": "raw", "node-name": "rootfs", "read-only": readonly,
              "file": {"driver": "file", "filename": str(Path(disk).absolute()), "read-only": readonly}}
    return ["-blockdev", json.dumps(device),
            "-device", "virtio-blk-device,drive=rootfs"]


def archive(busybox, *, x86=False):
    entries = SHELL["archive_entries"](busybox, x86=x86)
    e = REF.Entry
    entries += [e("mnt", stat.S_IFDIR | 0o755),
                e("dev/vda", stat.S_IFBLK | 0o600, major=VDA_MAJOR, minor=0)]
    entries += [e("bin/" + name, stat.S_IFLNK | 0o777, b"busybox")
                for name in ("mount", "umount", "df")]
    return REF.pack_newc(entries)


def run(args):
    disk = args.disk.expanduser()
    if not args.create and (args.modern or args.journal or args.inodes != 256
                            or args.size_mib != 16 or args.blocks_per_group is not None):
        raise ValueError("disk format and geometry options require --create")
    if args.create:
        fixture = runpy.run_path(str(ROOT / "compat/ext4/fixture.py"))
        print(f"Creating {disk}", file=sys.stderr)
        fixture["create"](disk, busybox=args.busybox, boot=args.root,
                          modern=args.modern, journal=args.journal, inodes=args.inodes,
                          size_mib=args.size_mib, blocks_per_group=args.blocks_per_group, x86=args.x86_64)
    if not disk.is_file():
        raise ValueError("supply a raw ext4 image file or use --create with a new path")
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError("missing QEMU")
    version = subprocess.check_output([qemu, "--version"], text=True).splitlines()[0]
    expected = "QEMU emulator version " + REF.QEMU_VERSION
    if not args.x86_64 and version != expected and not version.startswith(expected + " "):
        raise ValueError(f"{expected} required, got {version}")
    kernel = args.kernel or args.linux_image
    if kernel is None:
        build = ["bash", "scripts/linux_build.sh", "--disk"]
        if args.x86_64:
            build.append("--x86_64")
        result = subprocess.run(build, cwd=ROOT, stdout=subprocess.PIPE, text=True, check=True)
        kernel = Path(result.stdout.splitlines()[-1])
    with tempfile.TemporaryDirectory(prefix="keruba-disk-") as folder:
        initrd = Path(folder) / "initramfs.cpio"
        if not args.root:
            initrd.write_bytes(archive(args.busybox.read_bytes(), x86=args.x86_64))
        command = qemu_command(qemu, kernel.resolve(strict=True), initrd, disk, cpus=args.cpus,
                               readonly=args.read_only, root=args.root, x86=args.x86_64, accel=args.accel)
        print(f"Disk {disk} ({'read-only' if args.read_only else 'read-write'}). "
              "Exit the shell to power off the guest.", file=sys.stderr)
        if args.root and args.linux_image and not args.read_only:
            print("Before exiting Linux, run sync and then "
                  "mount -n -t ext4 -o remount,ro /dev/vda / to leave a clean root.", file=sys.stderr)
        # Alpine ash includes the current hostname and home directory in PS1.
        # Allow the hostname to differ between a Linux and Keruba disk boot.
        if args.root and not args.x86_64:
            return SHELL["bridge"](command, prompts=(b"keruba$ ", b":~# "))
        return SHELL["bridge"](command)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("disk", type=Path, help="local raw filesystem image, modified in place unless --read-only")
    cli.add_argument("--create", action="store_true", help="create the fixture at a new path first")
    cli.add_argument("--modern", action="store_true",
                     help="create with mke2fs default features except the journal")
    cli.add_argument("--journal", action="store_true",
                     help="create with modern features and an internal journal")
    cli.add_argument("--size-mib", type=int, default=16,
                     help="new disk size in MiB (up to 512 on modern formats)")
    cli.add_argument("--blocks-per-group", type=int, help="new modern disk group size in 4 KiB blocks")
    cli.add_argument("--inodes", type=int, choices=(256, 512, 4096), default=256,
                     help="new disk inode count (4096 requires --modern or --journal)")
    cli.add_argument("--read-only", action="store_true", help="expose a read-only block device")
    cli.add_argument("--root", action="store_true", help="boot /sbin/init from disk with no initramfs")
    cli.add_argument("--cpus", type=int, choices=(1, 2, 3, 4), default=1)
    X86["options"](cli)
    cli.add_argument("--qemu")
    cli.add_argument("--busybox", type=Path)
    kernels = cli.add_mutually_exclusive_group()
    kernels.add_argument("--kernel", type=Path, help="prebuilt Keruba Image with disk support")
    kernels.add_argument("--linux-image", type=Path, help="use Linux for the reference guest")
    try:
        args = cli.parse_args()
        X86["defaults"](cli, args)
        args.qemu = args.qemu or "qemu-system-aarch64"
        args.busybox = args.busybox or SHELL["DEFAULT_BUSYBOX"]
        return run(args)
    except (ValueError, RuntimeError, OSError, subprocess.SubprocessError, SHELL["LauncherError"]) as e:
        print(f"Disk launch failed: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
