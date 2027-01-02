"""Verify the Xavier Tegra probes and CUDA stop points on boots 128–131."""

import argparse
import hashlib
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
SOURCE = "compat/xavier/cuda/user-submit/user-submit.c"
KERNELS = {
    128: ("494fbf74", "c14b6004e6bed52695f3abecbe1a66acb9a1959b"),
    129: ("da5c7ad7", "4956b5c7cc3ed8942866a79619aed0a3e4161588"),
    130: ("0103184e", "21aa3682931e92cef1d973cd28e47a4cbace7d6b"),
    131: ("83c83ff7", "266098cfe36263d21dcdeaaac00a73beb97d3934"),
}
PROBES = {
    "atomic": (128, "ca77c749",
               "dfd016f93fef9330387128d4dcab7fb80e37b395bf6692ff8aee83c2e804e2f5",
               "790f2df9eb80028cfaf24d87770f3b85ea2f60f79fef8cb4fc1311a986d9eb62"),
    "cache": (129, "1982dc99",
              "b0d1ff5abc8dab55b7bff7099a6ac9cbe6c4c4af773a832e69b35fc0424db667",
              "d43b1f3b5120d1e9d7e8a79c45761412bc060c65b541343a265660953eda5cf0"),
    "wd": (130, "edc53334",
           "0d31dae13b4103aa062b702bec1907990f46da40544e58b6ea8d963aaeffb0df",
           "414b4a13eb318ea38246a050c8c7679e1ea5857d45d8227f21897b690d552c61"),
}
RECEIPTS = {
    "atomic-pass": "cfa49c67596e36ef11ec65f72f0817d90dc17bf48c227e2665c95c5da8c0eea6",
    "cache-129": "45fe44ba84065b64db0443ac0f6b61728f827d60c04fdd236807d553608f2bbf",
    "cache-pass": "8ba8e75c77eb8f591cdad62ce3b55331242da37980ae91b72005e1cedd02faa1",
    "watchdog-130": "29e3d886122a577ca38c5126add2ec5ef99afde2cf812cd60401bd924478c136",
    "watchdog-pass": "ee98696217052e4e43853817db474a4586dad2754eb574561f4ee96000450056",
}
BASELINES = ("atomic128.txt", "cache129.txt", "wd130.txt")
PASSED = ("atomic-pass", "cache-pass", "watchdog-pass")
RUNS = {
    128: {"atomic": "atomic-pass"},
    129: {"cache": "cache-129"},
    130: {"cache": "cache-pass", "wd": "watchdog-130"},
    131: {"cache": "cache-pass", "wd": "watchdog-pass"},
}
# Ordered public ioctl outcomes during the CUDA vector client's context setup.
CUDA = {
    128: (b"999 CUDA_ERROR_UNKNOWN", b"map flags=0x115", b"0xc0284107 result=Err(95)"),
    129: (b"2 CUDA_ERROR_OUT_OF_MEMORY", b"0xc0084e00 result=Err(24)"),
    130: (b"999 CUDA_ERROR_UNKNOWN", b"0x40084877 result=Err(95)"),
    131: (b"999 CUDA_ERROR_UNKNOWN", b"0x4020487b result=Ok(0)", b"0x4020487b result=Ok(0)",
          b"0x4020487b result=Err(28)", b"0xc010486c result=Err(22)"),
}


def check(condition, label):
    if not condition:
        raise ValueError(label)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def public():
    receipts = {}
    record = (ROOT / "receipts.txt").read_bytes()
    check(record.endswith(b"\n"), "final receipt newline")
    for section in record[:-1].split(b"\n\n"):
        heading, data = section.split(b"\n", 1)
        check(re.fullmatch(rb"\[[a-z0-9-]+\]", heading), "receipt heading")
        key = heading[1:-1].decode()
        check(key in RECEIPTS and key not in receipts, f"receipt {key}")
        data += b"\n"
        check(sha(data) == RECEIPTS[key], f"{key} receipt fingerprint")
        receipts[key] = data
    check(receipts.keys() == RECEIPTS.keys(), "receipt inventory")
    return receipts


def serial_hash(serial, name, expected):
    fingerprint = f"{expected}  {name}".encode()
    check(fingerprint in serial.splitlines(), f"on-board fingerprint for {name}")


def raw(captures, baseline, receipts):
    for (stem, (number, _, _, binary)), name, key in zip(PROBES.items(), BASELINES, PASSED):
        exe = baseline / "cuda" / f"user-submit-{number}"
        log = baseline / f"native{number}" / name
        check(sha(exe.read_bytes()) == binary, f"{stem} executable fingerprint")
        check(log.read_bytes() == receipts[key], f"{stem} native receipt")

    for boot, capture in zip(KERNELS, captures):
        check((capture / "source-tree").read_text().strip() == KERNELS[boot][1], f"Boot {boot} source tree")
        serial = (capture / "first-serial.bin").read_bytes()
        for stem, key in RUNS[boot].items():
            data = (capture / f"{stem}-{boot}.log").read_bytes()
            check(data == receipts[key], f"Boot {boot} {stem} receipt bytes")
            serial_hash(serial, stem + ".log", RECEIPTS[key])
            number, _, _, binary = PROBES[stem]
            serial_hash(serial, f"user-submit{number}", binary)

        _, marker, tail = serial.partition(b">vector.log 2>&1;echo cuda-exit=$?")
        trace, report, status = tail.partition(b"cuCtxCreate_v2(&context, 0, device) failed (")
        error, *events = CUDA[boot]
        check(marker and report and status.startswith(error + b")"), f"Boot {boot} CUDA stop")
        check(b"cuda-exit=1" in trace.splitlines(), f"Boot {boot} CUDA exit status")
        for event in events:
            _, seen, trace = trace.partition(event)
            check(seen, f"Boot {boot} CUDA ioctl outcome")


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    for kernel, tree in KERNELS.values():
        check(git("rev-parse", f"{kernel}^{{tree}}").decode().strip() == tree, f"kernel {kernel}")
    for _, release, source, _ in PROBES.values():
        check(sha(git("show", f"{release}:{SOURCE}")) == source, f"probe source {release}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", nargs="?", const=Path.cwd(), type=Path, metavar="REPO")
    parser.add_argument("--raw", nargs=5, type=Path, metavar=("BOOT128", "BOOT129", "BOOT130", "BOOT131", "BASELINE_ROOT"))
    args = parser.parse_args()
    try:
        receipts = public()
        if args.git:
            git_sources(args.git)
        if args.raw:
            raw(args.raw[:4], args.raw[4], receipts)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boots 128–131 Tegra atomic, cache and watchdog evidence")


if __name__ == "__main__":
    main()
