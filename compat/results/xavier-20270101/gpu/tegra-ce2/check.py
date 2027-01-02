"""Verify the Xavier Tegra queue, copy and event evidence for boots 132 and 133."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
SOURCE = "compat/xavier/cuda/user-submit/user-submit.c"
# Kernel revision and tree, probe revision and source, executable and receipt hashes.
RECORDS = {
    132: ("8cfbdab3", "b0b0aedc002b3403578cafe37b55a2599a557048", "fb067f7e",
          "79c0b2e224f4c4e92098cb7f1ff8c84f061461f35c7156ddb6b611d9ad06829b",
          "4ffaf8b8fd6fd783d17154d07f9d0c5611ad6d48381f9c0881df33d373ad3e7a",
          "cf79ae38e2240e771c114bb898685f33d3844f2d1febd402191cb6c8df43cfd3"),
    133: ("18b25efc", "fea2947c459a2fc32a52c97ba5ea9c3c5c5be4bc", "2215c324",
          "69b4dc6627a333835d18dba2334d2d35d3210edbd77fe0e4072cd9807e143f99",
          "1bfb3091993f0c5fa6e6c88101510c2948d98ac8b50a91aa4c93b8b228cabf53",
          "e9597415d8551bba188c74308d5f7cbcc811e46a707f3b7cd5a174d316dc39c3"),
}
RUNS = {
    132: ("132", "multi132.txt", "multi", "multi2"),
    133: ("133b", "ce133b.txt", "ce", "ce2"),
}


def check(condition, label):
    if not condition:
        raise ValueError(label)


def digest(data):
    return sha256(data).hexdigest()


def ordered(trace, label, *events):
    for event in events:
        _, found, trace = trace.partition(event)
        check(found, label)


def public():
    receipts = {}
    for boot, (*_, expected) in RECORDS.items():
        data = (ROOT / f"board-{boot}.txt").read_bytes()
        check(digest(data) == expected, f"Boot {boot} public receipt fingerprint")
        receipts[boot] = data
    multi, ce = (receipts[boot].splitlines() for boot in RECORDS)
    check(sum(line.startswith(b"lane=") for line in multi) == 12
          and sum(line.startswith(b"release=") for line in multi) == 12
          and multi[-2].endswith(b"lanes=5 tsgs=2 entries=12 reopened=1")
          and multi[-1] == b"exit=0", "Boot 132 five-channel probe")
    check(sum(line.startswith(b"copy=pass runlist=1") for line in ce) == 4
          and sum(line == b"exit=0" for line in ce) == 4
          and b"after_submit id2=0 id5=1" in ce
          and any(line.startswith(b"PASS tsg_events ids=6 ") for line in ce),
          "Boot 133 CE2 and event probes")
    return receipts


def serial_hash(serial, name, expected):
    check(f"{expected}  {name}".encode() in serial.splitlines(), f"on-board fingerprint for {name}")


def cuda_stop(boot, capture, serial):
    info = (capture / f"info-{boot}.log").read_bytes()
    vector = (capture / f"vector-{boot}.log").read_bytes()
    serial_hash(serial, "info.log", digest(info))
    serial_hash(serial, "vector.log", digest(vector))
    check(b"driver_api=10.2 raw=10020 devices=1" in info.splitlines()
          and b"CUDA_DEVICE_INFO PASS" in info.splitlines(), f"Boot {boot} CUDA discovery")
    failed = b"cuCtxCreate_v2(&context, 0, device) failed (999 CUDA_ERROR_UNKNOWN)"
    check(failed in vector, f"Boot {boot} CUDA context error")
    _, start, tail = serial.partition(b">vector.log 2>&1;echo cuda-exit=$?")
    trace, end, _ = tail.partition(failed)
    check(start and end and b"cuda-exit=1" in trace.splitlines(), f"Boot {boot} CUDA run and exit")
    before_ce, runlist, ce = trace.partition(b"Keruba nvgpu runlist=1")
    check(runlist, f"Boot {boot} CUDA requests runlist 1")
    if boot == 132:
        ordered(ce, "Boot 132 CE2 open is unsupported", b"0xc004470b result=Err(95)")
        return
    opened, succeeded, after_open = ce.partition(b"0xc004470b result=Ok(0)")
    check(succeeded and b"0xc004470b result=Err(95)" not in opened, "Boot 133 CE2 channel open")
    alloc = rb"(Channel\([0-9]+\)) ioctl=0x4020487b result=Ok\(0\)"
    copy_queue = re.search(alloc, after_open)
    gr_queue = re.search(alloc, before_ce)
    check(copy_queue and gr_queue and copy_queue[1] != gr_queue[1], "Boot 133 distinct GR and CE2 GPFIFOs")
    ordered(before_ce[gr_queue.end():], "Boot 133 first GR object", b"configuration 0xc010486c=0xc3c0/0x0",
            gr_queue[1] + b" ioctl=0xc010486c result=Ok(0)")
    mediated_error = gr_queue[1] + b" ioctl=0xc018486b result=Err(95)"
    ordered(after_open[copy_queue.end():], "Boot 133 CE2 object and unsupported GR submits",
            b"configuration 0xc010486c=0xc3b5/0x0", copy_queue[1] + b" ioctl=0xc010486c result=Ok(0)",
            b"submit count=1 flags=0x34", mediated_error,
            b"submit count=0 flags=0x36", mediated_error)


def raw(captures, baseline, receipts):
    for boot, capture in zip(RECORDS, captures):
        _, tree, _, _, binary, receipt_hash = RECORDS[boot]
        check((capture / "source-tree").read_text().strip() == tree, f"Boot {boot} source tree")
        serial = (capture / "first-serial.bin").read_bytes()
        number, native, *stems = RUNS[boot]
        exe = baseline / "cuda" / f"user-submit-{number}"
        check(digest(exe.read_bytes()) == binary, f"Boot {boot} static executable fingerprint")
        serial_hash(serial, f"user-submit{number}", binary)
        check((baseline / f"native{boot}" / native).read_bytes() == receipts[boot], f"Boot {boot} native baseline")
        for stem in stems:
            check((capture / f"{stem}-{boot}.log").read_bytes() == receipts[boot], f"Boot {boot} {stem} receipt")
            serial_hash(serial, f"{stem}.log", receipt_hash)
        cuda_stop(boot, capture, serial)


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    for kernel, tree, probe, source, *_ in RECORDS.values():
        check(git("rev-parse", f"{kernel}^{{tree}}").decode().strip() == tree, f"kernel tree {kernel}")
        check(digest(git("show", f"{probe}:{SOURCE}")) == source, f"probe source {probe}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", nargs="?", const=Path.cwd(), type=Path, metavar="REPO")
    parser.add_argument("--raw", nargs=3, type=Path, metavar=("BOOT132", "BOOT133", "BASELINE_ROOT"))
    args = parser.parse_args()
    try:
        receipts = public()
        if args.git:
            git_sources(args.git)
        if args.raw:
            raw(args.raw[:2], args.raw[2], receipts)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boots 132 and 133 Tegra queue, copy and event evidence")


if __name__ == "__main__":
    main()
