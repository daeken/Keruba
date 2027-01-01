#!/usr/bin/env python3
"""Run the sparse runtime reservation probe in one offline QEMU guest."""
import argparse
from pathlib import Path
import runpy
import stat
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
MARKERS = (b"GUARD-BOUNDARY-FORK-OK", b"GUARD-64G-OK", b"Keruba init wait status 0")


def run(args, directory):
    x86 = args.arch == "x86_64"
    target = "x86_64-none-elf" if x86 else "aarch64-none-elf"
    machine = "elf_x86_64" if x86 else "aarch64linux"
    options = ["-mno-sse", "-DPRESSURE"] if x86 else []
    tree = directory / "root"
    (tree / "sbin").mkdir(parents=True)
    (tree / "dev").mkdir()
    obj = directory / "probe.o"
    init = tree / "sbin/init"
    subprocess.run([
        args.clang, "--target=" + target, "-O2", "-ffreestanding",
        "-fno-stack-protector", "-fno-pic", *options, "-c", HERE / "probe.c", "-o", obj,
    ], check=True)
    subprocess.run([
        args.ld, "-m", machine, "-z", "max-page-size=4096", "-T", HERE / "init.ld",
        "-o", init, obj,
    ], check=True)

    disk_profile = runpy.run_path(str(ROOT / "scripts/linux_disk.py"))
    kernel = args.kernel.resolve(strict=True)
    if x86:
        ref = disk_profile["REF"]
        archive = directory / "initramfs.cpio"
        archive.write_bytes(ref.pack_newc([
            ref.Entry("init", stat.S_IFREG | 0o755, init.read_bytes()),
            ref.Entry("dev", stat.S_IFDIR | 0o755),
            ref.Entry("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        ]))
        cmd = disk_profile["qemu_command"](
            args.qemu or "qemu-system-x86_64", kernel, archive, None,
            cpus=2, x86=True, accel="tcg",
        )
        markers = (*MARKERS, b"GUARD-ROLLBACK-OK")
    else:
        image = directory / "Image"
        disk = directory / "root.img"
        subprocess.run([args.objcopy, "-O", "binary", kernel, image], check=True)
        subprocess.run([
            args.mke2fs, "-F", "-q", "-t", "ext4", "-b", "4096", "-I", "256",
            "-N", "256", "-m", "0", "-O",
            "none,extent,filetype,sparse_super,large_file,extra_isize,dir_nlink",
            "-d", tree, disk, "4096",
        ], check=True)
        cmd = disk_profile["qemu_command"](
            args.qemu or "qemu-system-aarch64", image, None, disk,
            cpus=2, root=True, readonly=True,
        )
        markers = MARKERS
    cmd[cmd.index("-m") + 1] = "192M" if x86 else "512M"
    result = subprocess.run(
        cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=45,
    )
    sys.stdout.buffer.write(result.stdout)
    sys.stdout.buffer.flush()
    result.check_returncode()
    if not all(marker in result.stdout for marker in markers):
        raise SystemExit("sparse runtime reservation smoke did not reach all completion markers")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=("x86_64", "aarch64"), default="x86_64")
    parser.add_argument("--kernel", type=Path, required=True, help="prebuilt runtime kernel ELF")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--ld", default="ld.lld")
    parser.add_argument("--objcopy", default="llvm-objcopy")
    parser.add_argument("--mke2fs", default="mke2fs")
    parser.add_argument("--qemu")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="keruba-sparse-guards-") as temporary:
        run(args, Path(temporary))


if __name__ == "__main__":
    main()
