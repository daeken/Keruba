"""Verify the first Tegra HOST command push and Linux baseline on Xavier."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL, SETUP, PUSH = "497149f1", "f812ce2c", "8ff8d4a9"
SERIAL = "live-first.rx scoped"
NATIVE_SETUP, NATIVE_PUSH = BASELINES = ("native119/channel119.txt", "native119/submit119.txt")
CHANNEL, SUBMIT, AGAIN, VULKAN, DMA, INFO, VECTOR, MEMORY, QUERY, REPEAT = LOGS = (
    "channel-119.log", "submit-119.log", "again-119.log", "after-119.log", "dma-119.log",
    "info-119.log", "vector-119.log", "memory-119.log", "query-119.log", "repeat-119.log",
)
FILES = (SERIAL, *BASELINES, *LOGS)
RELEASE = "submit=pass class=0xc3c0 release=0x93d4087b completion=sync_file-poll guards=unchanged"
PASS = "PASS channel setup=kernel-mediated submit=tested"
GPU_ENGINE_INFO = "Keruba nvgpu Control(Gpu) ioctl=0xc010471a result=Ok(0)"
EXEC = "Keruba render EXEC done=1 channel=1"
TRIANGLE = "triangle_pixels=864 clear_pixels=3232 pixel_mismatches=0 guard_bytes=1152 guard_errors=0"
NVK_PASS = "NVIDIA_NVK_HARDWARE PASS"


def digest(data):
    return sha256(data).hexdigest()


def check(condition, context):
    if not condition:
        raise ValueError(context)


def ordered(lines, markers, *, exact=False):
    cursor = iter(lines)
    for marker in markers:
        found = any(line == marker for line in cursor) if exact else any(
            marker in line for line in cursor
        )
        check(found, f"missing or out of order: {marker}")


def fingerprint(label, line):
    match = re.fullmatch(re.escape(label) + r" sha256 ([a-f0-9]{64})", line)
    check(match, f"{label} fingerprint")
    return match[1]


def record():
    header, *blocks = (ROOT / "board-119.txt").read_text().strip().split("\n\n")
    boot, kernel, setup, submit, tree_row, *hashes = header.splitlines()
    check((boot, kernel) == ("boot 119", f"kernel {KERNEL}"), "boot and kernel")
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check(tree and len(hashes) == len(FILES), "tree and digest count")
    sources = {SETUP: fingerprint(f"setup probe {SETUP}", setup),
               PUSH: fingerprint(f"submit probe {PUSH}", submit)}
    digests = {name: fingerprint(name, row) for name, row in zip(FILES, hashes)}
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "excerpt heading")
        sections[title[1:-1]] = lines
    check(tuple(sections) == ("serial", *LOGS[:-1]), "excerpt sections")
    return tree[1], sources, digests, sections


def verify_public(digests, records):
    for baseline, board in ((NATIVE_SETUP, CHANNEL), (NATIVE_PUSH, SUBMIT)):
        check(digests[baseline] == digests[board], f"identical Linux and Keruba {board}")
        check(digest(("\n".join(records[board]) + "\n").encode()) == digests[board],
              f"complete setup/submit result {board}")
    ordered(records[CHANNEL], ("running=./channel-smoke119", "bind=pass veid=0 tsg=bound as=bound",
                               "queue=pass mode=kernel entries=64", "unbind=pass",
                               "PASS channel setup=kernel-mediated notifier=unrequested", "exit=0",
                               "running=./channel-smoke119 --notifier",
                               "notifier=pass offset=128 bytes=16 guards=unchanged", "unbind=pass",
                               "PASS channel setup=kernel-mediated notifier=tested", "exit=0"), exact=True)
    ordered(records[SUBMIT], ("running=./channel-submit119 --submit", RELEASE, "unbind=pass",
                              PASS, "exit=0"), exact=True)
    check(records[AGAIN] == [RELEASE, PASS, "exit=0"] * 3, "all three repeated submissions")
    ordered(records[VULKAN], ("name=\"GV11B Tegra (NVK GV11B)\"", TRIANGLE, NVK_PASS))
    ordered(records[DMA], ("completed_sync_file_roundtrip=pass", "PASS dma-buf kms-to-render",
                           "completed_sync_file_roundtrip=pass", "imported_kms_map_dumb=pass",
                           "PASS dma-buf render-to-kms"))
    ordered(records[MEMORY], ("PASS address-space", "PASS nvmap cpu_alias_bytes=65536",
                              "gpu_map_unmap=pass", "gpu_map=tested"))
    ordered(records[QUERY], ("gpu_ioctl_last ctrl=38 tsg=11 debug=-1 channel=128 as=11",
                             "ioctl name=NVGPU_GPU_IOCTL_GET_ENGINE_INFO status=ok rc=0",
                             "discovery=complete"))
    for name in (INFO, VECTOR):
        check(records[name] == ["Terminated"], f"{name} timeout result")
    serial = records["serial"]
    ordered(serial, (GPU_ENGINE_INFO, "cuda-exit=143", "Terminated", "  info.log",
                     GPU_ENGINE_INFO, "cuda-exit=143", "Terminated", "  vector.log",
                     "channel-smoke119", "  channel.log", "channel-submit119", EXEC,
                     "ioctl=0xc018486b result=Ok(0)", RELEASE, "  submit.log", GPU_ENGINE_INFO,
                     "S (sleeping)", "observed=143", EXEC, EXEC, EXEC,
                     "  again.log", "vk=0", TRIANGLE, NVK_PASS, "  after.log"))
    guest = {m[2]: m[1] for line in serial if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    for name in LOGS:
        check(guest[name.replace("-119", "")] == digests[name], f"{name} guest checksum")


def verify_serial(raw, expected, excerpt):
    start = re.search(rb"(?m)^[a-f0-9]{64}  pr114\r\n", raw)
    end = re.search(rb"(?m)^[a-f0-9]{64}  repeat\.log\r\n", raw)
    check(start and end and start.start() < end.start(), "serial scope anchors")
    scoped = raw[start.start():end.end()]
    check(digest(scoped) == expected, "bounded serial digest")
    text = scoped.decode(errors="replace")
    ordered((line.strip() for line in text.splitlines()), excerpt, exact=True)
    checks = (("timeout -k 2 16 /opt/cuda/run --info", "cuda-exit=143"),
              ("timeout -k 2 16 /opt/cuda/run >vector.log", "cuda-exit=143"),
              ("/opt/cuda/run --info >repeat.log", "observed=143"))
    for command, status in checks:
        window = text.split(command, 1)[1].split(f"\n{status}\r", 1)[0]
        ioctls = [line for line in window.splitlines() if line.startswith("Keruba nvgpu ")]
        check(ioctls and ioctls[-1] == GPU_ENGINE_INFO, f"last traced ioctl for {command}")
    first = text.split("timeout -k 2 20 $prog;echo exit=$?;done) >submit.log", 1)[1]
    first = first.split("/opt/cuda/run --info >repeat.log", 1)[0]
    again = text.split("1 2 3;do timeout -k 2 15 ./channel-submit119 --submit", 1)[1]
    again = again.split("timeout -k 2 22 $v >after.log", 1)[0]
    for window, expected_count in ((first, 1), (again, 3)):
        check(window.count(EXEC) == expected_count
              and window.count("Keruba render closed slot=0 completions=1") == expected_count,
              f"exact kernel EXEC completions for {expected_count} HOST pushes")


def verify_raw(directory, baseline, tree, digests, sections):
    check((directory / "source-tree").read_text().strip() == tree, "archived kernel tree")
    verify_serial((directory / "live-first.rx").read_bytes(), digests[SERIAL], sections["serial"])
    logs = {}
    for name in (*BASELINES, *LOGS):
        source = (baseline if name in BASELINES else directory) / name
        logs[name] = source.read_bytes()
        check(digest(logs[name]) == digests[name], f"original {name} fingerprint")
        if name in sections:
            ordered(logs[name].decode().splitlines(), sections[name], exact=True)
    check(logs[NATIVE_SETUP] == logs[CHANNEL] and logs[NATIVE_PUSH] == logs[SUBMIT],
          "native and Keruba probe bytes coincide")
    submission_body = logs[SUBMIT].split(b"\n", 1)[1]
    check(logs[AGAIN] == submission_body * 3, "three matching complete retry logs")
    for name in (INFO, VECTOR, REPEAT):
        check(not re.search(rb"(?m)^(?:driver_api=|device=|CUDA_HARDWARE)", logs[name]),
              f"{name} ended before enumeration")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT119", "BASELINE_ROOT"))
    parser.add_argument("--git", action="store_true", help="verify kernel and probe revisions")
    args = parser.parse_args()
    try:
        tree, sources, digests, sections = record()
        verify_public(digests, sections)
        if args.raw:
            verify_raw(*args.raw, tree, digests, sections)
        if args.git:
            actual = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"],
                                             cwd=ROOT, text=True).strip()
            check(actual == tree, "kernel Git tree")
            for revision, expected in sources.items():
                source = subprocess.check_output(
                    ["git", "show", f"{revision}:compat/xavier/cuda/channel/channel-smoke.c"], cwd=ROOT
                )
                check(digest(source) == expected, f"{revision} probe source checksum")
    except (IndexError, KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 119 Tegra setup, HOST release, CUDA timeout and later NVK triangle verified")
    if args.raw:
        print("Original Linux and Keruba logs and four kernel EXEC completions verified")
    if args.git:
        print("Kernel tree and both probe source revisions verified")


if __name__ == "__main__":
    main()
