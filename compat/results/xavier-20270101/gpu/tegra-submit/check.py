"""Verify the Xavier timeslice, mediated submit and compute setup records."""

import argparse
from hashlib import sha256
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parent
SOURCE = "compat/xavier/cuda/user-submit/user-submit.c"
KERNELS = {
    134: ("6f9de931", "20fb473c8ec73e51b0f650354218586cd0c8da1b"),
    135: ("988d7b9b", "50a58853f624c9d6a713885ecb7b31b499b021c4"),
}
# Probe revision, source hash, staged executable suffix and executable hash.
PROBES = {
    "schedule": ("18ca9b25", "5cb15d22a067722df7b8ece2eebea3e3bbd14c68b373e206c44a064252b9fbc2",
                 "134", "891165ef3b05c07301bc243711475576d7aa99886c25a9da4bfce02ae4a59063"),
    "legacy": ("e74e818c", "8da32b625e11e2e9aea3318329c18eaac03745a7baa96ee4a1f7e41a8d0036c0",
               "134b", "546cf3ec2c0bc64f0cad5c1607a4c4579724b9ef17af6db4ee2f5b174bba2245"),
    "config": ("d445db06", "671b7321889fd9365fd9adc1b3e5c9192173e66563a7283925726f2a9f123ed1",
               "135", "a58c05e58ff4e6678916ef9ada26e54733befed9f10af0031b9181ef6a9d8f48"),
}
NATIVE = {
    "schedule": ("native134/sched134.txt", "d961ebe46f4850184c703c24574f77324988cb760da896a9e210f379547aa93d"),
    "legacy": ("native134/legacy134b.txt", "84c9bb1548e58f01088f6099678ed6f221565f3f9c8626c6cdd74b956db1e9d2"),
    "config": ("native135/setup135.txt", "b1846a3a918d1372b4d80e8157d1b39b4dfaae9353ed1448f996d1ec1cf46f89"),
}
LEGACY_BEFORE = "b4a9236ea53080a9183c71769ffee8f57830c80edbcffb24a5d7c6753f5e8e2c"
PUBLIC = {
    134: "e933aaaa27f58bb9e06857c6ced94fbd226f6f8070509501a4d3a7d1dafa5131",
    135: "d70774038896ea31b21427e9ffbb385fd9e0744ee0b59a445afd5eb9804c1d5d",
}
HEADINGS = {"schedule": "--schedule --wfi", "legacy": "--legacy", "config": "--compute-setup"}
SELECT = {
    "schedule": (b"default_timeslice_us=", b"set_timeslice_us=", b"wfi ", b"PASS ", b"exit="),
    "legacy": (b"legacy_no_fence ", b"legacy_fence ", b"legacy_phases ", b"PASS ", b"exit="),
    "config": (b"compute_setup step=", b"PASS ", b"exit="),
}


def check(condition, label):
    if not condition:
        raise ValueError(label)


def digest(data):
    return sha256(data).hexdigest()


def selected(name, data):
    return b"\n".join(line for line in data.splitlines() if line.startswith(SELECT[name]))


def record(*parts):
    return b"\n\n".join(f"[{HEADINGS[name]}]\n".encode() + selected(name, data)
                        for name, data in parts) + b"\n"


def public():
    board = {}
    for boot, expected in PUBLIC.items():
        data = (ROOT / f"board-{boot}.txt").read_bytes()
        check(digest(data) == expected, f"Boot {boot} public excerpt fingerprint")
        board[boot] = data
    return board


def basis(root, name):
    _, _, exe, binary_sha = PROBES[name]
    log, log_sha = NATIVE[name]
    check(digest((root / "cuda" / f"user-submit-{exe}").read_bytes()) == binary_sha,
          f"{name} executable fingerprint")
    data = (root / log).read_bytes()
    check(digest(data) == log_sha, f"{name} native receipt fingerprint")
    return data


def raw_board(boot, capture, baseline, board):
    check((capture / "source-tree").read_text().strip() == KERNELS[boot][1], f"Boot {boot} source tree")
    names = ("schedule",) if boot == 134 else ("legacy", "config")
    parts = []
    for name in names:
        data = basis(baseline, name)
        for stem in (name, name + "2"):
            check((capture / f"{stem}-{boot}.log").read_bytes() == data, f"Boot {boot} {stem} native match")
        parts.append((name, data))
    if boot == 134:
        basis(baseline, "legacy")
        data = (capture / "legacy-134.log").read_bytes()
        check(digest(data) == LEGACY_BEFORE
              and b"NVGPU_IOCTL_CHANNEL_SUBMIT_GPFIFO: Operation not supported" in data.splitlines(),
              "Boot 134 legacy failure fingerprint")
        parts.append(("legacy", data))
    check(record(*parts) == board, f"Boot {boot} public excerpts match local receipts")


def git_sources(repo):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=repo)

    for kernel, tree in KERNELS.values():
        check(git("rev-parse", f"{kernel}^{{tree}}").decode().strip() == tree, f"kernel tree {kernel}")
    for rev, source, _, _ in PROBES.values():
        check(digest(git("show", f"{rev}:{SOURCE}")) == source, f"probe source {rev}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--git", nargs="?", const=Path.cwd(), type=Path, metavar="REPO")
    parser.add_argument("--raw", nargs=3, type=Path, metavar=("BOOT134", "BOOT135", "BASELINE_ROOT"))
    args = parser.parse_args()
    try:
        board = public()
        if args.git:
            git_sources(args.git)
        if args.raw:
            for boot, capture in zip(KERNELS, args.raw[:2]):
                raw_board(boot, capture, args.raw[2], board[boot])
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"FAIL {error}\n")
    print("PASS Boots 134 and 135 Tegra timeslice, raw submit and compute setup evidence")


if __name__ == "__main__":
    main()
