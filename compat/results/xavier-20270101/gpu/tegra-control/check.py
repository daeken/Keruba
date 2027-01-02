"""Verify the Boot 118 Tegra control and memory probes against Jetson Linux."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL = "bdea1b4"
SERIAL = "live-first.rx scoped"
LINUX_QUERY, LINUX_MEMORY = BASELINES = "cuda111/query.log", "native118/memory118.txt"
QUERY, MEMORY, INFO, VECTOR, DMA = LOGS = (
    "query-118.log", "memory-118.log", "info-118.log", "vector-118.log", "dma-118.log",
)
NAMES = (SERIAL, *BASELINES, *LOGS)
QUERY_DIFFERENCES = ("gpu_ioctl_last ", "nvhost flags=", "nvmap_heaps ", "nvmap_heap ",
                     "ioctl name=NVMAP_IOC_QUERY_HEAP_PARAMS ")


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def ordered(lines, expected, *, exact=True):
    cursor = iter(lines)
    for item in expected:
        match = any(line == item for line in cursor) if exact else any(
            item in line for line in cursor
        )
        check(match, f"missing or out of order: {item}")


def record():
    header, *blocks = (ROOT / "board-118.txt").read_text().strip().split("\n\n")
    boot, kernel, tree, *fingerprints = header.splitlines()
    check((boot, kernel) == ("boot 118", f"kernel {KERNEL}"), "boot and kernel")
    match = re.fullmatch(r"tree ([a-f0-9]{40})", tree)
    check(match and len(fingerprints) == len(NAMES), "source tree and fingerprint count")
    digests = {}
    for name, line in zip(NAMES, fingerprints):
        entry = re.fullmatch(re.escape(name) + r" sha256 ([a-f0-9]{64})", line)
        check(entry, f"{name} fingerprint")
        digests[name] = entry[1]
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "excerpt heading")
        sections[title[1:-1]] = lines
    check(set(sections) == {"serial", "common query", *BASELINES, *LOGS}, "excerpt sections")
    return match[1], digests, sections


def stable_query(lines):
    return [re.sub(r" flags=0x[a-f0-9]+", "", line) if line.startswith("gpu chip=") else line
            for line in lines if not line.startswith(QUERY_DIFFERENCES)]


def stable_memory(lines):
    return [re.sub(r"(reserved_and_released|va)=0x[a-f0-9]+", r"\1=<VA>", line)
            for line in lines if not line.startswith("sync_ro_map=")]


def verify_public(sections, digests):
    common = sections["common query"]
    ordered(common, ("NVGPU_GPU_IOCTL_GET_CHARACTERISTICS status=ok",
                     "num_gpc=1", "va_bits=40", "tpc_mask gpc=0 value=0xf",
                     "fbp_l2_mask fbp=0 value=0x3", "vsms count=8",
                     "zcull_context bytes=164352", "clock domain=1 min_hz=114000000 max_hz=1377000000",
                     "nvhost_version value=2", "discovery=complete"), exact=False)
    linux, keruba = (sections[name] for name in (LINUX_QUERY, QUERY))
    check(stable_query(linux) == stable_query(keruba), "same GV11B identity")
    ordered(linux, ("flags=0x17fdd03df", "ctrl=40 tsg=12 debug=26 channel=128 as=12",
                    "mutexes=32 syncpts=704", "nvmap_heaps mask=0x12000000"), exact=False)
    ordered(keruba, ("flags=0x900002", "ctrl=38 tsg=-1 debug=-1 channel=-1 as=11",
                     "mutexes=0 syncpts=0", "nvmap_heaps mask=0x40000000"), exact=False)
    native, measured = (sections[name] for name in (LINUX_MEMORY, MEMORY))
    check(stable_memory(native) == stable_memory(measured), "matching memory probe outcomes")
    for lines, sync_result in ((native, "sync_ro_map=reported"), (measured, "errno=22")):
        ordered(lines, ("page_size=4096", sync_result, "PASS address-space", "exit=0",
                        "nvmap bytes=65536 heap=0x40000000 align=4096 coherency=3 contiguous=0",
                        "PASS nvmap cpu_alias_bytes=65536 phases=2 gpu_map=unrequested", "exit=0",
                        "gpu_map_unmap=pass", "PASS nvmap cpu_alias_bytes=65536 phases=2 gpu_map=tested",
                        "exit=0"), exact=False)
    dma = sections[DMA]
    ordered(dma, ("completed_sync_file_roundtrip=pass", "PASS dma-buf kms-to-render",
                  "completed_sync_file_roundtrip=pass", "imported_kms_map_dumb=pass",
                  "PASS dma-buf render-to-kms"), exact=False)
    checks = [line.rsplit("mismatches=", 1)[1] for line in dma if "verified_bytes=" in line]
    check(checks == ["0"] * 10, "separate PRIME probe pattern checks")
    serial = sections["serial"]
    transfers = {m[2]: m[1] for line in serial if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    for name in LOGS:
        check(transfers[name.replace("-118", "")] == digests[name], f"{name} guest checksum")
    check(all(sections[name] == ["Segmentation fault"] for name in (INFO, VECTOR)),
          "both CUDA probes terminated")
    ordered(serial, ("dma=0", "query=0", "Cache ioctl=0x80184301 result=Ok(0)",
                     "Control(Gpu) ioctl=0xc0104705 result=Ok(0)", "cuda-exit=139",
                     "Segmentation fault", "  info.log", "Cache ioctl=0x80184301 result=Ok(0)",
                     "Control(Gpu) ioctl=0xc0104705 result=Ok(0)", "cuda-exit=139",
                     "Segmentation fault", "  vector.log"), exact=False)


def verify_raw(board, baseline, tree, digests, sections):
    check((board / "source-tree").read_text().strip() == tree, "archived kernel tree")
    serial = (board / "live-first.rx").read_bytes()
    start = re.search(rb"(?m)^[a-f0-9]{64}  pr114\r\n", serial)
    end = re.search(rb"(?m)^[a-f0-9]{64}  vector\.log\r\n", serial)
    check(start and end and start.start() < end.start(), "bounded serial anchors")
    serial = serial[start.start():end.end()]
    check(sha256(serial).hexdigest() == digests[SERIAL], "bounded serial digest")
    lines = serial.decode(errors="replace").splitlines()
    ordered(lines, sections["serial"])
    ordered(lines, ("/opt/pr114 --dma-buf > dma.log", "dma=0", "scovery111 >query.log",
                    "query=0", ">memory.lo", "/opt/cuda/run --info >info.log",
                    "cuda-exit=139", "/opt/cuda/run >vector.log", "cuda-exit=139"), exact=False)
    logs = {}
    for name in (*BASELINES, *LOGS):
        data = ((baseline if name in BASELINES else board) / name).read_bytes()
        check(sha256(data).hexdigest() == digests[name], f"original {name} fingerprint")
        logs[name] = data.decode().splitlines()
        ordered(logs[name], sections[name])
    for name in (LINUX_QUERY, QUERY):
        ordered(logs[name], sections["common query"])
    check(stable_query(logs[LINUX_QUERY]) == stable_query(logs[QUERY]),
          "full control comparison outside explicitly reported differences")
    check(stable_memory(logs[LINUX_MEMORY]) == stable_memory(logs[MEMORY]), "full memory comparison")
    check(all(not any(line.startswith(("driver_api=", "device=", "CUDA_HARDWARE"))
                      for line in logs[name]) for name in (INFO, VECTOR)), "CUDA stopped before enumeration")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT118", "BASELINE_ROOT"),
                        help="verify Boot 118 archive and Linux probe log directory")
    parser.add_argument("--git", action="store_true", help="verify the local kernel tree")
    args = parser.parse_args()
    try:
        tree, digests, sections = record()
        verify_public(sections, digests)
        if args.raw:
            verify_raw(*args.raw, tree, digests, sections)
        if args.git:
            rev = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"],
                                          cwd=ROOT, text=True).strip()
            check(rev == tree, "Boot 118 kernel Git tree")
    except (KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 118 control, NvMap, PRIME, and CUDA termination excerpts verified")
    if args.raw:
        print("Original Linux and Keruba logs and bounded serial verified")
    if args.git:
        print("Kernel tree verified")


if __name__ == "__main__":
    main()
