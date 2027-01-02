"""Verify Boot 124's address-space ioctl receipts and separate control runs."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL, PROBE = "c44d668d", "5451f3ae"
PROBE_SHA = "bc46e02abd30efc8db5c5ee21d06e322d887d81b890226e3329fe6b7ecd54866"
SCOPES = {
    "modes-serial": (b"chmod +x as-modes124", b"modes.log"),
    "compute-serial": (b"chmod +x compute120", b"compute.log"),
    "sync-serial": (b"chmod +x user-sync123", b"sync.log"),
    "cuda-status-serial": (b"timeout -k 2 16 /opt/cuda/run --info >info.log", b"vector.log"),
}
FILES = {
    "linux-modes": "native124/asm124.txt",
    "keruba-modes": "modes-124.log",
    "keruba-compute": "compute-124.log",
    "keruba-syncpoint": "sync-124.log",
    "keruba-info-status": "info-124.log",
    "keruba-vector-status": "vector-124.log",
}
PROFILES = {
    "running=./as-modes124": "mode=default",
    "running=./as-modes124 --managed": "mode=managed",
    "running=./as-modes124 --sparse": "mode=sparse",
}
CAPS = "advertised user_managed=1 sparse=1"
FIXED = ("PASS as=kernel-managed fixed_map=remapped reservation=allocated-before-map",
         "PASS as=userspace-managed fixed_map=remapped reservation=allocated-after-maps")
SPARSE = ("PASS as=kernel-managed sparse=automatic pages=4 remap=pass free_with_mappings=pass reuse=pass",
          "PASS as=userspace-managed sparse=fixed pages=4 remap=pass free_with_mappings=pass reuse=pass")
PASS = ("PASS address-space modes", "exit=0")
COMPUTE = ("dispatch groups=3 local_size=128 elements=257",
           "NVK_COMPUTE_HARDWARE PASS vector_add=257 block=128 groups=3 guard_words=2")
SYNC = ("surviving-fd user_max=0 read_max=0 current=0", "PASS user-sync submit=unrequested",
        "WAITEX threshold=1 value=1", "surviving-fd user_max=0 read_max=0 current=1",
        "PASS user-sync submit=one-release")
CUDA = ("cuda info: timed out, exit=143", "cuda vector: timed out, exit=143")


def digest(data):
    return sha256(data).hexdigest()


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def record():
    header, modes, supporting = (ROOT / "board-124.txt").read_text().strip().split("\n\n")
    boot, kernel, probe, tree_row, *fingerprints = header.splitlines()
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check((boot, kernel, probe) == ("boot 124", f"kernel {KERNEL}", f"address-space probe {PROBE}")
          and tree and len(fingerprints) == len(SCOPES) + len(FILES), "boot and kernel source")
    digests = {}
    for name, line in zip((*SCOPES, *FILES), fingerprints):
        match = re.fullmatch(re.escape(name) + r" sha256 ([a-f0-9]{64})", line)
        check(match, f"{name} SHA-256")
        digests[name] = match[1]
    mode_heading, *mode_lines = modes.splitlines()
    support_heading, *support_lines = supporting.splitlines()
    check((mode_heading, support_heading) == ("[matched address-space receipt]", "[supporting receipts]"),
          "receipt headings")
    expected = ("mode=default", CAPS, *FIXED, *SPARSE, *PASS,
                "mode=managed", CAPS, *FIXED, *PASS,
                "mode=sparse", CAPS, SPARSE[0], *PASS)
    check(tuple(mode_lines) == expected, "three matching address-space profiles")
    check(tuple(support_lines) == COMPUTE + SYNC + CUDA, "supporting receipts")
    check(digests["linux-modes"] == digests["keruba-modes"], "same Linux and Keruba mode fingerprints")
    return tree[1], digests, mode_lines


def bounded(serial, anchor, basename):
    start = serial.find(anchor)
    check(start >= 0, "bounded serial start")
    data = serial[serial.rfind(b"\n", 0, start) + 1:]
    end = re.search(rb"(?m)^([a-f0-9]{64})  " + re.escape(basename) + rb"\r\n", data)
    check(end, "bounded serial end")
    return data[:end.end()], end[1].decode()


def sync_receipt(data):
    rows = []
    for line in data.decode().splitlines():
        if line.startswith("WAITEX "):
            rows.append(re.sub(r" id=\d+", "", line))
        elif line.startswith("surviving-fd "):
            rows.append(" ".join(["surviving-fd", *line.split()[3:]]))
        elif line.startswith("PASS user-sync"):
            rows.append(line)
    return tuple(rows)


def verify_raw(board, baseline, tree, digests, modes):
    check((board / "source-tree").read_text().strip() == tree, "archived kernel tree")
    serial = (board / "first-serial.rx").read_bytes()
    scope_data = {}
    scope_logs = ("keruba-modes", "keruba-compute", "keruba-syncpoint", "keruba-vector-status")
    for (scope, (anchor, end)), key in zip(SCOPES.items(), scope_logs):
        data, log_hash = bounded(serial, anchor, end)
        check(digest(data) == digests[scope] and log_hash == digests[key],
              f"bounded {scope} and guest receipt fingerprint")
        scope_data[scope] = data
    logs = {}
    for key, name in FILES.items():
        data = ((baseline if key == "linux-modes" else board) / name).read_bytes()
        check(digest(data) == digests[key], f"original {key} fingerprint")
        logs[key] = data
    check(logs["linux-modes"] == logs["keruba-modes"], "byte-identical mode logs")
    check([PROFILES.get(row, row) for row in logs["keruba-modes"].decode().splitlines()]
          == modes, "sanitized public mode receipt")
    check(all(row in logs["keruba-compute"].decode().splitlines() for row in COMPUTE),
          "guarded NVK compute receipt")
    check(sync_receipt(logs["keruba-syncpoint"]) == SYNC, "sanitized user syncpoint receipt")
    mode_trace = scope_data["modes-serial"]
    requests = (b"0xc0104708", b"0xc0284107", b"0xc0084105", b"0xc0104103")
    for request, total in zip(requests, (7, 23, 17, 10)):
        check(mode_trace.count(b"ioctl=" + request + b" result=Ok(0)") == total,
              "successful mode allocation, map, unmap and free trace totals")
    check(b"render EXEC" not in mode_trace, "address-space profiles without a GPU push")
    check(scope_data["compute-serial"].count(b"compute-exit=0") == 1
          and scope_data["compute-serial"].count(b"render closed slot=0 completions=4") == 1,
          "independent hardware compute process")
    check(scope_data["sync-serial"].count(b"render EXEC done=1 channel=1") == 1,
          "independent hardware user syncpoint release")
    timed = scope_data["cuda-status-serial"]
    check(timed.count(b"\ncuda-exit=143\r\n") == 2 and timed.count(b"\nTerminated\r\n") == 2,
          "both stock CUDA timeout statuses")
    for key in ("keruba-info-status", "keruba-vector-status"):
        check(logs[key].decode().splitlines()[-1] == "Terminated"
              and not re.search(rb"(?m)^(?:driver_api=|device=|CUDA_HARDWARE)", logs[key]),
              "CUDA timed out before device enumeration")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT124", "BASELINE_ROOT"))
    parser.add_argument("--git", action="store_true", help="verify local kernel and probe revisions")
    args = parser.parse_args()
    try:
        tree, digests, modes = record()
        if args.raw:
            verify_raw(*args.raw, tree, digests, modes)
        if args.git:
            revision = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"],
                                               cwd=ROOT, text=True).strip()
            source = subprocess.check_output(
                ["git", "show", f"{PROBE}:compat/xavier/cuda/as-modes/as-modes.c"], cwd=ROOT
            )
            check(revision == tree and digest(source) == PROBE_SHA, "kernel and probe source revisions")
    except (IndexError, KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 124 address-space comparison and supporting receipts verified")
    if args.raw:
        print("Original mode logs and bounded functional receipts verified")
    if args.git:
        print("Kernel tree and public probe source verified")


if __name__ == "__main__":
    main()
