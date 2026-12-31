# SPDX-License-Identifier: MIT
"""Shared q35 profile for Keruba PVH and Linux bzImage guests."""
import argparse
import json
from pathlib import Path
import sys

MACHINE = "pc-q35-9.2"
DEFAULT_QEMU = "qemu-system-x86_64"
DEFAULT_ACCEL = "kvm" if sys.platform.startswith("linux") else "tcg"
LINUX_SHA = "9954d8c2559a05621a177051bb507f8ef4671603e11f736f15eb00c0bf60ce15"
DROPBEARKEY_SHA = "c4bc293d745377bc245cd1b1a9c7b5d05a298c945c2647bf30ffcccf372e5cf6"
GUESTBIN = Path.home() / "keruba-oracle/x86_64/guestbin"
BUSYBOX_SHA = "37a231ea6e957223e8961bcca06bdeafb13587a6530b5ff21fb8240ecd352346"
DROPBEAR_SHA = "4ad0212d7a68ceada18af4cfbc9206e2eb2af4e2d01c204c88f657eb55543709"


def options(parser: argparse.ArgumentParser):
    parser.add_argument("--x86_64", action="store_true", help="use the x86-64 q35 guest profile")
    parser.add_argument("--accel", choices=("kvm", "tcg"), help="x86-64 accelerator (KVM on Linux, TCG elsewhere)")


def defaults(parser, args):
    if not args.x86_64:
        if args.accel:
            parser.error("--accel requires --x86_64")
        return
    args.accel = args.accel or DEFAULT_ACCEL
    for name, value in (("qemu", DEFAULT_QEMU), ("busybox", GUESTBIN / "busybox"),
                        ("dropbear", GUESTBIN / "dropbear"), ("dropbearkey", GUESTBIN / "dropbearkey")):
        if hasattr(args, name) and not getattr(args, name):
            setattr(args, name, value)


def qemu_command(qemu, kernel, archive, *, cpus=1, accel=DEFAULT_ACCEL, network=False,
                 port=None, disk=None, readonly=False, root=False, serial=None):
    """Use the same board, command line and devices on either side of a pair."""
    if type(cpus) is not int or not 1 <= cpus <= 4:
        raise ValueError("the q35 profile supports one to four CPUs")
    if accel not in ("kvm", "tcg"):
        raise ValueError("unsupported q35 accelerator")
    if port is not None and (not network or type(port) is not int or not 1 <= port <= 65535):
        raise ValueError("invalid local SSH port")
    if root and disk is None:
        raise ValueError("ext4 root requires a disk")
    command = [
        str(qemu), "-machine", MACHINE, "-accel", accel,
        "-cpu", "host,-x2apic" if accel == "kvm" else "qemu64",
        "-smp", str(cpus), "-m", "512M", "-no-user-config", "-nodefaults",
        "-display", "none", "-monitor", "none", "-serial", f"file:{serial}" if serial else "stdio",
        "-no-reboot", "-kernel", str(kernel),
    ]
    if network:
        net = "user,id=net0,restrict=on,ipv6=off"
        if port is not None:
            net += f",hostfwd=tcp:127.0.0.1:{port}-10.0.2.15:22"
        command += [
            "-netdev", net,
            "-device", "virtio-net-pci,disable-legacy=on,netdev=net0,mac=52:54:00:12:34:56",
            "-object", "rng-random,filename=/dev/urandom,id=rng0",
            "-device", "virtio-rng-pci,disable-legacy=on,rng=rng0",
        ]
    else:
        command += ["-nic", "none"]
    if disk is not None:
        # Offline review also reconstructs launches recorded on other hosts.
        # Preserve absolute names such as Linux /home even when that directory
        # is a symlink on the reviewing machine.
        device = {"driver": "raw", "node-name": "rootfs", "read-only": readonly,
                  "file": {"driver": "file", "filename": str(Path(disk).absolute()), "read-only": readonly}}
        command += ["-blockdev", json.dumps(device), "-device", "virtio-blk-pci,disable-legacy=on,drive=rootfs"]
    if root:
        mode = "ro" if readonly else "rw"
        init = f"root=/dev/vda rootwait rootfstype=ext4 {mode} init=/sbin/init"
    else:
        if archive is not None:
            command += ["-initrd", str(archive)]
        init = "rdinit=/init"
    return [*command, "-append", f"console=ttyS0,115200 {init} quiet panic=-1"]
