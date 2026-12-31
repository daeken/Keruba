#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the six freestanding SMP probes as static Linux x86-64 ELFs."""

import argparse
from pathlib import Path
import shutil
import struct
import subprocess

HERE = Path(__file__).resolve().parent
SMOKE = HERE.parents[1] / "smoke"
PROBES = ("smp", "smp-context", "smp-lifetime", "smp-job-control", "smp-times", "smp-stop")
COMPILE = (
    "--target=x86_64-linux-gnu", "-march=x86-64", "-Os", "-ffreestanding",
    "-fno-builtin", "-fno-stack-protector", "-fno-unwind-tables",
    "-fno-asynchronous-unwind-tables", "-fno-pic", "-fno-pie",
    "-Wall", "-Wextra", "-Werror",
)
LINK = (
    "-m", "elf_x86_64", "-static", "--build-id=none", "-z", "noexecstack",
    "-z", "separate-code", "-z", "max-page-size=4096",
)


def build_probes(out: Path, clang: str, linker: str) -> dict[str, Path]:
    out.mkdir(parents=True, exist_ok=True)

    def compile_source(source: Path) -> Path:
        obj = out / (source.name + ".o")
        command = [clang, *COMPILE]
        if source.suffix == ".c":
            command.extend(["-include", str(HERE / "raw-call.h")])
        subprocess.run([*command, "-c", str(source), "-o", str(obj)], check=True)
        return obj

    start = compile_source(HERE / "start.S")
    registers = compile_source(HERE / "smp-registers.S")
    output = {}
    flavor = ["-flavor", "gnu"] if Path(linker).name in {"rust-lld", "lld"} else []
    for name in PROBES:
        source_dir = HERE if name == "smp-context" else SMOKE
        objects = [start, compile_source(source_dir / (name + ".c"))]
        if name == "smp-context":
            objects.append(registers)
        binary = out / (name + ".elf")
        subprocess.run([linker, *flavor, *LINK, *map(str, objects), "-o", str(binary)], check=True)
        with binary.open("rb") as image:
            header = image.read(20)
        if header[:7] != b"\x7fELF\x02\x01\x01" or struct.unpack_from("<HH", header, 16) != (2, 62):
            raise ValueError(f"{binary} is not a little-endian x86-64 ELF executable")
        output[name] = binary
    return output


def find_linker() -> str:
    linker = shutil.which("ld.lld") or shutil.which("rust-lld")
    if linker is not None:
        return linker
    rustc = shutil.which("rustc")
    if rustc is not None:
        rustlib = subprocess.check_output([rustc, "--print", "target-libdir"], text=True).strip()
        linker = Path(rustlib).parent / "bin" / "rust-lld"
        if linker.is_file():
            return str(linker)
    raise FileNotFoundError("ld.lld or rust-lld is required; set --linker to its path")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--linker")
    args = parser.parse_args()
    for path in build_probes(args.out, args.clang, args.linker or find_linker()).values():
        print(path)


if __name__ == "__main__":
    main()
