#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare the Linux file mapping behavior used by Alpine's dynamic loader."""
import argparse
import json
from pathlib import Path
import stat
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import linux_smoke as smoke

REFERENCE = smoke.reference
SMOKE = ROOT / "compat/smoke"
SUCCESS = b"file-mmap-ok\r\n"


def build(out, clang):
    linker = smoke.linker_for(smoke.executable("rustc"))
    start, probe, binary = (out / name for name in ("start.o", "mapper.o", "mapper.elf"))
    subprocess.run([clang, *REFERENCE.COMPILE, "-c", str(SMOKE / "guest-start.S"),
                    "-o", str(start)], check=True)
    subprocess.run([clang, *REFERENCE.COMPILE, "-I", str(SMOKE), "-c",
                    str(Path(__file__).with_name("mapper.c")), "-o", str(probe)], check=True)
    subprocess.run([linker, *REFERENCE.LINK, str(start), str(probe), "-o", str(binary)], check=True)
    REFERENCE.elf_inventory(binary)
    payload = binary.read_bytes()
    # mov x0, #42; ret. The executable file deliberately ends within its first page.
    instructions = struct.pack("<II", 0xd2800540, 0xd65f03c0)
    archive = out / "initramfs.cpio"
    archive.write_bytes(smoke.archive_init(payload, [
        REFERENCE.Entry("code", stat.S_IFREG | 0o755, instructions),
        REFERENCE.Entry("proc", stat.S_IFDIR | 0o755),
    ]))
    return struct.unpack_from("<Q", payload, 24)[0], archive


def run(args):
    out = args.out.resolve()
    out.mkdir(parents=True)
    entry, archive = build(out, smoke.executable(args.clang))
    qemu = smoke.executable(args.qemu)
    for name, kernel in (("linux", args.linux_image), ("keruba", args.kernel)):
        logs = out / name
        logs.mkdir()
        command = REFERENCE.qemu_command(qemu, kernel.resolve(strict=True), archive, cpus=args.cpus)
        serial, stderr, status = smoke.boot(command, 30, logs)
        (logs / "process.json").write_text(json.dumps({"argv": command, "status": status}) + "\n")
        if stderr or status:
            raise smoke.SmokeError(f"{name} QEMU failed; see {logs}")
        if name == "keruba":
            smoke.check_success(serial, status, entry, SUCCESS, 0, cpus=args.cpus)
        elif SUCCESS not in serial or b"Attempted to kill init! exitcode=0x00000000" not in serial:
            raise smoke.SmokeError(f"Linux did not report a successful PID 1 exit; see {logs}")
        print(f"PASS {name} file mapping ({args.cpus} CPUs)")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("out", type=Path, help="new directory for the probe and serial logs")
    cli.add_argument("--kernel", type=Path, required=True, help="Keruba AArch64 initramfs Image")
    cli.add_argument("--linux-image", type=Path, required=True, help="Linux AArch64 reference Image")
    cli.add_argument("--clang", default="clang")
    cli.add_argument("--qemu", default="qemu-system-aarch64")
    cli.add_argument("--cpus", type=int, choices=range(1, 5), default=4)
    run(cli.parse_args())
