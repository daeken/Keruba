#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the freestanding blocking I/O fixture and compare fresh Linux and Keruba boots."""

import argparse
from dataclasses import dataclass, field
import hashlib
import json
import math
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SERIAL_LIMIT = 1 << 20
SCHEMA = "keruba-blocking-observation/1"
ARCHES = ("aarch64", "x86_64")
PROFILES = ("initramfs", "server")
PREFIX = b"BLOCKING v1 "
BEGIN = PREFIX + b"BEGIN"
END = PREFIX + b"END"
CASE_PATTERN = rb"CASE ([a-z][a-z0-9_]{0,63}) (0|-?[1-9][0-9]{0,18})"
FAIL_PATTERN = rb"FAIL ([a-z][a-z0-9_]{0,63}) ([1-9][0-9]{0,4})"
FRAME = re.compile(PREFIX + CASE_PATTERN)
FAIL = re.compile(PREFIX + FAIL_PATTERN)
SHUTDOWN = {
    "linux": re.compile(rb"(?:\[ *[0-9]+\.[0-9]+\] )?reboot: Power down"),
    "keruba": re.compile(rb"Keruba power down"),
}
DIAGNOSTIC = re.compile(
    rb"Kernel panic|Attempted to kill init|Unable to handle kernel|Internal error:|Call trace:|"
    rb"\bOops:|\bBUG:|WARNING: CPU:|panicked at|reboot: Restarting system|"
    rb"Keruba disk shutdown errno|Keruba init wait status",
    re.IGNORECASE,
)
EXPECTED = {
    "read_no_restart": -4,
    "read_restart": 2,
    "readv_no_restart": -4,
    "readv_restart": 2,
    "preadv2_current_no_restart": -4,
    "preadv2_current_restart": 2,
    "writev_no_restart": -4,
    "writev_restart": 2,
    "pwritev2_current_no_restart": -4,
    "pwritev2_current_restart": 2,
    "read_short": 3,
    "readv_short": 3,
    "preadv2_current_short": 3,
    "writev_short": 4096,
    "pwritev2_current_short": 4096,
    "read_pipe_zero": 0,
    "write_pipe_zero": 0,
    "pread_pipe_zero": -29,
    "pwrite_pipe_zero": -29,
    "preadv_pipe_zero": -29,
    "pwritev_pipe_zero": -29,
    "preadv2_current_pipe_zero": 0,
    "pwritev2_current_pipe_zero": 0,
    "ppoll_timeout": 0,
    "ppoll_ready": 1,
    "ppoll_eintr": -4,
    "pselect6_timeout": 0,
    "pselect6_ready": 1,
    "pselect6_eintr": -4,
    "getrusage_self": 0,
    "getrusage_thread": 0,
    "getrusage_children": 0,
    "sigaltstack_delivery": 0,
    "shared_anon": 0,
}
DISK_BUILD = """set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC
mkdir -p root/sbin root/dev root/proc root/run root/sys root/tmp
cat > root/sbin/init
chmod 755 root/sbin/init
truncate -s 16M root.img
mke2fs -q -F -t ext4 -b 4096 -I 256 -N 256 -m 0 -U "$1" \\
  -E "hash_seed=$1,root_owner=0:0,nodiscard,lazy_itable_init=0" -O "$2" -d root root.img
cat root.img
"""


class ObservationError(ValueError):
    """A boot or its retained evidence did not meet the observation contract."""


class ProbeFailure(ObservationError):
    """The probe reported a failed assertion and then powered down cleanly."""


@dataclass(frozen=True)
class Suite:
    description: str
    source: Path
    schema: str
    prefix: bytes
    cases: dict[str, int]
    initramfs_keruba: dict[str, int] = field(default_factory=dict)


BLOCKING = Suite(__doc__, HERE / "probe.c", SCHEMA, PREFIX, EXPECTED, {"shared_anon": -95})


