"""Verify Xavier virtual reservations and PI mutex results on boots 126 and 127."""

import argparse
from pathlib import Path
import re
import runpy
import subprocess

ROOT = Path(__file__).resolve().parent
COMMON = runpy.run_path(str(ROOT.parent / "tegra-as/check.py"))
bounded, check, digest = (COMMON[name] for name in ("bounded", "check", "digest"))
REVISIONS = {
    126: ("0aa77d93", "4bd0b6fb7ca2ed22d4487c5012c6aafb47460636"),
    127: ("2e7caf3d", "c300cd2ee9312a38a284bc841de760801e90f618"),
}
PROBES = {
    "va": ("344c54f1", "va-reserve", "441e6185b5bbe5f7b3b84c5573ace8f6c96764e54fea2b5bb0dc09b05c6d7cea"),
    "pi": ("74a4e177", "pi-mutex", "814076577512a2a29d82e36affedb6e8685391341acb80f564c55f7412d6bb36"),
}
HASH_NAMES = ("linux-and-keruba-va", "linux-pi", "keruba-pi")
FOLLOWUP_HASH_NAMES = ("keruba-va", "keruba-pi")
VA = ("running=./va-reserve126", "hint_available=true hint_match=true",
      "reservations=pass maps_mode=---p ranges=3", "partial_munmap=pass prefix=hole suffix=---p",
      "PASS lazy-va reservations=3 released=all", "exit=0")
MODES = ("recursive", "contended", "timeout")
EXPECTED_PI = ("Linux recursive: PASS, exit=0",
               "Linux contended: trylock=16, timedlock=0, exit=0",
               "Linux timeout: trylock=16, timedlock=110, exit=0",
               *(f"Keruba {mode}: pthread_mutex_init=95, exit=1" for mode in MODES))
FOLLOWUP_PI = tuple(row.replace("Linux", "Keruba", 1) for row in EXPECTED_PI[:3])


def fingerprints(boot, metadata, names):
    kernel, tree = REVISIONS[boot]
    expected = [f"boot {boot}", f"kernel {kernel}", f"tree {tree}"]
    expected.extend(f"{name} probe {rev}" for name, (rev, _, _) in PROBES.items())
    rows = metadata.splitlines()
    check(rows[:len(expected)] == expected and len(rows) == len(expected) + len(names),
          f"Boot {boot} source identifiers")
    hashes = {}
    for key, row in zip(names, rows[len(expected):]):
        match = re.fullmatch(key + r" sha256 ([a-f0-9]{64})", row)
        check(match, f"Boot {boot} {key} fingerprint")
        hashes[key] = match[1]
    return hashes


def public():
    metadata, va, pi = (ROOT / "board-126.txt").read_text().strip().split("\n\n")
    hashes = fingerprints(126, metadata, HASH_NAMES)
    check(tuple(va.splitlines()) == ("[matched virtual reservation receipt]", *VA), "VA receipt")
    check(digest(("\n".join(VA) + "\n").encode()) == hashes[HASH_NAMES[0]], "VA receipt bytes")
    check(tuple(pi.splitlines()) == ("[PI mutex results]", *EXPECTED_PI), "PI result excerpts")
    followup, results = (ROOT / "board-127.txt").read_text().strip().split("\n\n")
    followup_hashes = fingerprints(127, followup, FOLLOWUP_HASH_NAMES)
    expected = ("[Boot 127 results]", "VA receipt matches Boot 126 and Linux", "PI receipt matches Linux",
                *FOLLOWUP_PI)
    check(tuple(results.splitlines()) == expected, "Boot 127 receipt excerpts")
    check(followup_hashes["keruba-va"] == hashes["linux-and-keruba-va"], "matching VA fingerprints")
    check(followup_hashes["keruba-pi"] == hashes["linux-pi"], "matching PI fingerprints")
    return hashes, followup_hashes


