"""Verify Boot 120's NVK compute runs and separate Tegra control observations."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import struct
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL, COMPUTE_REV, CLOCK_REV = "a2790ec5", "078ccad", "d37d56c5"
SERIAL = "first-serial.rx scoped"
LINUX_CLOCK, EXECUTABLE = BASELINES = ("native120/clock120.txt", "nvk-stage/compute120")
COMPUTE, COLD, DMA, CLOCK, MEMORY, QUERY, SUBMIT, INFO, VECTOR = LOGS = (
    "compute-120.log", "cold-120.log", "dma-120.log", "clock-120.log", "memory-120.log",
    "query-120.log", "submit-120.log", "info-120.log", "vector-120.log",
)
NAMES = (SERIAL, *BASELINES, *LOGS)
SOURCES = {
    f"{COMPUTE_REV}:compat/xavier/nvk-compute/vector.c":
        "eec70765362ea155d9f77e0e7a90694f243ec4e26d4b738c453c0f9b5c709368",
    f"{COMPUTE_REV}:compat/xavier/nvk-compute/vector.comp":
        "259a4c449fdb3bb2283d080da1d26800731d43d8a79e3fcaf65f062503fa055e",
    f"{CLOCK_REV}:compat/xavier/cuda/memory/clock-sync.c":
        "57c8b5b42b9a317a196b5e00d9e64ca327c22235a48f64576dce74a9e5890140",
}
BINARY_SHA = "b2439f6079962e2358242e78d57043d1e99b3a9e566dfd188b48037a020b9898"
PASS = "NVK_COMPUTE_HARDWARE PASS vector_add=257 block=128 groups=3 guard_words=2"
DISPATCH = "dispatch groups=3 local_size=128 elements=257"
SYNC = "PASS sync_ro_map=0x1f00000000 stride=4096 duplicate=stable"
RELEASE = "submit=pass class=0xc3c0 release=0x93d4087b completion=sync_file-poll guards=unchanged"
VF = "Keruba nvgpu Control(Gpu) ioctl=0xc018471d result=Ok(0)"
FUTEX = "Keruba nvgpu client syscall=98 detail=128 result=Err(-1)"


def digest(data):
    return sha256(data).hexdigest()


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def ordered(lines, markers, *, exact=False):
    cursor = iter(lines)
    for marker in markers:
        found = any(line == marker for line in cursor) if exact else any(
            marker in line for line in cursor
        )
        check(found, f"missing or out of order: {marker}")


def record():
    header, *blocks = (ROOT / "board-120.txt").read_text().strip().split("\n\n")
    boot, kernel, compute, clock, tree_row, *fingerprints = header.splitlines()
    check((boot, kernel, compute, clock) == ("boot 120", f"kernel {KERNEL}",
           f"compute probe {COMPUTE_REV}", f"clock-sync probe {CLOCK_REV}"), "boot and source revisions")
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check(tree and len(fingerprints) == len(NAMES), "kernel tree and fingerprint count")
    digests = {}
    for name, line in zip(NAMES, fingerprints):
        item = re.fullmatch(re.escape(name) + r" sha256 ([a-f0-9]{64})", line)
        check(item, f"{name} fingerprint")
        digests[name] = item[1]
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "excerpt heading")
        sections[title[1:-1]] = lines
    check(tuple(sections) == ("serial", LINUX_CLOCK, *LOGS), "excerpt sections")
    return tree[1], digests, sections


def verify_public(digests, sections):
    check(any('device="GV11B Tegra (NVK GV11B)"' in line for line in sections[COMPUTE]),
          "GV11B hardware device")
    ordered(sections[COMPUTE], ('driver="NVK" info="Mesa 25.0.7-2+deb13u1"', DISPATCH, PASS))
    check(sections[COLD] == [DISPATCH, PASS, "exit=0"] * 3, "three cache-disabled dispatches")
    for name, rate in ((LINUX_CLOCK, 1377000000), (CLOCK, 114750000)):
        check(sections[name] == ["running=./clock-sync120", f"clock=gpc type=actual hz={rate}",
                                 SYNC, "exit=0"], f"{name} actual clock and shared RO aperture")
    ordered(sections[MEMORY], ("sync_ro_map=reported gpu_va=0x1f00000000 sync_size=4096",
                               "PASS address-space", "PASS nvmap cpu_alias_bytes=65536",
                               "gpu_map_unmap=pass", "gpu_map=tested"))
    ordered(sections[DMA], ("completed_sync_file_roundtrip=pass", "PASS dma-buf kms-to-render",
                            "completed_sync_file_roundtrip=pass", "PASS dma-buf render-to-kms"))
    ordered(sections[QUERY], ("ioctl name=NVGPU_GPU_IOCTL_GET_ENGINE_INFO status=ok",
                              "ioctl name=NVGPU_GPU_IOCTL_CLK_GET_VF_POINTS status=ok",
                              "discovery=complete"))
    ordered(sections[SUBMIT], (RELEASE, "PASS channel setup=kernel-mediated submit=tested", "exit=0"))
    check(all(sections[name] == ["Terminated"] for name in (INFO, VECTOR)), "CUDA timeouts")
    serial = sections["serial"]
    ordered(serial, (VF, FUTEX, "cuda-exit=143", "  info.log", VF, FUTEX,
                     "cuda-exit=143", "  vector.log", SYNC, RELEASE, VF, FUTEX,
                     "tty-cuda=143", "  compute120", "compute-exit=0", PASS, "  compute.log",
                     PASS, "exit=0", PASS, "exit=0", PASS, "exit=0", "  cold.log"))
    guest = {m[2]: m[1] for line in serial if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    check(guest["compute120"] == digests[EXECUTABLE] == BINARY_SHA, "hardware probe executable")
    for name in LOGS:
        check(digests[name] == guest[name.replace("-120", "")], f"{name} guest checksum")


def verify_serial(raw, expected, excerpt):
    start = re.search(rb"(?m)^[a-f0-9]{64}  pr114\r\n", raw)
    end = re.search(rb"(?m)^[a-f0-9]{64}  cold\.log\r\n", raw)
    check(start and end and start.start() < end.start(), "bounded serial anchors")
    scoped = raw[start.start():end.end()]
    check(digest(scoped) == expected, "bounded serial digest")
    text = scoped.decode(errors="replace")
    ordered((line.strip() for line in text.splitlines()), excerpt, exact=True)
    for command, status in (("timeout -k 2 16 /opt/cuda/run --info", "cuda-exit=143"),
                            ("timeout -k 2 16 /opt/cuda/run >vector.log", "cuda-exit=143"),
                            ("timeout -k 2 6 /opt/cuda/run --info", "tty-cuda=143")):
        run = text.split(command, 1)[1].split(f"\n{status}\r", 1)[0]
        traces = [line for line in run.splitlines() if line.startswith("Keruba nvgpu ")]
        check(traces[-2:] == [VF, FUTEX], f"last traced calls for {command}")
    initial, cold = text.split("MESA_SHADER_CACHE_DISABLE=true timeout -k 2 27", 1)
    initial = initial.split("chmod +x compute120", 1)[1]
    for run, count in ((initial, 1), (cold, 3)):
        check(run.count("Keruba render EXEC done=2 channel=2") == count
              and run.count("Keruba render closed slot=0 completions=4") == count,
              f"kernel EXEC evidence for {count} compute runs")


def verify_elf(data):
    check(data[:7] == b"\x7fELF\x02\x01\x01", "64-bit little-endian ELF")
    elf_type, machine = struct.unpack_from("<HH", data, 16)
    check(elf_type == 3 and machine == 183, "position-independent AArch64 executable")
    table = struct.unpack_from("<Q", data, 32)[0]
    stride, count = struct.unpack_from("<HH", data, 54)
    headers = [struct.unpack_from("<I", data, table + stride * i)[0] for i in range(count)]
    check(3 in headers and 2 in headers, "ELF interpreter and dynamic linking metadata")


def verify_raw(board, support, tree, digests, sections):
    check((board / "source-tree").read_text().strip() == tree, "archived kernel tree")
    verify_serial((board / "first-serial.rx").read_bytes(), digests[SERIAL], sections["serial"])
    logs = {}
    for name in (*BASELINES, *LOGS):
        contents = ((support if name in BASELINES else board) / name).read_bytes()
        check(digest(contents) == digests[name], f"original {name} SHA-256")
        if name == EXECUTABLE:
            verify_elf(contents)
        else:
            logs[name] = contents
            ordered(contents.decode().splitlines(), sections[name], exact=True)
    check(logs[COLD] == (logs[COMPUTE] + b"exit=0\n") * 3, "full cache-disabled run logs")
    check(re.sub(rb"hz=\d+", b"hz=<rate>", logs[LINUX_CLOCK]) ==
          re.sub(rb"hz=\d+", b"hz=<rate>", logs[CLOCK]), "identical RO mapping checks")
    for name in (INFO, VECTOR):
        check(not re.search(rb"(?m)^(?:driver_api=|device=|CUDA_HARDWARE)", logs[name]),
              f"{name} stopped before device enumeration")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT120", "SUPPORT_ROOT"))
    parser.add_argument("--git", action="store_true", help="verify local kernel and probe revisions")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        verify_public(digests, sections)
        if args.raw:
            verify_raw(*args.raw, tree, digests, sections)
        if args.git:
            actual = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"],
                                             cwd=ROOT, text=True).strip()
            check(actual == tree, "kernel Git tree")
            for source, expected in SOURCES.items():
                data = subprocess.check_output(["git", "show", source], cwd=ROOT)
                check(digest(data) == expected, f"{source} Git source checksum")
    except (IndexError, KeyError, OSError, ValueError, struct.error, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 120 NVK compute passes, Tegra clock and aperture, and CUDA timeouts verified")
    if args.raw:
        print("Original logs, bounded serial, and measured AArch64 executable verified")
    if args.git:
        print("Kernel tree, compute sources, and clock probe revision verified")


if __name__ == "__main__":
    main()
