#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a bounded Server fixture and measure pipe and timer latency on a fresh pair."""

import argparse
from contextlib import nullcontext
import hashlib
import json
import math
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PAIRED = runpy.run_path(str(HERE.parent / "blocking/check.py"))
FIXTURE = runpy.run_path(str(HERE.parent / "ext4/fixture.py"))
SCHEMA = "keruba-server-latency/1"
INDEPENDENT_SCHEMA = "keruba-server-latency/3"
PREFIX = b"LATENCY v1 "
INDEPENDENT_PREFIX = b"LATENCY v3 "
NUMBER = re.compile(rb"0|[1-9][0-9]{0,19}")
EPOCHS = 8
SAMPLES = 16
TIMER_NS = 2_000_000
PAGE = 4096
MIB = 1024 * 1024
DISK_SIZE = 64 * MIB
SERIAL_LIMIT = 1 << 20
# Each workload declares completed operations and written bytes per epoch.
WORK = {"baseline": (0, 0), "fsync": (1, 2 * MIB), "fork_exec": (4, 0), "shared": (1, MIB)}
DATA_FILES = {"fsync.bin": (17, 2 * MIB), "shared.bin": (29, MIB)}
MAKE_DISK = r"""set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC
mkdir -p root/sbin root/dev root/proc root/run root/sys root/tmp
cat > root/sbin/init
chmod 755 root/sbin/init
truncate -s "$1" root.img
mke2fs -q -F -t ext4 -b 4096 -I 256 -N 512 -m 0 -U "$2" \
  -E "hash_seed=$2,root_owner=0:0,nodiscard,lazy_itable_init=0,lazy_journal_init=0" -O "$3" -d root root.img
cat root.img
"""
READ_FILES = """set -eu
cat > root.img
debugfs -R 'dump /latency-fsync fsync.bin' root.img >&2
debugfs -R 'dump /latency-shared shared.bin' root.img >&2
tar -cf - fsync.bin shared.bin
"""


class ObservationError(ValueError):
    """The observation is incomplete or violated the fixture contract."""


def require(condition, detail):
    if not condition:
        raise ObservationError(detail)


class Frames:
    def __init__(self, raw, guest):
        require(len(raw) <= SERIAL_LIMIT and raw.endswith(b"\n"), "truncated or oversized serial capture")
        require(not PAIRED["DIAGNOSTIC"].search(raw), "kernel diagnostic in serial capture")
        lines = [line.removesuffix(b"\r") for line in raw.split(b"\n")]
        while lines and not lines[-1]:
            lines.pop()
        shutdown = [n for n, line in enumerate(lines) if PAIRED["SHUTDOWN"][guest].fullmatch(line)]
        require(shutdown == [len(lines) - 1], "missing, duplicate or nonterminal powerdown")
        markers = [n for n, line in enumerate(lines) if line.startswith((PREFIX, INDEPENDENT_PREFIX))]
        require(markers and markers == list(range(markers[0], markers[-1] + 1)), "missing or noncontiguous report")
        self.independent = lines[markers[0]].startswith(INDEPENDENT_PREFIX)
        prefix = INDEPENDENT_PREFIX if self.independent else PREFIX
        require(all(lines[n].startswith(prefix) for n in markers), "mixed latency report versions")
        reports = [lines[n][len(prefix):] for n in markers]
        for record in reports:
            if record.startswith(b"FAIL "):
                raise ObservationError(f"guest assertion: {record[:160].decode('ascii', errors='replace')}")
        self.records = iter(reports)

    def read(self, label, fields=0):
        record = next(self.records, None)
        require(record is not None, f"missing {label}")
        words = record.split(b" ")
        prefix = label.encode("ascii").split(b" ")
        values = words[len(prefix):]
        require(words[:len(prefix)] == prefix and len(values) == fields, f"expected {label}, got {record[:120]!r}")
        require(all(NUMBER.fullmatch(word) for word in values), f"malformed integer in {label}")
        numbers = tuple(int(word) for word in values)
        require(all(value < (1 << 64) for value in numbers), f"integer overflow in {label}")
        return numbers

    def finish(self):
        require(next(self.records, None) is None, "extra records after END")


