"""Verify Xavier SM message mapping and compute mode receipts."""

import argparse
from hashlib import sha256
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent
# Kernel revision and tree, probe revision and source hash, staged executable hash,
# and native application receipt hash.
RECORDS = {
    136: ("07392e29", "15bfce8c7ea172ac50e5c65f84045729236e2488", "8a9835ec",
          "1187473afc3dc9be41e6bb32cd8d78af24da13dfa5df5fef6c7e7fde19fcb5ee",
          "4b070a5a08210d4410468caace051288f7cef67880f0b866b25034e218b313ea",
          "cc32e69b2d2598178e431a393dd9db1ba6234b79004f73f2163f6119d7dc1178"),
    137: ("93e78ddd", "5aa54e66e2320dce7946e85d51fac178b013a8b1", "4ad4339d",
          "3de2cdc667f6f3d5871fa7637d1227a91781a6f4693a0e934d71046ab30591c9",
          "0e795f0d94ded017925cd03b0aa60a3523c7d4a37caf9a5a4b2b847823f9ac7c",
          "c6c32f5129fbad910fa6db929f79e38a934e070443943d1ff84e2b279afcc116"),
}
PROBES = {
    136: ("as-modes", "sm136.txt", "msg", b"sm-message "),
    137: ("user-submit", "pm137.txt", "mode", b"preempt "),
}


def check(condition, label):
    if not condition:
        raise ValueError(label)


def digest(data):
    return sha256(data).hexdigest()


def selected(boot, data):
    prefix = PROBES[boot][3]
    return b"\n".join(row for row in data.splitlines() if row.startswith((prefix, b"PASS ", b"exit="))) + b"\n"


def public():
    records = {boot: (ROOT / f"board-{boot}.txt").read_bytes() for boot in RECORDS}
    rows = records[136].splitlines()
    expected = []
    for kind in (b"0xca", b"0xcb"):
        expected.extend((b"sm-message kind=" + kind + b" flags=0x115 page=4096",
                         b"sm-message map_unmap=pass checking_pitch_reuse", b"sm-message pitch_reuse=pass"))
    check(rows == [*expected, b"PASS sm-message", b"exit=0"], "SM message mapping and pitch reuse")

    rows = records[137].splitlines()
    requests = ((0, 0, 2, 0), (0, 1, 2, 0), (0, 1, 4, 0), (0, 0, 2, 22), (0, 0, 4, 0),
                (0, 1, 1, 22), (0, 0, 0, 0), (1, 2, 0, 0), (1, 2, 4, 0), (1, 2, 1, 22))
    expected = [f"preempt tsg={tsg} lane={lane} graphics=0 compute={mode} rc={-int(bool(error))} "
                f"errno={error} expected_errno={error} match=yes".encode()
                for tsg, lane, mode, error in requests]
    check(rows == [*expected, b"PASS preempt=c3c0 tsgs=2 lanes=3 requests=10 guarded_releases=20", b"exit=0"],
          "compute mode outcomes and guarded releases")
    return records


def raw_board(boot, capture, baseline, record):
    _, tree, _, _, binary, receipt = RECORDS[boot]
    probe, native, stem, _ = PROBES[boot]
    check((capture / "source-tree").read_text().strip() == tree, f"Boot {boot} kernel tree")
    exe = baseline / "cuda" / f"{probe}-{boot}"
    check(digest(exe.read_bytes()) == binary, f"Boot {boot} staged executable fingerprint")
    data = (baseline / f"native{boot}" / native).read_bytes()
    check(digest(data) == receipt, f"Boot {boot} native receipt fingerprint")
    for repeat in (stem, stem + "2"):
        check((capture / f"{repeat}-{boot}.log").read_bytes() == data, f"Boot {boot} {repeat} native match")
    check(selected(boot, data) == record, f"Boot {boot} selected receipts")


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    for boot, (kernel, tree, revision, source, *_) in RECORDS.items():
        probe = PROBES[boot][0]
        check(git("rev-parse", f"{kernel}^{{tree}}").decode().strip() == tree, f"kernel tree {kernel}")
        code = git("show", f"{revision}:compat/xavier/cuda/{probe}/{probe}.c")
        check(digest(code) == source, f"probe source {revision}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", nargs="?", const=Path.cwd(), type=Path, metavar="REPO")
    parser.add_argument("--raw", nargs=3, type=Path, metavar=("BOOT136", "BOOT137", "BASELINE_ROOT"))
    args = parser.parse_args()
    try:
        records = public()
        if args.git:
            git_sources(args.git)
        if args.raw:
            for boot, capture in zip(RECORDS, args.raw[:2]):
                raw_board(boot, capture, args.raw[2], records[boot])
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boots 136 and 137 Tegra SM message maps and compute mode options")


if __name__ == "__main__":
    main()