def parse_serial(raw, guest, *, suite=BLOCKING):
    if len(raw) > SERIAL_LIMIT:
        raise ObservationError("serial capture exceeds the observation limit")
    if DIAGNOSTIC.search(raw):
        raise ObservationError("kernel diagnostic in serial capture")
    lines = [line.removesuffix(b"\r") for line in raw.split(b"\n")]
    if not raw.endswith(b"\n"):
        raise ObservationError("incomplete terminal serial line")
    while lines and not lines[-1]:
        lines.pop()
    terminal = [i for i, line in enumerate(lines) if SHUTDOWN[guest].fullmatch(line)]
    if terminal != [len(lines) - 1]:
        raise ObservationError("missing, duplicate or nonterminal powerdown")
    begin = suite.prefix + b"BEGIN"
    end = suite.prefix + b"END"
    protocol = [i for i, line in enumerate(lines) if line.startswith(suite.prefix)]
    if (len(protocol) < 2 or lines[protocol[0]] != begin
            or protocol != list(range(protocol[0], protocol[-1] + 1))
            or lines.count(begin) != 1):
        raise ObservationError("missing or noncontiguous probe protocol")
    last = lines[protocol[-1]]
    prefix = re.escape(suite.prefix)
    failure = re.fullmatch(prefix + FAIL_PATTERN, last)
    if last != end and not failure:
        raise ObservationError("probe did not report completion")
    records = {}
    frame = re.compile(prefix + CASE_PATTERN)
    for line in lines[protocol[0] + 1:protocol[-1]]:
        match = frame.fullmatch(line)
        if match is None:
            raise ObservationError(f"invalid probe record {line[:160]!r}")
        case = match[1].decode("ascii")
        value = int(match[2])
        if case in records or not -(1 << 63) <= value < (1 << 63):
            raise ObservationError(f"duplicate case or invalid result for {case}")
        records[case] = value
    ids = list(suite.cases)
    if failure and list(records) == ids[:len(records)] and len(records) < len(ids):
        case = failure[1].decode("ascii")
        raise ProbeFailure(f"guest assertion in {case} at {suite.source.name}:{failure[2].decode('ascii')}")
    if failure or list(records) != ids:
        raise ObservationError("missing, reordered or unexpected probe cases")
    return records


def expected(guest, profile, *, suite=BLOCKING):
    if guest == "keruba" and profile == "initramfs":
        return {**suite.cases, **suite.initramfs_keruba}
    return suite.cases


def differences(required, observed):
    return {case: {"expected": value, "observed": observed[case]}
            for case, value in required.items() if observed[case] != value}


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


def fresh(path):
    path = path.expanduser().resolve()
    path.mkdir(parents=True)
    return path


def executable(path):
    found = shutil.which(str(Path(path).expanduser()))
    if found is None:
        raise FileNotFoundError(f"could not find executable {path}")
    return str(Path(found).resolve())


def arm_tools():
    return runpy.run_path(str(ROOT / "compat/run-busybox-reference.py"))


def x86_tools():
    return runpy.run_path(str(ROOT / "scripts/linux_x86.py"))


def version(command, *options):
    return subprocess.check_output([command, *options, "--version"], text=True).splitlines()[0]


def build(args, *, suite=BLOCKING):
    directory = fresh(args.out)
    arm = arm_tools()
    x86 = args.arch == "x86_64"
    tool = runpy.run_path(str(ROOT / "compat/x86_64/smoke/build.py"))
    clang = executable(args.clang)
    linker = executable(args.linker or tool["default_lld"]())
    flavor = ["-flavor", "gnu"] if Path(linker).name in {"lld", "rust-lld"} else []
    flags = tool["LINK"] if x86 else arm["LINK"][2:]
    compile_flags = tool["COMPILE"] if x86 else arm["COMPILE"]
    smoke = ROOT / ("compat/x86_64/smoke" if x86 else "compat/smoke")
    sources = (smoke / "guest-start.S", suite.source)
    objects = [directory / (source.stem + ".o") for source in sources]
    for source, obj in zip(sources, objects):
        subprocess.run([clang, *compile_flags, "-c", source, "-o", obj], check=True)
    binary = directory / "init"
    subprocess.run([linker, *flavor, *flags, *objects, "-o", binary], check=True)
    if args.profile == "initramfs":
        payload = directory / "initramfs.cpio"
        init = arm["Entry"]("init", stat.S_IFREG | 0o755, binary.read_bytes())
        payload.write_bytes(arm["pack_newc"]([init]))
    else:
        fixture = runpy.run_path(str(ROOT / "compat/ext4/fixture.py"))
        payload = directory / "root.img"
        native = fixture["use_native"](x86)
        command = fixture["tools"](DISK_BUILD, fixture["UUID"], fixture["FEATURES"], native=native)
        with binary.open("rb") as source, payload.open("xb") as target:
            subprocess.run(command, stdin=source, stdout=target, timeout=120, check=True)
        (directory / "e2fsck.log").write_text(fixture["check"](payload, x86=x86), encoding="utf-8")
    write_json(directory / "build.json", {
        "arch": args.arch, "profile": args.profile, "payload": payload.name,
        "payload_sha256": digest(payload), "init_sha256": digest(binary),
        "sources": {str(source.relative_to(ROOT)): digest(source) for source in sources},
        "clang": version(clang), "linker": version(linker, *flavor),
    })
    print(payload)
    return 0


