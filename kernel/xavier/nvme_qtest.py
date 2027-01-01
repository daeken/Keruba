#!/usr/bin/env python3
"""Run the read-only NVMe test on a temporary local QEMU controller."""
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

    fixture = scratch / "fixture.img"
    with fixture.open("wb") as out:
        for lba in range(4096):
            out.write(bytes(((lba * 17 + offset * 29) ^ (lba >> 8)) & 255 for offset in range(512)))
    original = hashlib.sha256(fixture.read_bytes()).digest()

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
            "-drive", "if=none,id=nvmdisk,format=raw,readonly=on,file=fixture.img",
            "-device", "nvme,serial=keruba-fixture,addr=04.0,drive=nvmdisk",
        ], cwd=scratch, stdout=trace, stderr=trace)
        try:
            for _ in range(100):
                if (scratch / socket).exists() or emulator.poll() is not None:
                    break
                time.sleep(0.02)
            if not (scratch / socket).exists():
                raise RuntimeError("QEMU did not open its local qtest socket")
            subprocess.run([
                test, "--ignored", "qemu_reads_fixture_through_pci_mmio", "--nocapture",
            ], cwd=scratch, env=dict(os.environ, KERUBA_NVME_QTEST=socket), timeout=20,
                check=True)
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

    if hashlib.sha256(fixture.read_bytes()).digest() != original:
        raise RuntimeError("QEMU fixture changed during the read-only test")
    print("Read-only fixture SHA-256 unchanged")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--qemu", default="qemu-system-x86_64")
    parser.add_argument("--rustc", default="rustc")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="keruba-nvme-") as temporary:
        run(args, Path(temporary))


if __name__ == "__main__":
    main()
