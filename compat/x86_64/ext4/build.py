#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a freestanding x86-64 Linux ext4 probe from its C source."""

import argparse
from pathlib import Path
import runpy
import shlex
import shutil
import struct
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
COMPILE = (
    "--target=x86_64-linux-gnu", "-Os", "-ffreestanding", "-fno-builtin",
    "-fno-stack-protector", "-fno-unwind-tables", "-fno-asynchronous-unwind-tables",
    "-fno-pic", "-fno-pie", "-Wall", "-Wextra", "-Werror",
)
LINK = (
    "-flavor", "gnu", "-m", "elf_x86_64", "-static", "--build-id=none",
    "-z", "noexecstack", "-z", "separate-code", "-z", "max-page-size=4096",
)


def default_linker():
    linker = shutil.which("ld.lld")
    if linker:
        return linker
    rustc = shutil.which("rustc") or str(Path.home() / ".cargo/bin/rustc")
    linker_for = runpy.run_path(str(ROOT / "scripts/linux_smoke.py"))["linker_for"]
    return linker_for(rustc)


def static_elf(binary):
    elf = binary.read_bytes()
    if len(elf) < 64 or elf[:7] != b"\x7fELF\x02\x01\x01":
        raise ValueError(f"{binary} is not little-endian ELF64")
    _, kind, machine, _, _, offset, _, _, _, size, count, *_ = struct.unpack_from(
        "<16sHHIQQQIHHHHHH", elf
    )
    if kind != 2 or machine != 62 or size != 56 or not count or offset + size * count > len(elf):
        raise ValueError(f"{binary} is not an x86-64 executable with complete program headers")
    for entry in range(offset, offset + size * count, size):
        kind = struct.unpack_from("<I", elf, entry)[0]
        if kind in (2, 3):
            raise ValueError(f"{binary} contains a dynamic or interpreter header")
    return elf


def build(out, clang, source, *, linker=None):
    """Write the ELF and build log under out, and return the ELF bytes."""
    out = Path(out).resolve()
    source = Path(source).resolve(strict=True)
    out.mkdir(parents=True, exist_ok=True)
    linker = linker or default_linker()
    start = out / f"{source.stem}.start.o"
    obj = out / f"{source.stem}.o"
    binary = out / f"{source.stem}.elf"
    log_path = out / f"{source.stem}.build.log"
    commands = (
        [clang, *COMPILE, "-c", str(HERE / "guest-start.S"), "-o", str(start)],
        [clang, *COMPILE, "-I", str(HERE), "-I", str(ROOT / "compat/ext4"),
         "-c", str(source), "-o", str(obj)],
        [linker, *LINK, str(start), str(obj), "-o", str(binary)],
    )
    with log_path.open("xb") as log:
        for command in commands:
            log.write(("$ " + shlex.join(command) + "\n").encode())
            log.flush()
            try:
                subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, check=True, timeout=120)
            except (OSError, subprocess.SubprocessError) as error:
                raise RuntimeError(f"ext4 probe build failed. See {log_path}") from error
    return static_elf(binary)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--linker", help="path to ld.lld or rust-lld")
    args = parser.parse_args()
    try:
        build(args.out, args.clang, args.source, linker=args.linker)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")
    print(args.out / f"{args.source.stem}.elf")


if __name__ == "__main__":
    main()