def command(qemu, kernel, payload, arch, profile, cpus, accel):
    server = profile == "server"
    if arch == "x86_64":
        x86 = x86_tools()
        return x86["qemu_command"](
            qemu, kernel, None if server else payload, cpus=cpus,
            accel=accel or x86["DEFAULT_ACCEL"], network=server,
            disk=payload if server else None, readonly=server, root=server,
        )
    if accel is not None:
        raise ValueError("--accel is supported by the x86-64 launcher")
    if not server:
        return arm_tools()["qemu_command"](qemu, kernel, payload, cpus=cpus)
    disk = runpy.run_path(str(ROOT / "scripts/linux_disk.py"))
    argv = disk["qemu_command"](qemu, kernel, "", payload, cpus=cpus, readonly=True, root=True)
    nic = argv.index("-nic")
    argv[nic:nic + 2] = [
        "-netdev", "user,id=net0,restrict=on,ipv6=off",
        "-device", "virtio-net-device,netdev=net0,mac=52:54:00:12:34:56",
        "-object", "rng-random,filename=/dev/urandom,id=rng0",
        "-device", "virtio-rng-device,rng=rng0",
    ]
    return argv


def boot(directory, argv, guest, timeout, *, suite=BLOCKING):
    directory.mkdir()
    serial, stderr = directory / "serial.log", directory / "qemu-stderr.log"
    observed = {"guest": guest, "command": argv}
    try:
        with serial.open("xb") as out, stderr.open("xb") as err:
            completed = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=out, stderr=err,
                                       cwd=directory, timeout=timeout, env=arm_tools()["ENV"])
        observed["qemu_status"] = completed.returncode
        if completed.returncode != 0:
            raise ObservationError(f"QEMU exited with status {completed.returncode}")
        if stderr.stat().st_size:
            raise ObservationError("QEMU wrote to stderr")
        if serial.stat().st_size > SERIAL_LIMIT:
            raise ObservationError("serial capture exceeds the observation limit")
        observed["cases"] = parse_serial(serial.read_bytes(), guest, suite=suite)
    except subprocess.TimeoutExpired:
        observed["error"] = f"QEMU exceeded the {timeout:g} second deadline"
    except ProbeFailure as error:
        observed["probe_failure"] = str(error)
    except (OSError, ObservationError) as error:
        observed["error"] = str(error)
    finally:
        observed["logs"] = {path.name: digest(path) for path in (serial, stderr) if path.is_file()}
        write_json(directory / "result.json", observed)
    return observed


