#!/usr/bin/env python3
"""Run NVMe tests on local QEMU controllers with disposable fixtures."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def run(args, scratch):
    test = scratch / "nvme-host-check"
    subprocess.run([
        args.rustc, "--edition=2024", "--test", "-D", "warnings", "-C", "opt-level=s",
        "-C", "codegen-units=1", "-C", "relocation-model=static",
        HERE / "nvme.rs", "-o", test,
    ], cwd=ROOT, check=True)
    subprocess.run([test], cwd=scratch, check=True)
    read_only = scratch / "read-only"
    read_only.mkdir()
    run_fixture(args, read_only, test, writable=False)
    if args.write_test:
        writable = scratch / "writable"
        writable.mkdir()
        run_fixture(args, writable, test, writable=True)


def run_fixture(args, scratch, test, *, writable):
    fixture = scratch / "fixture.img"
    with fixture.open("xb") as out:
        for lba in range(4096):
            out.write(bytes(((lba * 17 + offset * 29) ^ (lba >> 8)) & 255 for offset in range(512)))
    original = fixture.read_bytes()
    drive = "if=none,id=nvmdisk,format=raw,file=fixture.img,"
    drive += "readonly=off,cache=writeback" if writable else "readonly=on"
    case = (
        "qemu_writes_disposable_fixture_and_flushes" if writable
        else "qemu_reads_fixture_through_pci_mmio"
    )

    # Park the only CPU at reset. The clock runs for NVMe queue timers
    # without a firmware PCI driver competing with the qtest host.
    rom = bytearray(65536)
    rom[-16:-12] = bytes((0xfa, 0xf4, 0xeb, 0xfd))
    (scratch / "bios.bin").write_bytes(rom)
    socket = "qtest.sock"
    trace_path = scratch / "qemu.log"
    with trace_path.open("wb") as trace:
        emulator = subprocess.Popen([
            args.qemu, "-machine", "q35", "-accel", "tcg", "-m", "64M",
            "-no-user-config", "-nodefaults", "-display", "none", "-serial",
            "none", "-monitor", "none", "-nic", "none", "-bios", "bios.bin",
            "-qtest", f"unix:{socket},server=on,wait=off",
            "-drive", drive,
            "-device", "nvme,serial=keruba-fixture,addr=04.0,drive=nvmdisk",
        ], cwd=scratch, stdout=trace, stderr=trace)
        try:
            for _ in range(100):
                if (scratch / socket).exists() or emulator.poll() is not None:
                    break
                time.sleep(0.02)
            if not (scratch / socket).exists():
                raise RuntimeError("QEMU did not open its local qtest socket")
            env = dict(os.environ, KERUBA_NVME_QTEST=socket,
                       KERUBA_NVME_QTEST_WRITE="1" if writable else "0")
            subprocess.run([test, "--ignored", case, "--nocapture"],
                           cwd=scratch, env=env, timeout=20, check=True)
        except (OSError, RuntimeError, subprocess.SubprocessError):
            print(trace_path.read_bytes()[-4000:].decode(errors="replace"), file=sys.stderr)
            raise
        finally:
            if emulator.poll() is None:
                emulator.terminate()
            try:
                emulator.wait(timeout=5)
            except subprocess.TimeoutExpired:
                emulator.kill()
                emulator.wait()

    observed = fixture.read_bytes()
    if writable:
        expected = bytearray(original)
        expected[37 * 512:45 * 512] = bytes(((i * 13) ^ 0xa5) & 255 for i in range(4096))
        expected[59 * 512:62 * 512] = bytes(((i * 7) ^ 0x6c) & 255 for i in range(3 * 512))
        if observed != expected:
            raise RuntimeError("QEMU fixture differs outside the verified writes or lost written data")
        print("Writable fixture contains both flushed transfers and identical neighboring sectors")
    else:
        if hashlib.sha256(observed).digest() != hashlib.sha256(original).digest():
            raise RuntimeError("QEMU fixture changed during the read-only test")
        print("Read-only fixture SHA-256 unchanged")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--write-test", action="store_true",
                        help="also write and flush a separate temporary fixture")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="keruba-nvme-") as temporary:
        run(args, Path(temporary))


if __name__ == "__main__":
    main()