def summary(samples):
    """Nearest-rank percentiles in integer nanoseconds."""
    ordered = sorted(samples)
    require(ordered and ordered[0] >= 0, "empty or negative latency samples")
    return {"count": len(ordered), "p50_ns": ordered[(len(ordered) * 50 + 99) // 100 - 1],
            "p99_ns": ordered[(len(ordered) * 99 + 99) // 100 - 1], "max_ns": ordered[-1]}


def overlap(first, last, entered, finished):
    return max(first, entered) < min(last, finished)


def read_samples(frames, released, collected, prepared, epoch, previous):
    if frames.independent:
        requests = [frames.read("PIPE", 3) for _ in range(SAMPLES)]
        timers = [frames.read("TIMER", 6) for _ in range(SAMPLES)]
    else:
        requests, timers = [], []
        for _ in range(SAMPLES):
            sample, sent, echoed, armed, due, woke = frames.read("SAMPLE", 6)
            requests.append((sample, sent, echoed))
            timers.append((sample, armed, armed, due, woke, 1))
    pipe_cursor = released
    timer_cursor = max(previous, prepared)
    for i, (pipe_sample, timer_sample) in enumerate(zip(requests, timers)):
        pipe_id, sent, echoed = pipe_sample
        timer_id, scheduled, armed, due, woke, expirations = timer_sample
        expected = epoch * SAMPLES + i
        require(pipe_id == timer_id == expected and pipe_cursor <= sent <= echoed <= collected,
                f"bad pipe sample order for epoch {epoch}/{i}")
        require(timer_cursor <= scheduled <= armed <= woke <= collected
                and due == scheduled + TIMER_NS and woke >= due and expirations == 1,
                f"bad timer sample order, deadline or expiration count for epoch {epoch}/{i}")
        if frames.independent and i == 0:
            require(armed <= released, f"first timer was not armed before epoch {epoch} release")
        if frames.independent:
            pipe_cursor = echoed
        else:
            require(echoed <= scheduled, f"timer preceded the pipe reply for epoch {epoch}/{i}")
            pipe_cursor = woke
        timer_cursor = woke
        yield {"id": expected, "sent_ns": sent, "echoed_ns": echoed, "timer_scheduled_ns": scheduled,
               "timer_armed_ns": armed, "timer_due_ns": due, "timer_woke_ns": woke, "timer_expirations": expirations}


def parse_serial(raw, guest):
    frames = Frames(raw, guest)
    frames.read("BEGIN")
    phases = {}
    previous = 0
    for phase, declared in WORK.items():
        (ready,) = frames.read(f"PHASE {phase}", 1)
        require(ready == 0 if phase == "baseline" else ready >= previous and ready != 0,
                f"invalid readiness timestamp for {phase}")
        pipe, timer, epochs = [], [], []
        concurrent_pipe, concurrent_timer = [], []
        concurrent_armed_timers = 0
        concurrent_epochs = 0
        for epoch in range(EPOCHS):
            ident, prepared, released, entered, finished, collected, count, written = frames.read("EPOCH", 8)
            require(ident == epoch and max(previous, ready) <= released <= collected,
                    f"bad epoch order for {phase} {epoch}")
            require((count, written) == declared, f"incomplete work for {phase} {epoch}")
            if phase == "baseline":
                require(prepared == entered == finished == 0, "baseline must have no load interval")
            else:
                require(max(previous, ready) <= prepared <= released, f"missing preparation for {phase} {epoch}")
                require(released <= entered <= finished <= collected, f"work outside {phase} {epoch}")
            records = list(read_samples(frames, released, collected, prepared, epoch, previous))
            observed = False
            for record in records:
                pipe.append(record["echoed_ns"] - record["sent_ns"])
                timer.append(record["timer_woke_ns"] - record["timer_due_ns"])
                if overlap(record["sent_ns"], record["echoed_ns"], entered, finished):
                    concurrent_pipe.append(pipe[-1])
                    observed = True
                if overlap(record["timer_scheduled_ns"], record["timer_woke_ns"], entered, finished):
                    concurrent_timer.append(timer[-1])
                    observed = True
                if overlap(record["timer_armed_ns"], record["timer_woke_ns"], entered, finished):
                    concurrent_armed_timers += 1
            concurrent_epochs += observed
            epochs.append({"id": epoch, "prepared_ns": prepared, "released_ns": released, "work_entered_ns": entered,
                           "work_finished_ns": finished, "collected_ns": collected, "operations": count,
                           "bytes": written, "samples": records})
            previous = collected
        require(frames.read(f"DONE {phase}", 1) == (EPOCHS * SAMPLES,), f"wrong sample total for {phase}")
        require(phase == "baseline" or concurrent_epochs > 0, f"no measured overlap for {phase}")
        phases[phase] = {
            "timer_mode": "independent-timerfd" if frames.independent else "serial-nanosleep",
            "worker_ready_ns": ready,
            "pipe_roundtrip": summary(pipe), "timer_lateness": summary(timer),
            "overlap": {
                "epochs": concurrent_epochs, "pipe_intervals": len(concurrent_pipe), "timer_intervals": len(concurrent_timer),
                "armed_timer_intervals": concurrent_armed_timers,
                "pipe_roundtrip": summary(concurrent_pipe) if concurrent_pipe else None,
                "timer_lateness": summary(concurrent_timer) if concurrent_timer else None,
            },
            "operations": declared[0] * EPOCHS, "bytes": declared[1] * EPOCHS, "epochs": epochs,
        }
    completions = (len(WORK) * EPOCHS * SAMPLES,) * (2 if frames.independent else 1)
    require(frames.read("END", len(completions)) == completions, "wrong pipe or timer completion count")
    frames.finish()
    return phases


def verify_data(archive):
    """Check every byte dumped from the shut-down disk by read-only debugfs."""
    pattern = tuple(bytes((seed + 13 * i) & 255 for i in range(256)) * 16 for seed in range(256))
    data = {}
    with tarfile.open(fileobj=archive, mode="r:") as unpack:
        entries = unpack.getmembers()
        require([entry.name for entry in entries] == list(DATA_FILES), "wrong set of persisted data files")
        for entry in entries:
            tag, extent = DATA_FILES[entry.name]
            require(entry.isfile() and entry.size == extent * EPOCHS, f"wrong file size for {entry.name}")
            digest = hashlib.sha256()
            with unpack.extractfile(entry) as payload:
                for epoch in range(EPOCHS):
                    for page in range(extent // PAGE):
                        received = payload.read(PAGE)
                        identity = ((tag << 24) | (epoch << 16) | page).to_bytes(4, "little")
                        seed = (tag + 17 * epoch + 7 * page) & 255
                        require(received == identity + pattern[seed][4:], f"{entry.name}: wrong bytes at epoch {epoch}, page {page}")
                        digest.update(received)
            data[entry.name] = {"bytes": entry.size, "sha256": digest.hexdigest()}
    return data


def build(args):
    out = PAIRED["fresh"](args.out)
    x86 = args.arch == "x86_64"
    arm = PAIRED["arm_tools"]()
    x86_build = runpy.run_path(str(ROOT / "compat/x86_64/smoke/build.py"))
    clang = PAIRED["executable"](args.clang)
    linker = PAIRED["executable"](args.linker or x86_build["default_lld"]())
    flavor = ["-flavor", "gnu"] if Path(linker).name in {"lld", "rust-lld"} else []
    smoke = ROOT / ("compat/x86_64/smoke" if x86 else "compat/smoke")
    flags = x86_build["COMPILE"] if x86 else arm["COMPILE"]
    link = x86_build["LINK"] if x86 else arm["LINK"][2:]
    sources = (smoke / "guest-start.S", HERE / "probe.c")
    objects = [out / (path.stem + ".o") for path in sources]
    for source, obj in zip(sources, objects):
        subprocess.run([clang, *flags, "-c", source, "-o", obj], check=True)
    init = out / "init"
    subprocess.run([linker, *flavor, *link, *objects, "-o", init], check=True)
    disk = out / "root.img"
    native = FIXTURE["use_native"](x86)
    features = FIXTURE["NATIVE_MODERN"] + ",has_journal" if native else FIXTURE["JOURNAL_FEATURES"]
    mkfs = FIXTURE["tools"](MAKE_DISK, DISK_SIZE, FIXTURE["UUID"], features, native=native)
    with init.open("rb") as source, disk.open("xb") as target:
        subprocess.run(mkfs, stdin=source, stdout=target, check=True, timeout=120)
    (out / "e2fsck.log").write_text(FIXTURE["check"](disk, x86=x86), encoding="utf-8")
    PAIRED["write_json"](out / "build.json", {
        "arch": args.arch, "payload_sha256": PAIRED["digest"](disk), "init_sha256": PAIRED["digest"](init),
        "clang": PAIRED["version"](clang), "linker": PAIRED["version"](linker, *flavor),
        "sources": {str(source.relative_to(ROOT)): PAIRED["digest"](source) for source in sources},
    })
    print(disk)


def command(qemu, kernel, disk, arch, cpus, accel):
    argv = PAIRED["command"](qemu, kernel, disk, arch, "server", cpus, accel)
    disk_arg = argv.index("-blockdev") + 1
    # Keep the pinned Server devices and change both the backend and root to RW.
    block = json.loads(argv[disk_arg])
    block["read-only"] = block["file"]["read-only"] = False
    argv[disk_arg] = json.dumps(block)
    init = argv.index("-append") + 1
    argv[init] = argv[init].replace(" rootfstype=ext4 ro ", " rootfstype=ext4 rw ")
    return [*argv, "-rtc", "base=2025-01-01T00:00:00,clock=vm"]


def disk_check(directory, disk, x86):
    (directory / "e2fsck.log").write_text(FIXTURE["check"](disk, x86=x86), encoding="utf-8")
    tool = FIXTURE["tools"](READ_FILES, native=FIXTURE["use_native"](x86))
    with (directory / "debugfs.log").open("xb") as log, disk.open("rb") as source:
        with tempfile.TemporaryFile(dir=directory) as dump:
            subprocess.run(tool, stdin=source, stdout=dump, stderr=log, check=True, timeout=120)
            max_dump = EPOCHS * sum(extent for _, extent in DATA_FILES.values()) + 32768
            require(dump.tell() <= max_dump, "overlong offline file dump")
            dump.seek(0)
            return verify_data(dump)


def capture(directory, argv, guest, disk, timeout, x86, diagnostics=False):
    result = {"guest": guest, "command": argv}
    serial, stderr = directory / "serial.log", directory / "qemu-stderr.log"
    try:
        session = nullcontext(argv)
        if diagnostics:
            tools = runpy.run_path(str(ROOT / "scripts/linux_diagnostics.py"))
            session = tools["recording"](argv, directory)
        with session as cmd, serial.open("xb") as output, stderr.open("xb") as errors:
            completed = subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=output, stderr=errors,
                                       cwd=directory, timeout=timeout, env=PAIRED["arm_tools"]()["ENV"])
        result["qemu_status"] = completed.returncode
        require(completed.returncode == 0, f"QEMU exited with status {completed.returncode}")
        require(stderr.stat().st_size == 0, "QEMU wrote to stderr")
        require(serial.stat().st_size <= SERIAL_LIMIT, "serial capture exceeds the limit")
        result["phases"] = parse_serial(serial.read_bytes(), guest)
        result["persisted_data"] = disk_check(directory, disk, x86)
        if diagnostics:
            path = directory / "diagnostics.json"
            report = json.loads(path.read_bytes())
            counts = report["counters"]
            require(report["state"] == "powered-off" and counts["device_timeouts"] == 0
                    and not counts["writeback_errors"] and counts["outstanding"] == 0
                    and counts["issued"] == counts["collected"]
                    and not report["incomplete"], "inconsistent diagnostic counters")
            result["diagnostics"] = {key: report[key] for key in ("counters", "devices", "pools")}
            result["diagnostics"]["sha256"] = PAIRED["digest"](path)
    except subprocess.TimeoutExpired:
        result["error"] = "QEMU or offline tool exceeded its deadline"
    except (ValueError, OSError, RuntimeError, subprocess.SubprocessError, tarfile.TarError) as error:
        result["error"] = str(error)
    result["disk_sha256"] = PAIRED["digest"](disk)
    result["logs"] = {path.name: PAIRED["digest"](path) for path in directory.glob("*.log")}
    PAIRED["write_json"](directory / "result.json", result)
    return result


def compare(args):
    require(math.isfinite(args.timeout) and 0 < args.timeout <= 600, "--timeout must be in (0, 600]")
    x86 = args.arch == "x86_64"
    oracle = Path.home() / "keruba-oracle"
    default = oracle / ("x86_64/guestbin/bzImage" if x86 else "6.12.121/out/Image")
    linux = (args.linux or default).expanduser().resolve(strict=True)
    sha = PAIRED["digest"]
    reference = PAIRED["x86_tools"]()["LINUX_SHA"] if x86 else PAIRED["arm_tools"]()["LINUX_IMAGE_SHA"]
    require(sha(linux) == reference, f"Linux reference SHA-256 mismatch: {linux}")
    keruba = args.keruba.expanduser().resolve(strict=True)
    pristine = args.disk.expanduser().resolve(strict=True)
    require(pristine.stat().st_size == DISK_SIZE, "fixture disk must be 64 MiB")
    qemu = PAIRED["executable"](args.qemu or f"qemu-system-{args.arch}")
    out = PAIRED["fresh"](args.out)
    manifest = {
        "schema": SCHEMA, "arch": args.arch, "cpus": args.cpus, "timeout_seconds": args.timeout,
        "qemu": {"path": qemu, "sha256": sha(Path(qemu)), "version": PAIRED["version"](qemu)},
        "runner_sha256": sha(Path(__file__)), "boots": [], "result": "incomplete",
        "inputs": {name: {"path": str(path), "sha256": sha(path)}
                   for name, path in (("linux", linux), ("keruba", keruba), ("fixture", pristine))},
    }
    output = out / "manifest.json"
    publish = PAIRED["write_json"]
    publish(output, manifest)
    for guest, kernel in (("linux", linux), ("keruba", keruba)):
        boot = out / guest
        boot.mkdir()
        disk = boot / "root.img"
        shutil.copyfile(pristine, disk)
        require(sha(disk) == manifest["inputs"]["fixture"]["sha256"], "fixture changed during copy")
        argv = command(qemu, kernel, disk, args.arch, args.cpus, args.accel)
        result = capture(boot, argv, guest, disk, args.timeout, x86,
                         diagnostics=args.diagnostics and guest == "keruba")
        report = {name: value for name, value in result.items() if name != "phases"}
        if "phases" in result:
            report["phases"] = {phase: {k: v for k, v in detail.items() if k != "epochs"}
                                for phase, detail in result["phases"].items()}
            if result["phases"]["baseline"]["timer_mode"] == "independent-timerfd":
                manifest["schema"] = INDEPENDENT_SCHEMA
        manifest["boots"].append(report)
        publish(output, manifest)
    failures = [item for item in manifest["boots"] if "error" in item]
    changed = [name for name, value in manifest["inputs"].items() if sha(Path(value["path"])) != value["sha256"]]
    if changed:
        manifest["changed_inputs"] = changed
        failures.append({"guest": "pair", "error": "an original input changed during measurement"})
    modes = {item["phases"]["baseline"]["timer_mode"] for item in manifest["boots"] if "phases" in item}
    if len(modes) > 1:
        manifest["pair_error"] = "guests reported different timer protocols"
        failures.append({"guest": "pair", "error": manifest["pair_error"]})
    manifest["result"] = "reference-error" if any(item["guest"] == "linux" for item in failures) else (
        "observation-error" if failures else "pass")
    publish(output, manifest)
    if failures:
        for item in failures:
            print(f"{item['guest']}: {item['error']}", file=sys.stderr)
    else:
        for item in manifest["boots"]:
            for phase, detail in item["phases"].items():
                ipc, timer = detail["pipe_roundtrip"], detail["timer_lateness"]
                keys = ("p50_ns", "p99_ns", "max_ns")
                print(f"{item['guest']} {phase} pipe(ns) {' '.join(str(ipc[key]) for key in keys)} "
                      f"timer(ns) {' '.join(str(timer[key]) for key in keys)}")
    print(f"{manifest['result']}: {output}")
    return 2 if failures else 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(required=True)
    constructor = sub.add_parser("build", help="create a pristine journaled ext4 disk")
    runner = sub.add_parser("run", help="measure one fresh boot per kernel at the requested CPU count")
    for cli in (constructor, runner):
        cli.add_argument("--arch", choices=PAIRED["ARCHES"], required=True)
        cli.add_argument("--out", type=Path, required=True, help="fresh output directory")
    constructor.add_argument("--clang", default="clang")
    constructor.add_argument("--linker", "--ld")
    constructor.set_defaults(action=build)
    runner.add_argument("--disk", type=Path, required=True, help="pristine root.img from build")
    runner.add_argument("--keruba", type=Path, required=True, help="prebuilt network-enabled Server kernel")
    runner.add_argument("--linux", type=Path, help="path to the pinned Linux reference")
    runner.add_argument("--qemu")
    runner.add_argument("--diagnostics", action="store_true",
                        help="record counters for a --diagnostics Keruba kernel only")
    runner.add_argument("--accel", choices=("kvm", "tcg"), help="x86-64 accelerator")
    runner.add_argument("--cpus", default=4, type=int, choices=(1, 4))
    runner.add_argument("--timeout", default=240, type=float, help="host deadline in seconds per fresh guest")
    runner.set_defaults(action=compare)
    args = parser.parse_args(argv)
    try:
        return args.action(args)
    except (ValueError, OSError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(2, f"latency check: {error}\n")


if __name__ == "__main__":
    sys.exit(main())
