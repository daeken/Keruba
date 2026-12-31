#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Review a completed x86-64 BusyBox comparison from retained files."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import runpy
import sys

HERE = Path(__file__).resolve().parent
RUNNER = HERE / "check_busybox.py"
CHECK = runpy.run_path(str(RUNNER))
REF = CHECK["REFERENCE"]
PROFILE = CHECK["PROFILE"]
CAPTURE_SCHEMA = "keruba-m4-x86-paired-observation/1"
SCHEMA = "keruba-m4-x86-review/1"
LOGS = ("serial.log", "qemu-stderr.log", "serial-input.json", "serial-timing.json", "result.json")
BOOT_ORDER = tuple((f"{guest}-{index}", guest) for guest in ("linux", "keruba") for index in (1, 2))
SNAPSHOTS = {"archive": "initramfs.cpio", "linux": "linux.bzImage", "keruba": "keruba.elf"}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def snapshot_paths(out, manifest):
    origin = Path(manifest["archive"]["path"]).parent
    require(origin.is_absolute(), "missing absolute capture origin")
    paths = {}
    for name, basename in SNAPSHOTS.items():
        record = manifest[name]
        require(record["path"] == str(origin / basename), f"unexpected recorded {name} path")
        path = out / basename
        require(path.is_file() and not path.is_symlink(), f"missing {basename} snapshot")
        REF["require_digest"](path, record["sha256"])
        paths[name] = path
    return paths


def check_profile(manifest):
    require(manifest["schema"] == CAPTURE_SCHEMA and manifest["result"] == "pass",
            "expected a successful x86-64 BusyBox comparison")
    cpus, accel, network = (manifest[key] for key in ("cpus", "accel", "network"))
    require(type(cpus) is int and 1 <= cpus <= 4 and accel in ("kvm", "tcg") and type(network) is bool,
            "invalid capture CPU, accelerator or network profile")
    require(manifest["host_env"] == REF["ENV"] and manifest["deadline_seconds"] == REF["OUTPUT_TIMEOUT"]
            and manifest["interrupt_pause_ns"] == REF["INTERRUPT_PAUSE_NS"], "capture policy differs")
    require(manifest["runner_sha256"] == REF["digest"](RUNNER)
            and manifest["oracle_sha256"] == REF["digest"](CHECK["REFERENCE_PATH"]),
            "capture runner or oracle differs from this checkout")
    linux = manifest["linux"]
    require((linux["release"], linux["commit"], linux["sha256"])
            == (REF["LINUX_VERSION"], REF["LINUX_COMMIT"], PROFILE["LINUX_SHA"]),
            "Linux snapshot differs from the pinned x86-64 reference")
    qemu = manifest["qemu"]
    # The runner records the executable identity without copying it into
    # the capture. Review its launch record using the original paths.
    require(Path(qemu["path"]).is_absolute() and re.fullmatch(r"[0-9a-f]{64}", qemu["sha256"])
            and re.fullmatch(r"QEMU emulator version \S+(?: .+)?", qemu["version"]),
            "invalid recorded QEMU identity")
    expected = {
        guest: CHECK["command"](qemu["path"], manifest[guest]["path"], manifest["archive"]["path"],
                                cpus=cpus, accel=accel, network=network)
        for guest in ("linux", "keruba")
    }
    require(manifest["qemu_argv"] == expected,
            "recorded commands differ from the paired launch profile")
    return cpus, accel, network


