# SPDX-License-Identifier: MIT
"""Check the public SSH evidence and optionally replay the three local archives."""

import argparse
from datetime import datetime, timezone
import gzip
import hashlib
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
PIN = "ed6ce46c2b764d35f52b443bba7fb3304876d8b47922ca8464d86ca433ad605e"
RUNS = ("nvme-entropy", "rng1-clock", "ssh-terminal")
IMAGES = ("KerubaEntropy", "KerubaRNG", "KerubaTTY")
REVISIONS = (
    "41aa0b8db8dafddedc07285188e568d257d1140d",
    "fb69a9a978b1ce997eb83c98602e0e690da5403a",
    "a6b2ab15c26a5189d247eebc5645021963815870",
)
PEERS = (
    {},
    {"command": "ssh64a.log", "save": "ssh64b.log", "pty": "ssh64c.log"},
    {"pty": "ssh65a.log", "read-back": "ssh65b.log"},
)
COUNTS = (18, 30, 26)
PAYLOAD_SIZE = 2097289
UNAME = "Linux keruba 6.12.121-keruba Keruba Linux personality aarch64 Linux"
MARKER = "keruba-xavier-ext4-persistence-v1"
HEX = r"[0-9a-f]{64}"
PROBE = re.compile(
    r"^\d+ \(sh\) [A-Z] \d+ \d+ \d+ (-?\d+) (-?\d+)(?: -?\d+)+$", re.M
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def fingerprint(path, *, compressed=False):
    sha = hashlib.sha256()
    size = 0
    with (gzip.open(path, "rb") if compressed else path.open("rb")) as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            size += len(block)
            sha.update(block)
    return {"bytes": size, "sha256": sha.hexdigest()}


def payload():
    data = bytes((i * 37 + (i >> 8) * 13 + (i >> 16) * 71) & 255 for i in range(PAYLOAD_SIZE))
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def text(data):
    return re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", data).decode("ascii").replace("\r", "")


def one(pattern, data, message):
    matches = re.findall(pattern, data, re.M)
    require(len(matches) == 1, message)
    return matches[0]


def manifest(directory, count):
    data = (directory / "SHA256SUMS").read_bytes()
    files = {}
    for line in data.decode("ascii").splitlines():
        items = re.fullmatch(rf"({HEX}) [ *]([a-zA-Z0-9_.-]+(?:/[a-zA-Z0-9_.-]+)*)", line)
        require(items is not None, "malformed archive manifest")
        digest, name = items.groups()
        path = (directory / name).resolve()
        require(name not in files and path.is_relative_to(directory), "invalid archive file entry")
        require(fingerprint(path)["sha256"] == digest, "archive file checksum differs")
        files[name] = digest
    require(len(files) == count, "unexpected archive manifest count")
    return files, hashlib.sha256(data).hexdigest()


def console_facts(console, index):
    if index == 0:
        require(re.search(r"^Keruba RNG1 unavailable Gated\b", console, re.M),
                "missing RNG1 clock-gated diagnosis")
        rate = None
    else:
        rate = int(one(r"^Keruba RNG1 hardware random bytes ready clock=(\d+) Hz$",
                       console, "missing working RNG1 clock"))
    marker = "written and synced" if index == 0 else "persisted"
    require(f"xavier-ext4: marker {marker}" in console, "missing writable-root marker")
    require(re.search(r"Alpine Linux \(?3\.25\.1\)? / aarch64 \(ext4 root\)", console), "wrong root")
    require(re.search(r"^Keruba root \S+ ext4 read_only=false, \d+ frames$", console, re.M),
            "missing mounted ext4 root")
    reads, writes, flushes = one(
        r"^Keruba NVMe root reads=(\d+) writes=(\d+) flushes=(\d+) stop=Ok\(\(\)\)$",
        console, "missing successful NVMe shutdown",
    )
    require("Keruba power down" in console.splitlines(), "missing clean power down")

    samples = []
    if index:
        ready = list(re.finditer(r"^ssh-once ready\b", console, re.M))
        require(ready, "missing one-shot SSH launcher")
        tail = console[ready[-1].start():]
        require("can't set tty process group" not in console if index == 2
                else "can't set tty process group" in tail, "unexpected serial job control")
        samples = [(int(dev) != 0, int(fg) > 0) for dev, fg in PROBE.findall(tail)]
        require(samples == ([(False, False)] if index == 1 else [(True, True)]),
                "unexpected post-SSH serial terminal state")
    entropy_read = None
    if index == 1:
        require(re.search(r"^RNG1 64\b[^\n]*\bread passed$", console, re.M),
                "missing 64-byte entropy check")
        entropy_read = 64
    return {
        "rng_clock_hz": rate,
        "entropy_read_bytes": entropy_read,
        "marker": marker,
        "post_ssh_serial": dict(zip(("controlling_tty", "foreground_group"), samples[0]))
        if samples else None,
        "nvme_shutdown": [int(reads), int(writes), int(flushes)],
    }


def terminal_facts(log):
    lines = log.splitlines()
    for before, after in (("stty rows 32 cols 96; stty size", "32 96"), ("uname -a", UNAME)):
        require(any(command.endswith("$ " + before) and output == after
                    for command, output in zip(lines, lines[1:])), "terminal probe differs")
    require(any(re.fullmatch(r"/dev/pts/\d+", line) for line in lines)
            and {"3.25.1", "dropbear", MARKER, "Interactive SSH verified, exit status 23"}
            <= set(lines), "missing interactive SSH evidence")
    return {"rows": 32, "columns": 96, "exit": 23, "uname": UNAME}


def replay(directory, index, expected_payload):
    directory = directory.resolve(strict=True)
    files, manifest_sha = manifest(directory, COUNTS[index])
    stem = IMAGES[index]
    peers = PEERS[index]
    needed = {"record.json", "first-attempt.txt", "first-prompt.bin", "first-serial.bin",
              "live-first.rx", "postboot-ubuntu.txt", "alpine.ext4.gz", "after.ext4.gz",
              f"{stem}.Image", f"{stem}.elf", *peers.values()}
    if index:
        needed.add("before.ext4.gz")
    require(needed <= files.keys(), "capture inputs are not all on the manifest")

    meta = json.loads((directory / "record.json").read_bytes())
    require(meta["commit"] == REVISIONS[index], "unexpected archive revision")
    selected = datetime.fromisoformat(meta["selected_utc"].replace("Z", "+00:00"))
    require(selected.utcoffset() == timezone.utc.utcoffset(selected), "selection time is not UTC")
    serial = (directory / "first-serial.bin").read_bytes()
    raw = (directory / "live-first.rx").read_bytes()
    span = meta["output"]
    require(fingerprint(directory / "live-first.rx") == meta["raw"]
            and raw[span["start"]:span["end"]] == serial
            and (directory / "first-serial.bin").stat().st_size == span["bytes"]
            and files["first-serial.bin"] == span["sha256"]
            and serial.startswith((directory / "first-prompt.bin").read_bytes()),
            "serial capture does not match its recorded slice")
    excerpt = text((directory / "first-attempt.txt").read_bytes())
    facts = console_facts(text(serial), index)
    require(console_facts(excerpt, index) == facts, "console excerpt differs")

    seed = fingerprint(directory / "alpine.ext4.gz", compressed=True)
    after = fingerprint(directory / "after.ext4.gz", compressed=True)
    require(seed == meta["seed_ext4"] and after == meta["after"], "ext4 image digest differs")
    before = fingerprint(directory / "before.ext4.gz", compressed=True) if index else seed
    require(not index or before == meta["before"], "pre-boot ext4 image differs")
    host = text((directory / "postboot-ubuntu.txt").read_bytes())
    require(one(rf"^inner_sha256=({HEX})$", host, "missing extracted ext4 digest") == after["sha256"],
            "host extraction does not match exit image")
    guard = one(rf"^guard_sha256=({HEX})$", host, "missing guard digest")
    passes = re.findall(r"^Pass (\d+): Checking ", host, re.M)
    require(passes == list("12345") and MARKER in host, "missing host ext4 check or marker")

    terminal = transfer = None
    if index:
        require(re.search(rf"^{expected_payload['sha256']}  -$", host, re.M)
                and re.search(rf"\bSize: {expected_payload['bytes']}$", host, re.M),
                "missing persisted SSH payload in ext4 check")
        terminal = terminal_facts(text((directory / peers["pty"]).read_bytes()))
        mode = "save" if index == 1 else "read-back"
        transfer = text((directory / peers[mode]).read_bytes())
        require(f"SSH {mode} verified {expected_payload['bytes']} bytes "
                f"sha256={expected_payload['sha256']}" in transfer.splitlines(), "SSH payload differs")
        if index == 1:
            command = text((directory / peers["command"]).read_bytes())
            require("Keruba physical SSH OK" in command.splitlines(), "missing SSH command success")
        transfer = mode
    return {
        "revision": meta["commit"],
        "selected_utc": selected.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "manifest_sha256": manifest_sha,
        "verified_files": len(files),
        "image_sha256": files[f"{stem}.Image"],
        "elf_sha256": files[f"{stem}.elf"],
        "serial_sha256": files["first-serial.bin"],
        "host_check_sha256": files["postboot-ubuntu.txt"],
        "peer_sha256": {role: files[name] for role, name in peers.items()},
        "ext4": {"seed": seed["sha256"], "before": before["sha256"], "after": after["sha256"],
                 "guards": guard, "e2fsck_passes": len(passes)},
        "console": facts,
        "command_ssh": index == 1,
        "terminal": terminal,
        "transfer": transfer,
    }


def render(records, expected_payload):
    paragraphs = []
    for name, run in zip(RUNS, records):
        console = run["console"]
        lines = [f"[{name}] {run['selected_utc']} {run['revision'][:7]}",
                 f"Alpine Linux 3.25.1 / aarch64, writable ext4, marker {console['marker']}"]
        rate = console["rng_clock_hz"]
        lines.append(f"Keruba RNG1 hardware random bytes ready, clock {rate} Hz" if rate
                     else "Keruba RNG1 unavailable, clock gated")
        if console["entropy_read_bytes"]:
            lines.append(f"Guest verified a {console['entropy_read_bytes']}-byte random read")
        if run["command_ssh"]:
            lines.append("Keruba physical SSH OK")
        if terminal := run["terminal"]:
            lines.extend(("$ stty rows 32 cols 96; stty size",
                          f"{terminal['rows']} {terminal['columns']}",
                          "$ uname -a", terminal["uname"],
                          f"Interactive SSH verified, exit status {terminal['exit']}"))
        if mode := run["transfer"]:
            lines.append(f"SSH {mode} verified {expected_payload['bytes']} bytes "
                         f"sha256={expected_payload['sha256']}")
        if serial := console["post_ssh_serial"]:
            lines.append("Serial after SSH: controlling tty and foreground group present"
                         if serial["controlling_tty"] and serial["foreground_group"]
                         else "Serial after SSH: process-group error and no controlling tty")
        reads, writes, flushes = console["nvme_shutdown"]
        lines.extend((f"Keruba clean shutdown, NVMe reads {reads}, writes {writes}, flushes {flushes}",
                      f"Host e2fsck completed all {run['ext4']['e2fsck_passes']} passes",
                      f"Manifest verified: {run['verified_files']} files"))
        paragraphs.append("\n".join(lines))
    return "\n\n".join(paragraphs) + "\n"


def check_public(record, transcript):
    require(record["schema"] == 1 and record["payload"] == payload(), "wrong schema or payload")
    runs = record["runs"]
    require(tuple(r["revision"] for r in runs) == REVISIONS
            and tuple(r["verified_files"] for r in runs) == COUNTS, "wrong archive sequence")
    times = [datetime.strptime(r["selected_utc"], "%Y-%m-%dT%H:%M:%SZ") for r in runs]
    require(times == sorted(set(times)), "capture times are out of order")
    disks = [r["ext4"] for r in runs]
    require(disks[0]["seed"] == disks[0]["before"]
            and len({d["seed"] for d in disks}) == len({d["guards"] for d in disks}) == 1
            and all(a["after"] == b["before"] for a, b in zip(disks, disks[1:]))
            and all(d["after"] != d["before"] and d["e2fsck_passes"] == 5 for d in disks),
            "ext4 image chain differs")
    require([r["transfer"] for r in runs] == [None, "save", "read-back"]
            and [r["terminal"] is not None for r in runs] == [False, True, True]
            and [r["console"]["post_ssh_serial"] for r in runs] == [
                None, {"controlling_tty": False, "foreground_group": False},
                {"controlling_tty": True, "foreground_group": True},
            ], "SSH regression or persistence projections differ")
    require(transcript == render(runs, record["payload"]), "public transcript differs")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for phase in RUNS:
        parser.add_argument(f"--{phase}-archive", type=Path)
    args = parser.parse_args()
    data = (HERE / "record.json").read_bytes()
    require(hashlib.sha256(data).hexdigest() == PIN, "public record digest differs")
    record = json.loads(data)
    check_public(record, (HERE / "transcript.txt").read_text())
    for i, phase in enumerate(RUNS):
        directory = getattr(args, phase.replace("-", "_") + "_archive")
        if directory is not None:
            require(replay(directory, i, record["payload"]) == record["runs"][i],
                    f"{phase}: archive projection differs")
            print(f"{phase}: verified {COUNTS[i]} manifest entries and replayed the public projection")
    print("Verified public RNG, SSH, serial terminal, and ext4 evidence")


if __name__ == "__main__":
    try:
        main()
    except (OSError, EOFError, UnicodeError):
        sys.exit("SSH evidence check failed: missing or unreadable input")
    except (KeyError, TypeError, ValueError) as error:
        # Validation errors contain fixed diagnostics, never raw captures.
        sys.exit(f"SSH evidence check failed: {error}")
