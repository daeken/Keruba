"""Verify both Boot 125 queue receipts and the separate supporting probes."""

import argparse
from pathlib import Path
import re
import runpy
import subprocess

ROOT = Path(__file__).resolve().parent
COMMON = runpy.run_path(str(ROOT.parent / "tegra-as/check.py"))
bounded, check, digest = (COMMON[name] for name in ("bounded", "check", "digest"))
KERNEL = "82db82d8"
USER = "787103d3"
POWER = "87047274"
TREE = "2ae7d9fa03b46e480da890437bfacfcc51a27e4e"
SOURCE = "compat/xavier/cuda/user-submit/user-submit.c"
PROBES = {
    USER: "b8b03650f26a5aabeaddd04d82ade98f11f7d38de40743f1e71b073d74db7b61",
    POWER: "28c3b2e1cdf4bb15d07b05877f6d8bdb5686ce9cdf861d4661bb04b0052a4c2d",
}
BASELINES = {"user": "native122/user122b.txt", "power": "native125/power125.txt"}
FILES = {"user": "user", "power": "power", "compute": "compute", "modes": "modes",
         "cuda-info": "info", "cuda-vector": "vector"}
SCOPES = {
    "user": (b"chmod +x user-submit122b", b"user.log"),
    "power": (b"chmod +x user-submit125", b"power.log"),
    "compute": (b"chmod +x compute120", b"compute.log"),
    "modes": (b"chmod +x as-modes124", b"modes.log"),
    "cuda-info": (b"timeout -k 2 16 /opt/cuda/run --info >info.log", b"info.log"),
    "cuda-vector": (b"timeout -k 2 16 /opt/cuda/run >vector.log", b"vector.log"),
}
SUPPORT = COMMON["COMPUTE"] + COMMON["SPARSE"]
CUDA = tuple(f"cuda {case}: mmap succeeded, futex wait with one active thread, timed out (exit 143)"
             for case in ("info", "vector"))
QUEUE = ("setup=pass entries=64 deterministic=yes",
         "release=0x93d4087b gp_get=1 guards=unchanged",
         "PASS channel setup=usermode submit=host-release entries=1", "exit=0")


def public():
    header, user, power, support = (ROOT / "board-125.txt").read_text().strip().split("\n\n")
    metadata, fingerprints = header.split("\nuser sha256 ", 1)
    check(metadata.splitlines() == ["boot 125", f"kernel {KERNEL}", f"tree {TREE}",
                                    f"original probe {USER}", f"power probe {POWER}"], "source identifiers")
    rows = ("user sha256 " + fingerprints).splitlines()
    check(len(rows) == len(FILES), "number of receipt fingerprints")
    hashes = {}
    for name, row in zip(FILES, rows):
        match = re.fullmatch(name + r" sha256 ([a-f0-9]{64})", row)
        check(match, f"{name} fingerprint")
        hashes[name] = match[1]
    expected_user = ("[matched original queue receipt]", "running=./user-submit122b", *QUEUE)
    expected_power = ("[matched power-policy queue receipt]", "running=./user-submit125 --power-cycle",
                      QUEUE[0], "power_policy=pass allow_channels=1 disallow_channels=1", *QUEUE[1:])
    for key, section, expected in (("user", user, expected_user), ("power", power, expected_power)):
        check(tuple(section.splitlines()) == expected, f"{key} queue receipt")
        check(digest((section.split("\n", 1)[1] + "\n").encode()) == hashes[key], f"{key} public bytes")
    check(tuple(support.splitlines()) == ("[supporting receipts]", *SUPPORT, *CUDA), "supporting receipts")
    return hashes


def verify_raw(board, baseline, hashes):
    check((board / "source-tree").read_text().strip() == TREE, "capture source tree")
    serial = (board / "first-serial.bin").read_bytes()
    for name, filename in FILES.items():
        log = (board / f"{filename}-125.log").read_bytes()
        scope, recorded_hash = bounded(serial, *SCOPES[name])
        check(digest(log) == hashes[name] == recorded_hash, f"{name} captured fingerprint")
        if name in BASELINES:
            check(log == (baseline / BASELINES[name]).read_bytes(), f"{name} Linux byte comparison")
            check(scope.count(b"Keruba nvgpu user lane=1 entries=1 result=Ok(())") == 1,
                  f"{name} kernel queue completion")
        elif name.startswith("cuda"):
            observed = (b"mapped control notification page", b"mapped syscall=222 status=0",
                        b"mapped syscall=98 status=-1", b"wait threads=1",
                        b"client syscall=98", b"cuda-exit=143")
            positions = [scope.find(event) for event in observed]
            check(positions == sorted(set(positions)) and positions[0] >= 0
                  and log.splitlines()[-1] == b"Terminated", f"{name} map, futex and timeout")
        else:
            rows = SUPPORT[:2] if name == "compute" else SUPPORT[2:]
            check(all(row.encode() in log.splitlines() for row in rows), f"{name} supporting results")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT125", "BASELINE_ROOT"))
    parser.add_argument("--git", action="store_true", help="verify kernel and probe revisions")
    args = parser.parse_args()
    try:
        hashes = public()
        if args.git:
            tree = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"], cwd=ROOT)
            check(tree.decode().strip() == TREE, "kernel revision")
            for revision, expected in PROBES.items():
                content = subprocess.check_output(["git", "show", f"{revision}:{SOURCE}"], cwd=ROOT)
                check(digest(content) == expected, f"{revision} probe source")
        if args.raw:
            verify_raw(*args.raw, hashes)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boot 125 deterministic user queues and supporting results")


if __name__ == "__main__":
    main()