def review_boot(out, run, name, guest, *, cpus, archive_bytes, entry, expected):
    require((run["run"], run["guest"], run["result"]) == (name, guest, "pass"),
            f"{name}: missing or unsuccessful boot record")
    require(type(run["qemu_status"]) is int and run["qemu_status"] == 0,
            f"{name}: expected a successful QEMU exit")
    folder = out / name
    require(folder.is_dir() and not folder.is_symlink(), f"{name}: missing boot evidence")
    require(set(run["logs"]) == set(LOGS) == {path.name for path in folder.iterdir()},
            f"{name}: unexpected or incomplete log set")
    require(not (folder / "qemu-stderr.log").stat().st_size, f"{name}: unexpected QEMU stderr")
    require((folder / "serial.log").stat().st_size <= REF["SERIAL_LIMIT"], f"{name}: serial log exceeds limit")
    logs = {}
    for log in LOGS:
        path = folder / log
        require(path.is_file() and not path.is_symlink(), f"{name}: invalid {log} artifact")
        data = path.read_bytes()
        require(sha256(data).hexdigest() == run["logs"][log], f"{name}: {log} digest differs from capture")
        logs[log] = data
    require(not logs["qemu-stderr.log"], f"{name}: unexpected QEMU stderr")
    require(json.loads(logs["serial-input.json"]) == CHECK["STDIN_HEX"],
            f"{name}: interactive input differs from the pinned transcript")
    timings = json.loads(logs["serial-timing.json"])
    REF["validate_timings"](timings)
    raw = logs["serial.log"]
    if guest == "linux":
        CHECK["check_linux_transport"](raw, cpus)
    else:
        CHECK["check_keruba_transport"](raw, cpus, archive_bytes, entry)
    observed = REF["parse_serial"](raw)
    reported = json.loads(logs["result.json"])
    require(json.dumps(reported, sort_keys=True) == json.dumps(observed, sort_keys=True),
            f"{name}: saved observation differs from the serial log")
    REF["compare"](expected, observed)
    return observed, {
        "guest": guest,
        "serial_sha256": run["logs"]["serial.log"],
        "result_sha256": run["logs"]["result.json"],
        "ctrl_c_pause_ns": timings[2]["sent_ns"] - timings[2]["marker_ns"],
    }


def review(out: Path):
    """Return path-independent observations after replaying the four serial logs."""
    out = out.expanduser().resolve(strict=True)
    manifest_path = out / "manifest.json"
    require(manifest_path.is_file() and not manifest_path.is_symlink(), "missing capture manifest")
    manifest_bytes = manifest_path.read_bytes()
    manifest = json.loads(manifest_bytes)
    cpus, accel, network = check_profile(manifest)
    paths = snapshot_paths(out, manifest)
    archive_bytes = paths["archive"].stat().st_size
    require(type(manifest["archive"]["bytes"]) is int and manifest["archive"]["bytes"] == archive_bytes,
            "archive length differs from the capture")
    entry = CHECK["archive_entry"](paths["archive"])
    REF["require_digest"](paths["archive"], manifest["archive"]["sha256"])
    runs = manifest["observations"]
    require(isinstance(runs, list) and len(runs) == len(BOOT_ORDER),
            "expected two Linux and two Keruba boot records")
    expected = REF["expected_observation"]()
    baseline = None
    boots = {}
    for run, (name, guest) in zip(runs, BOOT_ORDER, strict=True):
        observed, boots[name] = review_boot(out, run, name, guest, cpus=cpus,
                                           archive_bytes=archive_bytes, entry=entry, expected=expected)
        if baseline is None:
            baseline = observed
        else:
            REF["compare"](baseline, observed)
    return {
        "schema": SCHEMA,
        "manifest_sha256": sha256(manifest_bytes).hexdigest(),
        "cpus": cpus,
        "accel": accel,
        "network": network,
        "boots_per_kernel": 2,
        "linux": {key: manifest["linux"][key] for key in ("release", "commit", "sha256")},
        "keruba": {"sha256": manifest["keruba"]["sha256"]},
        "archive": {"bytes": archive_bytes, "sha256": manifest["archive"]["sha256"]},
        "busybox_sha256": PROFILE["BUSYBOX_SHA"],
        "qemu": {key: manifest["qemu"][key] for key in ("version", "sha256")},
        "runner_sha256": manifest["runner_sha256"],
        "oracle_sha256": manifest["oracle_sha256"],
        "interrupt_pause_ns": manifest["interrupt_pause_ns"],
        "boots": boots,
        "matched_cases": baseline["cases"],
        "interactive": baseline["interactive"],
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="directory from check_busybox.py")
    try:
        report = review(parser.parse_args(argv).directory)
    except (CHECK["RunError"], OSError, ValueError, KeyError, TypeError) as error:
        parser.exit(1, f"Incomplete or inconsistent x86-64 BusyBox evidence: {error}\n")
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