def run(args, *, suite=BLOCKING):
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        raise ValueError("--timeout must be positive and finite")
    x86 = args.arch == "x86_64"
    oracle = Path.home() / "keruba-oracle"
    linux_default = oracle / ("x86_64/guestbin/bzImage" if x86 else "6.12.121/out/Image")
    linux = (args.linux or linux_default).expanduser().resolve(strict=True)
    reference_sha = x86_tools()["LINUX_SHA"] if x86 else arm_tools()["LINUX_IMAGE_SHA"]
    if digest(linux) != reference_sha:
        raise ObservationError(f"Linux reference SHA-256 mismatch: {linux}")
    keruba = args.keruba.expanduser().resolve(strict=True)
    payload = args.payload.expanduser().resolve(strict=True)
    qemu = executable(args.qemu or f"qemu-system-{args.arch}")
    directory = fresh(args.out)
    manifest = {
        "schema": suite.schema, "arch": args.arch, "profile": args.profile, "cpus": args.cpus,
        "timeout_seconds": args.timeout, "boots_per_kernel": args.boots,
        "qemu": {"path": qemu, "sha256": digest(Path(qemu)), "version": version(qemu)},
        "runner_sha256": digest(Path(__file__)), "boots": [], "result": "incomplete",
        "inputs": {name: {"path": str(path), "sha256": digest(path)}
                   for name, path in (("linux", linux), ("keruba", keruba), ("payload", payload))},
    }
    output = directory / "manifest.json"
    write_json(output, manifest)
    for guest, kernel in (("linux", linux), ("keruba", keruba)):
        argv = command(qemu, kernel, payload, args.arch, args.profile, args.cpus, args.accel)
        for index in range(1, args.boots + 1):
            name = f"{guest}-{index}"
            captured = boot(directory / name, argv, guest, args.timeout, suite=suite)
            captured["name"] = name
            if "cases" in captured:
                required = expected(guest, args.profile, suite=suite)
                captured["differences"] = differences(required, captured["cases"])
            manifest["boots"].append(captured)
            write_json(output, manifest)
    changed = [name for name, identity in manifest["inputs"].items()
               if digest(Path(identity["path"])) != identity["sha256"]]
    result = classify(manifest["boots"], changed)
    manifest["result"] = result
    if changed:
        manifest["changed_inputs"] = changed
    write_json(output, manifest)
    for capture in manifest["boots"]:
        error = capture.get("error") or capture.get("probe_failure")
        if error:
            print(f"{capture['name']}: {error}", file=sys.stderr)
        for case, diff in capture.get("differences", {}).items():
            print(f"{capture['name']} {case}: {diff['observed']} (expected {diff['expected']})", file=sys.stderr)
    print(f"{result}: {output}")
    return {"pass": 0, "mismatch": 1, "reference-error": 2, "observation-error": 2}[result]


def classify(boots, changed):
    if changed:
        return "observation-error"
    for boot_info in boots:
        if boot_info["guest"] == "linux" and ("error" in boot_info or "probe_failure" in boot_info
                                              or boot_info.get("differences")):
            return "reference-error"
    if any("error" in boot_info for boot_info in boots):
        return "observation-error"
    if any("probe_failure" in boot_info or boot_info["differences"] for boot_info in boots):
        return "mismatch"
    return "pass"


def main(argv=None, *, suite=BLOCKING):
    cli = argparse.ArgumentParser(description=suite.description)
    tasks = cli.add_subparsers(required=True)
    compiler = tasks.add_parser("build", help="build an archive or a read-only-testable ext4 root")
    compare = tasks.add_parser("run", help="run the same fixture on reference Linux and Keruba")
    for parser in (compiler, compare):
        parser.add_argument("--arch", choices=ARCHES, required=True)
        parser.add_argument("--profile", choices=PROFILES, required=True)
        parser.add_argument("--out", type=Path, required=True, help="fresh output directory")
    compiler.add_argument("--clang", default="clang")
    compiler.add_argument("--linker", "--ld")
    compiler.set_defaults(action=build)
    compare.add_argument("--payload", type=Path, required=True)
    compare.add_argument("--keruba", type=Path, required=True, help="prebuilt kernel for this profile")
    compare.add_argument("--linux", type=Path, help="pinned reference image path")
    compare.add_argument("--qemu")
    compare.add_argument("--accel", choices=("kvm", "tcg"), help="x86-64 accelerator")
    compare.add_argument("--cpus", type=int, choices=range(1, 5), default=1)
    compare.add_argument("--boots", type=int, choices=(1, 2), default=2, help="fresh boots per kernel")
    compare.add_argument("--timeout", type=float, default=60, help="seconds per fresh boot")
    compare.set_defaults(action=run)
    args = cli.parse_args(argv)
    try:
        return args.action(args, suite=suite)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        cli.exit(2, f"{suite.source.parent.name} check: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