def verify_pi(log, success):
    runs = log.decode().split("running=./pi126")[1:]
    check(len(runs) == len(MODES), "three PI modes ran")
    for mode, run in zip(MODES, runs):
        argument, *rows = run.splitlines()
        check(argument == ("" if mode == "recursive" else f" --{mode}"), f"PI {mode} argument")
        setup = ("pthread_mutexattr_init rc=0 expected=0", "pthread_mutexattr_settype recursive rc=0 expected=0",
                 "pthread_mutexattr_setprotocol PI rc=0 expected=0")
        check(tuple(rows[:3]) == setup, f"PI {mode} attributes")
        if success:
            check(rows[3] == "pthread_mutex_init rc=0 expected=0"
                  and rows[-2:] == [f"PASS pi-mutex mode={mode}", "exit=0"], f"PI {mode} success")
            if mode == "recursive":
                operations = ("lock first", "lock recursive", "unlock recursive", "unlock first")
                check(all(f"{op} rc=0 expected=0" in rows for op in operations), "recursive locking")
            else:
                timed = 0 if mode == "contended" else 110
                check("child pthread_mutex_trylock rc=16 expected=16" in rows
                      and f"child pthread_mutex_timedlock rc={timed} expected={timed}" in rows, f"PI {mode} wait")
        else:
            check(rows[3:] == ["pthread_mutex_init rc=95 expected=0",
                               "FAIL pthread_mutex_init: Operation not supported",
                               "pthread_mutexattr_destroy rc=0 expected=0", "exit=1"], f"PI {mode} init failure")


def verify_raw(board, followup, baseline, hashes, followup_hashes):
    for boot, capture in ((126, board), (127, followup)):
        check((capture / "source-tree").read_text().strip() == REVISIONS[boot][1], f"Boot {boot} source tree")
    serial = (board / "first-serial.bin").read_bytes()
    va = (board / "va-126.log").read_bytes()
    linux = (baseline / "native126/pi126.txt").read_bytes()
    keruba = (board / "pi-126.log").read_bytes()
    check(va == (baseline / "native126/va126.txt").read_bytes(), "Linux and Keruba VA byte comparison")
    for key, data in zip(HASH_NAMES, (va, linux, keruba)):
        check(digest(data) == hashes[key], f"{key} fingerprint matches")
    for anchor, basename, expected in ((b"chmod +x va-reserve126", b"va.log", digest(va)),
                                       (b"chmod +x pi126", b"pi.log", digest(keruba))):
        _, fingerprint = bounded(serial, anchor, basename)
        check(fingerprint == expected, f"{basename.decode()} on-board fingerprint")
    verify_pi(linux, success=True)
    verify_pi(keruba, success=False)
    followup_va = (followup / "va-127.log").read_bytes()
    followup_pi = (followup / "pi-127.log").read_bytes()
    for key, data in zip(FOLLOWUP_HASH_NAMES, (followup_va, followup_pi)):
        check(digest(data) == followup_hashes[key], f"Boot 127 {key} fingerprint matches")
    check(followup_va == va, "Boot 127 and Linux VA byte comparison")
    check(followup_pi == linux, "Boot 127 and Linux PI byte comparison")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", action="store_true", help="verify kernel and probe revisions")
    parser.add_argument("--raw", type=Path, nargs=3, metavar=("BOOT126", "BOOT127", "BASELINE_ROOT"))
    args = parser.parse_args()
    try:
        hashes, followup_hashes = public()
        if args.git:
            for kernel, expected in REVISIONS.values():
                tree = subprocess.check_output(["git", "rev-parse", f"{kernel}^{{tree}}"], cwd=ROOT)
                check(tree.decode().strip() == expected, f"kernel revision {kernel}")
            for revision, probe, expected in PROBES.values():
                data = subprocess.check_output(["git", "show", f"{revision}:compat/xavier/cuda/{probe}/{probe}.c"],
                                               cwd=ROOT)
                check(digest(data) == expected, f"{probe} source")
        if args.raw:
            verify_raw(*args.raw, hashes, followup_hashes)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boots 126 and 127 virtual reservation and PI mutex evidence")


if __name__ == "__main__":
    main()
