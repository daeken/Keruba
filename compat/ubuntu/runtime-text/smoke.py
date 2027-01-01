#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot an offline runtime Server guest and check immutable text sharing."""
import argparse
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
ARCHES = {
    "x86_64": ("x86_64-none-elf", "elf_x86_64", "qemu-system-x86_64", "b829000000c3", 4),
    "aarch64": ("aarch64-none-elf", "aarch64linux", "qemu-system-aarch64", "20058052c0035fd6", 2),
}
PAGE = 4096
MARKERS = (
    b"TEXT-EXEC-OK",
    b"TEXT-SHARING-OK",
    b"TEXT-RESIDENT-OK",
    b"Keruba init wait status 0",
    b"Keruba SMP outstanding_at_stop=0",
    b"Keruba power down",
)


def build_fixture(args, directory):
    target, elf, _, code, _ = ARCHES[args.arch]
    tree = directory / "root"
    (tree / "sbin").mkdir(parents=True)
    (tree / "dev").mkdir()
    obj = directory / "probe.o"
    arch_flags = ["-mno-sse"] if args.arch == "x86_64" else []
    subprocess.run([
        args.clang, "--target=" + target, "-O2", "-ffreestanding", "-fno-stack-protector",
        "-fno-pic", *arch_flags, "-c", HERE / "probe.c", "-o", obj,
    ], check=True)
    subprocess.run([
        args.ld, "-m", elf, "-z", "max-page-size=4096", "-T", HERE / "init.ld",
        "-o", tree / "sbin/init", obj,
    ], check=True)

    with (tree / "payload").open("wb") as source:
        stub = bytes.fromhex(code)
        source.write(stub.ljust(PAGE, b"\0") * 128)
        source.truncate(24 << 20)

    disk = directory / "root.img"
    subprocess.run([
        args.mke2fs, "-F", "-q", "-t", "ext4", "-b", str(PAGE), "-I", "256",
        "-N", "256", "-m", "0", "-O",
        "none,extent,filetype,sparse_super,large_file,extra_isize,dir_nlink",
        "-d", tree, disk, "4096",
    ], check=True)
    return disk


def boot(args, disk, directory):
    _, _, default_qemu, _, cpus = ARCHES[args.arch]
    x86 = args.arch == "x86_64"
    kernel = args.kernel.resolve(strict=True)
    if not x86:
        image = directory / "Image"
        subprocess.run([args.objcopy, "-O", "binary", kernel, image], check=True)
        kernel = image
    disk_profile = runpy.run_path(str(ROOT / "scripts/linux_disk.py"))
    command = disk_profile["qemu_command"](
        args.qemu or default_qemu, kernel, None, disk, cpus=cpus, root=True,
        x86=x86, accel="tcg" if x86 else None,
    )
    command[command.index("-m") + 1] = "512M"
    result = subprocess.run(
        command, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        timeout=30,
    )
    sys.stdout.buffer.write(result.stdout)
    sys.stdout.buffer.flush()
    result.check_returncode()
    lines = result.stdout.splitlines()
    if ([line for line in lines if line in MARKERS] != list(MARKERS)
            or any(b"TEXT FAIL" in line or b"Keruba panic" in line for line in lines)
            or lines.count(f"Keruba SMP online={cpus}".encode()) != 1):
        raise SystemExit("incomplete runtime text smoke or guest failure")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=ARCHES, default="x86_64")
    parser.add_argument("--kernel", type=Path, required=True, help="runtime Server kernel ELF")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--ld", default="ld.lld")
    parser.add_argument("--objcopy", default="llvm-objcopy")
    parser.add_argument("--mke2fs", default="mke2fs")
    parser.add_argument("--qemu")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="keruba-runtime-text-") as temporary:
        directory = Path(temporary)
        boot(args, build_fixture(args, directory), directory)


if __name__ == "__main__":
    main()
