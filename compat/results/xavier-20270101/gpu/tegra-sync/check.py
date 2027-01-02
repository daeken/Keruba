"""Verify the Boot 123 GPU syncpoint releases and the stock Xavier baseline."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parent
KERNEL, PROBE = "d0512e61", "b21a2acb"
SOURCE_SHA = "d503b7cdfafd472bb9a82b6976ee939e6cd27ff406f3a5a766207ffc7b254577"
SERIAL = "first-serial.rx scoped"
NATIVE = "native123/sync123.txt"
SYNC, REPEAT, COMPUTE, INFO, VECTOR, EAGER = LOGS = (
    "sync-123.log", "sync-repeat-123.log", "compute-123.log", "info-123.log",
    "vector-123.log", "eager-123.log",
)
FILES = (SERIAL, NATIVE, *LOGS)
MAPPED = "Keruba nvgpu mapped control notification page"
ONE_THREAD = "Keruba nvgpu wait threads=1 expected=two timed=false"
FUTEX = "Keruba nvgpu client syscall=98 detail=128 result=Err(-1)"
EXEC = "Keruba render EXEC channel=1 pushes=1 first=0x4000000/40"
DONE = "Keruba render EXEC done=1 channel=1"
SUBMIT = "ioctl=0xc018486b result=Ok(0)"
WAITEX = "Keruba nvgpu Control(Host) ioctl=0xc0104806 result=Ok(0)"
RETIRE = "Keruba render closed slot=0 completions=1"


def digest(data):
    return sha256(data).hexdigest()


def check(condition, context):
    if not condition:
        raise ValueError(context)


def ordered(lines, expected, *, exact=False):
    cursor = iter(lines)
    for row in expected:
        found = any(line == row for line in cursor) if exact else any(row in line for line in cursor)
        check(found, f"missing or out of order: {row}")


def record():
    header, *blocks = (ROOT / "board-123.txt").read_text().strip().split("\n\n")
    boot, kernel, probe, tree_row, *hashes = header.splitlines()
    tree = re.fullmatch(r"tree ([a-f0-9]{40})", tree_row)
    check((boot, kernel, probe) == ("boot 123", f"kernel {KERNEL}", f"syncpoint probe {PROBE}")
          and tree and len(hashes) == len(FILES), "Boot 123 source and fingerprint count")
    fingerprints = {}
    for name, row in zip(FILES, hashes):
        match = re.fullmatch(re.escape(name) + r" sha256 ([a-f0-9]{64})", row)
        check(match, f"{name} fingerprint")
        fingerprints[name] = match[1]
    sections = {}
    for block in blocks:
        title, *lines = block.splitlines()
        check(title.startswith("[") and title.endswith("]"), "excerpt heading")
        sections[title[1:-1]] = lines
    check(tuple(sections) == ("serial", NATIVE, *LOGS), "excerpt sections")
    return tree[1], fingerprints, sections


def receipt(identity, address, gpu_flags, initial, *, submit):
    fields = f"id={identity} gpu_va={address} user_max={initial} read_max={initial}"
    rows = [f"gpu arch=0x150 impl=0xb flags={gpu_flags}", f"original {fields} current={initial}",
            f"duplicate {fields} current={initial}"]
    final = initial + int(submit)
    if submit:
        rows.append(f"WAITEX id={identity} threshold={final} value={final}")
    result = "one-release" if submit else "unrequested"
    return rows + [f"surviving-fd {fields} current={final}", f"PASS user-sync submit={result}", "exit=0"]


def verify_public(fingerprints, sections):
    for name in (NATIVE, SYNC, REPEAT, COMPUTE):
        data = ("\n".join(sections[name]) + "\n").encode()
        check(digest(data) == fingerprints[name], f"complete public receipt {name}")
    start, submit = "running=./user-sync123", "running=./user-sync123 --submit"
    linux_args = (22, "0x1f00003000", "0x17fdd03df")
    keruba_args = (1, "0x1f00401000", "0x5490030b")
    for name, fields, initial in ((NATIVE, linux_args, 131072), (SYNC, keruba_args, 0)):
        check(sections[name] == ([start] + receipt(*fields, 0, submit=False)
               + [submit] + receipt(*fields, initial, submit=True)), f"{name} allocation and release")
    repeats = [row for n in range(1, 5)
               for row in [f"run={n}", *receipt(*keruba_args, n, submit=True)]]
    check(sections[REPEAT] == repeats, "four reopened channel receipts and thresholds 2–5")
    ordered(sections[COMPUTE], ('device="GV11B Tegra (NVK GV11B)"',
                               "NVK_COMPUTE_HARDWARE PASS vector_add=257 block=128 groups=3 guard_words=2"))
    check(all(sections[name] == ["Terminated"] for name in (INFO, VECTOR, EAGER)), "CUDA timeout receipts")
    serial = sections["serial"]
    results = {m[2]: m[1] for line in serial if (m := re.fullmatch(r"([a-f0-9]{64})  (\S+)", line))}
    for name in LOGS:
        check(results[name.replace("-123", "")] == fingerprints[name], f"{name} guest checksum")
    check(sum(line.startswith(DONE) for line in serial) == 5, "five kernel completion excerpts")
    ordered(serial, (MAPPED, ONE_THREAD, FUTEX, "cuda-exit=143",
                     MAPPED, ONE_THREAD, FUTEX, "cuda-exit=143", EXEC, DONE, SUBMIT, WAITEX, RETIRE,
                     "PASS user-sync submit=unrequested", "WAITEX id=1 threshold=1 value=1",
                     "WAITEX id=1 threshold=5 value=5", "compute-exit=0",
                     MAPPED, ONE_THREAD, FUTEX, "cuda-eager-exit=143"))


def verify_serial(raw, expected, excerpt):
    start = raw.find(b"timeout -k 2 16 /opt/cuda/run --info >info.log")
    check(start >= 0, "initial CUDA probe boundary")
    scoped = raw[raw.rfind(b"\n", 0, start) + 1:]
    end = re.search(rb"(?m)^[a-f0-9]{64}  eager\.log\r\n", scoped)
    check(end, "eager CUDA probe boundary")
    scoped = scoped[:end.end()]
    check(digest(scoped) == expected, "bounded serial digest")
    text = scoped.decode()
    ordered(text.splitlines(), excerpt, exact=True)
    commands = (("timeout -k 2 16 /opt/cuda/run --info", "cuda-exit=143"),
                ("timeout -k 2 16 /opt/cuda/run >vector.log", "cuda-exit=143"),
                ("LD_BIND_NOW=1 timeout -k 1 6 /opt/cuda/run --info", "cuda-eager-exit=143"))
    for command, status in commands:
        window = text.split(command, 1)[1].split(f"\n{status}\r", 1)[0]
        trace = [line for line in window.splitlines() if line.startswith("Keruba nvgpu ")]
        check(trace[-3:] == [MAPPED, ONE_THREAD, FUTEX], f"last trace for {command}")
    runs = text.split("chmod +x user-sync123", 1)[1].split("wget -qO compute120", 1)[0]
    once, repeats = runs.split("for i in 1 2 3 4;do echo run=$i", 1)
    as_opens = list(re.finditer(r"Control\(Gpu\) ioctl=0xc0104708 result=Ok\(0\)", once))
    check(len(as_opens) == 2 and EXEC not in once[:as_opens[1].start()],
          "allocation-only mode made no hardware push")
    for window, count in ((once[as_opens[1].start():], 1), (repeats, 4)):
        check(window.count("Control(Gpu) ioctl=0xc0104708 result=Ok(0)") == count,
              f"{count} fresh address spaces")
        markers = (EXEC, DONE, SUBMIT, WAITEX, RETIRE)
        events = [marker for line in window.splitlines() for marker in markers if marker in line]
        check(events == list(markers) * count and "Control(Host) ioctl=0x40044802" not in window,
              f"{count} GPU release completions, guest waits and teardowns without CPU increments")


def verify_raw(board, baseline, tree, fingerprints, sections):
    check((board / "source-tree").read_text().strip() == tree, "archived kernel tree")
    verify_serial((board / "first-serial.rx").read_bytes(), fingerprints[SERIAL], sections["serial"])
    for name in (NATIVE, *LOGS):
        data = ((baseline if name == NATIVE else board) / name).read_bytes()
        check(digest(data) == fingerprints[name], f"original {name} fingerprint")
        ordered(data.decode().splitlines(), sections[name], exact=True)
        if name in (INFO, VECTOR, EAGER):
            check(not re.search(rb"(?m)^(?:driver_api=|device=|CUDA_HARDWARE)", data),
                  f"{name} stopped before device enumeration")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, nargs=2, metavar=("BOOT123", "BASELINE_ROOT"))
    parser.add_argument("--git", action="store_true", help="verify kernel and probe revisions")
    args = parser.parse_args()
    try:
        tree, fingerprints, sections = record()
        verify_public(fingerprints, sections)
        if args.raw:
            verify_raw(*args.raw, tree, fingerprints, sections)
        if args.git:
            revision = subprocess.check_output(["git", "rev-parse", f"{KERNEL}^{{tree}}"],
                                               cwd=ROOT, text=True).strip()
            source = subprocess.check_output(
                ["git", "show", f"{PROBE}:compat/xavier/cuda/user-sync/user-sync.c"], cwd=ROOT
            )
            check(revision == tree and digest(source) == SOURCE_SHA, "kernel tree and probe source")
    except (IndexError, KeyError, OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")
    print("Boot 123 allocation and five syncpoint releases, Linux baseline, and CUDA timeouts verified")
    if args.raw:
        print("Original logs and five independent hardware release traces verified")
    if args.git:
        print("Kernel and probe revisions verified")


if __name__ == "__main__":
    main()
