"""Verify Xavier host1x and userspace submission on Linux and Keruba."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL, USER_KERNEL = "059664ac", "604c7ba4"
HOST_PROBE = "fc03923f"
USER_PROBE = "787103d3"
SERIAL = "first-serial.rx scoped"
NATIVE_HOST, HOST, QUERY = "native121/host121.txt", "host-121.log", "query-121.log"
NATIVE_USER = "native122/user122b.txt"
SOURCES = {
    f"{HOST_PROBE}:compat/xavier/cuda/host/host-sync.c":
        "508c81a145cf65fd491a28ab9ade9fe7b221155a301cc1358723012c4703cb15",
    f"{USER_PROBE}:compat/xavier/cuda/user-submit/user-submit.c":
        "b8b03650f26a5aabeaddd04d82ade98f11f7d38de40743f1e71b073d74db7b61",
}
USER_FIRST, USER_REPEAT = "user-122.log", "user-repeat-122.log"
CUDA_LOGS = ("info-122.log", "vector-122.log")
USER_LOGS = (USER_FIRST, USER_REPEAT, *CUDA_LOGS)
USER_SETUP = "setup=pass entries=64 deterministic=no"
USER_OK = "Keruba nvgpu user lane=1 entries=1 result=Ok(())"
MAPPED = "Keruba nvgpu mapped control notification page"
EXEC = "Keruba render EXEC done=1 channel=1"
TEARDOWN = "Keruba render closed slot=0 completions=1"
VF = "Keruba nvgpu Control(Gpu) ioctl=0xc018471d result=Ok(0)"
FUTEX = "Keruba nvgpu client syscall=98 detail=128 result=Err(-1)"
REQUESTS = ("0xc0084801", "0xc0104806", "0xc0204809", "0x80084810", "0x40104811")


def digest(data):
    return sha256(data).hexdigest()


def check(condition, detail):
    if not condition:
        raise ValueError(detail)


def fingerprint(name, row):
    match = re.fullmatch(re.escape(name) + r" sha256 ([a-f0-9]{64})", row)
    check(match, f"{name} fingerprint")
    return match[1]


def ordered(lines, expected):
    cursor = iter(lines)
    for row in expected:
        check(any(current == row for current in cursor), f"missing or out of order: {row}")


def records():
    header, *blocks = (ROOT / "board-121.txt").read_text().strip().split("\n\n")
    boot, kernel, probe, tree_row, *hashes = header.splitlines()
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check((boot, kernel, probe) == ("boot 121", f"kernel {KERNEL}", f"host probe {HOST_PROBE}")
          and tree and len(hashes) == 4, "Boot 121 tree and probe revision")
    names = (SERIAL, NATIVE_HOST, HOST, QUERY)
    fingerprints = {name: fingerprint(name, row) for name, row in zip(names, hashes)}
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "excerpt heading")
        sections[title[1:-1]] = lines
    check(tuple(sections) == ("serial", NATIVE_HOST, HOST, QUERY), "excerpt sections")
    user_header, user_log = (ROOT / "baseline-122.txt").read_text().split("\n\n", 1)
    revision, hash_row = user_header.splitlines()
    check(revision == f"user-submit probe {USER_PROBE}", "stock userspace probe revision")
    fingerprints[NATIVE_USER] = fingerprint(NATIVE_USER, hash_row)
    sections[NATIVE_USER] = user_log.splitlines()
    return tree[1], fingerprints, sections


def verify_public(fingerprints, sections):
    for name in (NATIVE_HOST, HOST, NATIVE_USER):
        exact = ("\n".join(sections[name]) + "\n").encode()
        check(digest(exact) == fingerprints[name], f"public receipt {name}")
    for name in (NATIVE_HOST, HOST):
        rows = sections[name]
        check(len(rows) == 8, f"{name} line count")
        timestamp = re.fullmatch(r"WAITMEX threshold=0 value=0 sec=(\d+) nsec=(\d+) clock_id=1",
                                 rows[3])
        check(timestamp and int(timestamp[2]) < 1000000000, f"{name} WAITMEX timestamp")
        check(rows[:3] + rows[4:] ==
              ["running=./host-sync121", "READ id=1 value=0", "WAITEX threshold=0 value=0",
               "POLL_FD_CREATE fd=4", "POLL id=1 threshold=0 count=1 revents=0x3",
               "PASS host-sync", "exit=0"], f"{name} syncpoint and notification")
    check(sections[QUERY] == ["device path=/dev/nvhost-ctrl status=open", "nvhost_version value=2",
          "nvhost flags=0x0 mutexes=0 syncpts=704 syncpts_base=0 syncpts_limit=704 hw_syncpts=704 bytes=32",
          "discovery=complete"], "Keruba host1x capability excerpt")
    trace = [f"Keruba nvgpu Control(Host) ioctl={request} result=Ok(0)" for request in REQUESTS]
    check(sections["serial"][1:-1] == trace
          and sections["serial"][-1] == f'{fingerprints[HOST]}  host.log', "five host read/wait/poll ioctls")
    check(sections[NATIVE_USER] == ["running=./user-submit122b", "setup=pass entries=64 deterministic=yes",
          "release=0x93d4087b gp_get=1 guards=unchanged",
          "PASS channel setup=usermode submit=host-release entries=1", "exit=0"],
          "stock deterministic usermode HOST release")


def verify_raw(board, baseline, tree, fingerprints, sections):
    check((board / "source-tree").read_text().strip() == tree, "archived kernel tree")
    raw = (board / "first-serial.rx").read_bytes()
    start = re.search(rb"(?m)^[a-f0-9]{64}  host-sync121\r\n", raw)
    check(start, "host probe start in serial")
    scoped = raw[start.start():]
    end = re.search(rb"(?m)^[a-f0-9]{64}  host\.log\r\n", scoped)
    check(end, "host receipt boundary in serial")
    scoped = scoped[:end.end()]
    check(digest(scoped) == fingerprints[SERIAL], "bounded host serial digest")
    lines = scoped.decode().splitlines()
    ordered(lines, sections["serial"])
    ordered(lines, sections[HOST])
    cpu_calls = [line for line in lines if line.startswith("Keruba nvgpu Control(Host) ioctl=")]
    check(cpu_calls == sections["serial"][1:-1], "complete read-only host ioctl trace")
    for name in (NATIVE_HOST, NATIVE_USER, HOST, QUERY):
        path = (baseline if name in (NATIVE_HOST, NATIVE_USER) else board) / name
        data = path.read_bytes()
        check(digest(data) == fingerprints[name], f"original {name} fingerprint")
        ordered(data.decode().splitlines(), sections[name])



def user_record():
    header, *blocks = (ROOT / "board-122.txt").read_text().strip().split("\n\n")
    boot, kernel, probe, tree_row, *hashes = header.splitlines()
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check((boot, kernel, probe) == ("boot 122", f"kernel {USER_KERNEL}",
                                    f"user-submit probe {USER_PROBE}")
          and tree and len(hashes) == len(USER_LOGS) + 1, "Boot 122 tree and probe revision")
    names = (SERIAL, *USER_LOGS)
    fingerprints = {name: fingerprint(name, row) for name, row in zip(names, hashes)}
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "Boot 122 excerpt heading")
        sections[title[1:-1]] = lines
    check(tuple(sections) == ("serial", *USER_LOGS), "Boot 122 excerpt sections")
    return tree[1], fingerprints, sections


def verify_user_public(fingerprints, sections, native):
    initial = sections[USER_FIRST]
    check(initial[1] == USER_SETUP and
          [line.replace("deterministic=no", "deterministic=yes") for line in initial] == native,
          "Keruba and stock results differ only in the deterministic mode")
    check(digest(("\n".join(initial) + "\n").encode()) == fingerprints[USER_FIRST],
          "complete Keruba submit receipt")
    expected = [line for i in range(1, 9) for line in (f"run={i}", *initial[2:])]
    check(sections[USER_REPEAT] == expected, "eight fresh launches completed")
    for name in CUDA_LOGS:
        check(sections[name] == ["Terminated"], f"{name} timeout result")
    serial = sections["serial"]
    receipts = {m[2]: m[1] for line in serial if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    for name in USER_LOGS:
        check(receipts[name.replace("-122", "")] == fingerprints[name], f"{name} guest checksum")
    for name in ("info.log", "vector.log"):
        receipts_from_trace = (VF, MAPPED, FUTEX, "cuda-exit=143", "Terminated",
                               f"{receipts[name]}  {name}")
        start = serial.index(receipts_from_trace[-1]) - len(receipts_from_trace) + 1
        check(tuple(serial[start:start + len(receipts_from_trace)]) == receipts_from_trace,
              f"notification mapping during cuInit for {name}")


def verify_user_raw(board, tree, fingerprints, sections):
    check((board / "source-tree").read_text().strip() == tree, "archived Boot 122 kernel tree")
    raw = (board / "first-serial.rx").read_bytes()
    start = raw.find(b"timeout -k 2 16 /opt/cuda/run --info >info.log")
    check(start >= 0, "CUDA trace start")
    scoped = raw[raw.rfind(b"\n", 0, start) + 1:]
    end = re.search(rb"(?m)^[a-f0-9]{64}  user-repeat\.log\r\n", scoped)
    check(end, "repeat-run receipt boundary")
    scoped = scoped[:end.end()]
    check(digest(scoped) == fingerprints[SERIAL], "bounded Boot 122 serial digest")
    text = scoped.decode()
    ordered(text.splitlines(), sections["serial"])
    for command in ("timeout -k 2 16 /opt/cuda/run --info", "timeout -k 2 16 /opt/cuda/run >vector.log"):
        window = text.split(command, 1)[1].split("\ncuda-exit=143\r", 1)[0]
        trace = [line for line in window.splitlines() if line.startswith("Keruba nvgpu ")]
        check(trace[-3:] == [VF, MAPPED, FUTEX], f"last three traced calls for {command}")
    initial, repeats = text.split("for i in 1 2 3 4 5 6 7 8;do echo run=$i", 1)
    initial = initial.split("chmod +x user-submit122b", 1)[1]
    for portion, count in ((initial, 1), (repeats, 8)):
        trace = []
        for line in portion.splitlines():
            if line.startswith(EXEC):
                trace.append(EXEC)
            elif line in (MAPPED, USER_OK, TEARDOWN):
                trace.append(line)
        check(trace == [MAPPED, EXEC, USER_OK, TEARDOWN] * count,
              f"{count} complete notification, GPU execution and teardown sequences")
    logs = {}
    for name in USER_LOGS:
        data = (board / name).read_bytes()
        check(digest(data) == fingerprints[name], f"original {name} digest")
        logs[name] = data.decode().splitlines()
        ordered(logs[name], sections[name])
    runs = [line for i in range(1, 9) for line in (f"run={i}", *logs[USER_FIRST][1:])]
    check(logs[USER_REPEAT] == runs, "full output from eight fresh user submissions")

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT121", "BASELINE_ROOT"))
    parser.add_argument("--raw122", type=Path, metavar="BOOT122", help="verify Boot 122 originals")
    parser.add_argument("--git", action="store_true", help="verify local kernel and probe revisions")
    args = parser.parse_args()
    try:
        tree, fingerprints, sections = records()
        verify_public(fingerprints, sections)

        user_tree, user_fingerprints, user_sections = user_record()
        verify_user_public(user_fingerprints, user_sections, sections[NATIVE_USER])
        if args.raw:
            verify_raw(*args.raw, tree, fingerprints, sections)
        if args.raw122:
            verify_user_raw(args.raw122, user_tree, user_fingerprints, user_sections)
        if args.git:
            for rev, expected in ((KERNEL, tree), (USER_KERNEL, user_tree)):
                actual = subprocess.check_output(["git", "rev-parse", f"{rev}^{{tree}}"],
                                                 cwd=ROOT, text=True).strip()
                check(actual == expected, f"{rev} kernel tree")
            for source, expected in SOURCES.items():
                data = subprocess.check_output(["git", "show", source], cwd=ROOT)
                check(digest(data) == expected, f"{source} Git source checksum")
    except (IndexError, KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 121 host1x and Boot 122 userspace submission comparisons verified")
    if args.raw:
        print("Original probe logs and bounded host serial verified")
    if args.raw122:
        print("Boot 122 originals, nine hardware completions, and CUDA mapping traces verified")
    if args.git:
        print("Both kernel trees and probe sources verified")


if __name__ == "__main__":
    main()
