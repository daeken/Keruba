#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the static x86-64 guest probes without a Linux sysroot."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
COMMON = HERE.parents[1] / "smoke"
SHARED_C = ("execat-groups", "execat-helper", "file-io", "pty-guest", "task-name")
LOCAL_C = (
    "clock", "exec", "exec-helper", "exec-rollback", "guard", "pipe", "preempt",
    "range", "signal", "tty", "tty-input", "vm",
)
STANDALONE = ("signal-context",)
PROGRAMS = LOCAL_C + SHARED_C + STANDALONE
RUNTIME_ONLY = ("map32",)
ASSEMBLY = {"exec": "exec-calls.S", "preempt": "preempt-state.S", "signal": "signal-state.S"}

COMPILE = [
    "--target=x86_64-linux-gnu", "-march=x86-64", "-Os", "-ffreestanding",
    "-fno-builtin", "-fno-stack-protector", "-fno-unwind-tables",
    "-fno-asynchronous-unwind-tables", "-fno-pic", "-fno-pie",
    "-Wall", "-Wextra", "-Werror",
]
LINK = [
    "-static", "--build-id=none", "--image-base=0x400000", "-z", "noexecstack",
    "-z", "separate-code", "-z", "max-page-size=4096",
]


def default_lld():
    for name in ("ld.lld", "lld"):
        path = shutil.which(name)
        if path:
            return path
    rustc = shutil.which("rustc") or Path.home() / ".cargo/bin/rustc"
    if not Path(rustc).is_file():
        raise RuntimeError("locate ld.lld with --ld")
    sysroot = subprocess.check_output([rustc, "--print", "sysroot"], text=True).strip()
    version = subprocess.check_output([rustc, "-vV"], text=True)
    host = next(line.removeprefix("host: ") for line in version.splitlines() if line.startswith("host: "))
    return str(Path(sysroot) / "lib/rustlib" / host / "bin/rust-lld")


def build(out: Path, programs=PROGRAMS, clang="clang", ld=None):
    """Return a map of requested program names to their linked ELF paths."""
    ld = ld or default_lld()
    flavor = ["-flavor", "gnu"] if Path(ld).name in {"lld", "rust-lld"} else []
    out.mkdir(parents=True, exist_ok=True)
    start = out / "guest-start.o"

    def compile(source, obj, flags=()):
        subprocess.run([clang, *COMPILE, *flags, "-c", source, "-o", obj], check=True)

    compile(HERE / "guest-start.S", start)
    binaries = {}
    for program in programs:
        obj = out / f"{program}.o"
        if program in STANDALONE:
            compile(HERE / f"{program}.S", obj)
            objects = [obj]
        else:
            if program in SHARED_C:
                compile(COMMON / f"{program}.c", obj, ("-include", HERE / "common-call.h"))
            else:
                compile(HERE / f"{program}.c", obj)
            objects = [start, obj]
        if program in ASSEMBLY:
            asm = HERE / ASSEMBLY[program]
            asm_obj = out / f"{asm.stem}.o"
            compile(asm, asm_obj)
            objects.append(asm_obj)
        binary = out / f"{program}.elf"
        subprocess.run([ld, *flavor, *LINK, *objects, "-o", binary], check=True)
        binaries[program] = binary
    return binaries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--clang", default=os.getenv("CLANG", "clang"))
    parser.add_argument("--ld", default=os.getenv("LD_LLD"))
    parser.add_argument("programs", nargs="*", metavar="PROGRAM")
    args = parser.parse_args()
    for program in args.programs:
        if program not in PROGRAMS + RUNTIME_ONLY:
            parser.error(f"unknown program {program!r}. Choose from {', '.join(PROGRAMS + RUNTIME_ONLY)}")
    try:
        build(args.out, args.programs or PROGRAMS, args.clang, args.ld)
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"smoke build failed: {error}\n")


if __name__ == "__main__":
    main()
