#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the shared M4 initramfs and run the pinned Linux AArch64 reference."""

import argparse
from dataclasses import dataclass
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import time

COMPAT = Path(__file__).resolve().parent
SOURCES = COMPAT / "m4"
FROZEN_FIXTURE = COMPAT.parent / "kernel/m3-fixture-probe/fixture/fixture"
FROZEN_FIXTURE_SHA = "cd0543b5fcd847bbcb43e55d06c679898c3003b40b05d7680f28418ca677ca34"
LINUX_VERSION = "6.12.121"
LINUX_COMMIT = "9d1a0a88d90ae4f45ec1a123b0a20ffd35ae54e4"
LINUX_CONFIG_SHA = "5829d0ac95989bfdd7850b9d77cabc2f80e23b0ec710bc8f19a7c6f910c32c85"
LINUX_IMAGE_SHA = "3f7de53d70a08dd6c0e82df9662562bb6165f6d6edb6612dbdbdba9f1ac48096"
QEMU_VERSION = "11.1.4"
BUSYBOX_VERSION = "1.37.0"
BUSYBOX_SOURCE_SHA = "3311dff32e746499f4df0d5df04d7eb396382d7e108bb9250e7b519b837043a4"
BUSYBOX_SHA = "825568c0ad3370d917553f5979e24086cefaf1db43fa8af362433cd10188bbf5"
BUSYBOX_CONFIG_SHA = "010fd8684baa74f5d917ab21070208c956346f12c6210c26996a3027236f9ea3"
MACHINE = (
    "virt-10.0,gic-version=3,msi=off,iommu=none,virtualization=off,secure=off,"
    "acpi=off,dtb-randomness=off,virtio-mmio-transports=0"
)
CMDLINE = "console=ttyAMA0,115200n8 rdinit=/init panic=1"
ENV = {"LC_ALL": "C", "TZ": "UTC", "PATH": os.defpath}
PREFIX = b"KERUBA-M4 v1 "
ARCHIVE_MTIME = 1700000000
STREAM_LIMIT = 65536
SERIAL_LIMIT = 1 << 20
OUTPUT_TIMEOUT = 30
INTERRUPT_PAUSE_NS = 100_000_000
PROMPT = b"keruba$ "
EMPTY = b""
INITIAL_ARCHIVE_SHA = "1d1e031995c81f99719a9f7ca487d35892ed90049b076bcb9875521c9bb97bfb"

UPSTREAM = {
    "upstream-pipefail": ("ash-misc/pipefail", b"".join((
        b"Default:\ntrue | true:\n0\n1\ntrue | false:\n1\n0\nfalse | true:\n0\n1\n",
        b"exit 2 | exit 3 | exit 4:\n4\n0\n",
        b"Pipefail on:\ntrue | true:\n0\n1\ntrue | false:\n1\n0\nfalse | true:\n1\n0\n",
        b"exit 2 | exit 3 | exit 4:\n4\n0\n",
        b"Pipefail off:\ntrue | true:\n0\n1\ntrue | false:\n1\n0\nfalse | true:\n0\n1\n",
        b"exit 2 | exit 3 | exit 4:\n4\n0\nDone\n",
    ))),
    "upstream-if-status": ("ash-misc/if_false_exitcode", b"Ok:0\n"),
    "upstream-background-pipe": (
        "ash-redir/redir5",
        b"Backgrounded pipes shall have their stdin redirected to /dev/null\nZero:0\nZero:0\nDone\n",
    ),
}
SEEDS = (17, 93, 513)


def generate_script(seed):
    script = ["set -eu"]
    stdout = bytearray()
    for choice in sha256(f"keruba-m4-script/1:{seed}".encode("ascii")).digest()[:5]:
        number = str(choice)
        if choice % 3 == 0:
            script.extend([f"set -- 'two {number}'", '/bin/busybox echo "$1"'])
            stdout.extend(f"two {number}\n".encode("ascii"))
        elif choice % 3 == 1:
            script.append(f"if /bin/busybox true; then printf '%s\\n' 'yes {number}'; fi")
            stdout.extend(f"yes {number}\n".encode("ascii"))
        else:
            script.append(f"printf '%s\\n' '{number}' | /bin/busybox tr 0-9 a-j")
            stdout.extend((number.translate(str.maketrans("0123456789", "abcdefghij")) + "\n").encode("ascii"))
    return ("\n".join(script) + "\n").encode("ascii"), bytes(stdout)


# Tuple elements are stdout, stderr, and the actual child exit/signal status.
EXPECTED = {
    "busybox-true": (EMPTY, EMPTY, ("exit", 0)),
    "busybox-false": (EMPTY, EMPTY, ("exit", 1)),
    "busybox-echo": (b"Keruba BusyBox\n", EMPTY, ("exit", 0)),
    "m3-static-entry": (EMPTY, EMPTY, ("exit", 0)),
    "m3-write-exit": (b"KERUBA M3\x00\n", EMPTY, ("exit", 42)),
    "m3-bad-fd": (EMPTY, EMPTY, ("exit", 0)),
    "m3-bad-range": (EMPTY, EMPTY, ("exit", 0)),
    "m3-unknown-number": (EMPTY, EMPTY, ("exit", 0)),
    "m3-deferred-call": (EMPTY, EMPTY, ("exit", 0)),
    "busybox-files": (b"A\x00B\nsub/payload\n", EMPTY, ("exit", 0)),
    "busybox-missing": (
        EMPTY, b"cat: can't open '/tmp/m4/missing': No such file or directory\n", ("exit", 1),
    ),
    "busybox-pipeline": (b"50000\n", EMPTY, ("exit", 0)),
    "busybox-descriptors": (b"inherited\n", b"child stderr\n", ("exit", 0)),
    "busybox-shebang": (b"two words\n", EMPTY, ("exit", 0)),
    "busybox-signal": (EMPTY, EMPTY, ("signal", 15, "no-core")),
    **{name: (output, EMPTY, ("exit", 0)) for name, (_, output) in UPSTREAM.items()},
    **{f"generated-{seed}": (generate_script(seed)[1], EMPTY, ("exit", 0)) for seed in SEEDS},
}
INITIAL_CASE_IDS = tuple(EXPECTED)[:9]
EFFECTS = {
    "busybox-files": {
        "/tmp/m4": (stat.S_IFDIR | 0o755, EMPTY),
        "/tmp/m4/sub": (stat.S_IFDIR | 0o755, EMPTY),
        "/tmp/m4/sub/payload": (stat.S_IFREG | 0o640, b"A\x00B\n"),
        "/tmp/m4/link": (stat.S_IFLNK | 0o777, b"sub/payload"),
        "/tmp/m4/missing": None,
    },
    "busybox-descriptors": {
        "/tmp/m4-fd": (stat.S_IFREG | 0o644, b"inherited\n"),
    },
}


class RunError(Exception):
    """An invalid input, broken observation, or behavioral mismatch."""


def digest(path):
    with Path(path).open("rb") as handle:
        hasher = sha256()
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            hasher.update(chunk)
        return hasher.hexdigest()


def require_digest(path, expected):
    actual = digest(path)
    if actual != expected:
        raise RunError(f"{path} sha256 {actual}, expected {expected}")
    return actual


def record_json(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n", encoding="utf-8")


@dataclass(frozen=True)
class Entry:
    name: str
    mode: int
    data: bytes = b""
    major: int = 0
    minor: int = 0
    uid: int = 0
    gid: int = 0


def pad(buffer, alignment):
    buffer.extend(bytes(-len(buffer) % alignment))


def pack_newc(entries):
    archive = bytearray()
    for inode, entry in enumerate([*entries, Entry("TRAILER!!!", 0)], start=1):
        name = entry.name.encode("ascii") + b"\0"
        nlink = 2 if stat.S_ISDIR(entry.mode) else 1
        fields = (
            inode, entry.mode, entry.uid, entry.gid, nlink, ARCHIVE_MTIME, len(entry.data),
            0, 0, entry.major, entry.minor, len(name), 0,
        )
        archive.extend(b"070701" + "".join(f"{field:08x}" for field in fields).encode("ascii"))
        archive.extend(name)
        pad(archive, 4)
        archive.extend(entry.data)
        pad(archive, 4)
    pad(archive, 512)
    return bytes(archive)


def elf_inventory(path):
    elf = path.read_bytes()
    if len(elf) < 64 or elf[:7] != b"\x7fELF\x02\x01\x01":
        raise RunError(f"{path} is not a little-endian ELF64")
    _, kind, machine, _, entry, offset, _, _, _, ph_size, count, *_ = (
        struct.unpack_from("<16sHHIQQQIHHHHHH", elf)
    )
    if kind != 2 or machine != 183 or ph_size != 56 or offset + ph_size * count > len(elf):
        raise RunError(f"{path} is not an AArch64 ET_EXEC with complete ELF64 program headers")
    headers = []
    for index in range(count):
        kind, flags, start, address, _, file_size, memory_size, align = (
            struct.unpack_from("<IIQQQQQQ", elf, offset + index * ph_size)
        )
        if kind in (2, 3):
            raise RunError(f"{path} has a PT_DYNAMIC or PT_INTERP header")
        if start + file_size > len(elf):
            raise RunError(f"{path} program header {index} exceeds its file")
        headers.append({
            "type": kind, "flags": flags, "offset": start, "vaddr": address,
            "filesz": file_size, "memsz": memory_size, "align": align,
        })
    return {"sha256": sha256(elf).hexdigest(), "bytes": len(elf), "entry": entry, "headers": headers}


def scripts(source):
    prefix = f"busybox-{BUSYBOX_VERSION}/shell/ash_test/"
    result = [
        Entry(f"cases/{path.name}", stat.S_IFREG | 0o755, path.read_bytes())
        for path in sorted((SOURCES / "cases").glob("*.sh"))
    ]
    with tarfile.open(source, "r:bz2") as bundle:
        for name, (path, expected) in UPSTREAM.items():
            if bundle.extractfile(prefix + path + ".right").read() != expected:
                raise RunError(f"{name} expected output differs from upstream fixture")
            data = bundle.extractfile(prefix + path + ".tests").read()
            result.append(Entry(f"cases/{name}.sh", stat.S_IFREG | 0o755, data))
    for seed in SEEDS:
        result.append(Entry(f"cases/generated-{seed}.sh", stat.S_IFREG | 0o755, generate_script(seed)[0]))
    return result


LINK = [
    "-flavor", "gnu", "-static", "--build-id=none", "-z", "noexecstack",
    "-z", "separate-code", "-z", "max-page-size=4096",
]
COMPILE = [
    "--target=aarch64-linux-gnu", "-march=armv8-a", "-Os", "-ffreestanding",
    "-fno-builtin", "-fno-stack-protector", "-fno-unwind-tables",
    "-fno-asynchronous-unwind-tables", "-fno-pic", "-fno-pie",
    "-Wall", "-Wextra", "-Werror",
]


def build(args):
    busybox = args.busybox.resolve()
    require_digest(busybox, BUSYBOX_SHA)
    require_digest(args.busybox_config, BUSYBOX_CONFIG_SHA)
    require_digest(args.busybox_source, BUSYBOX_SOURCE_SHA)
    require_digest(FROZEN_FIXTURE, FROZEN_FIXTURE_SHA)
    out = args.out.resolve()
    out.mkdir()
    clang = tool(args.clang)
    linker = tool(args.linker)
    commands = [
        [clang, *COMPILE, "-c", str(SOURCES / f"{name}.{suffix}"), "-o", f"{name}.o"]
        for name, suffix in (("collector", "c"), ("start", "S"), ("abi-probe", "S"))
    ] + [
        [linker, *LINK, "start.o", "collector.o", "-o", "init"],
        [linker, *LINK, "abi-probe.o", "-o", "abi-probe"],
    ]
    with (out / "build.log").open("wb") as log:
        for command in commands:
            log.write((shlex.join(command) + "\n").encode("utf-8"))
            log.flush()
            subprocess.run(command, check=True, cwd=out, env=ENV, stdout=log, stderr=log)
    binaries = {
        "init": out / "init",
        "bin/busybox": busybox,
        "m3/abi-probe": out / "abi-probe",
        "m3/fixture": FROZEN_FIXTURE,
    }
    inventories = {name: elf_inventory(path) for name, path in binaries.items()}
    entries = [
        Entry("bin", stat.S_IFDIR | 0o755),
        Entry("cases", stat.S_IFDIR | 0o755),
        Entry("dev", stat.S_IFDIR | 0o755),
        Entry("m3", stat.S_IFDIR | 0o755),
        Entry("tmp", stat.S_IFDIR | 0o1777),
        Entry("bin/sh", stat.S_IFLNK | 0o777, b"busybox"),
        Entry("bin/cat", stat.S_IFLNK | 0o777, b"busybox"),
        Entry("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        Entry("dev/null", stat.S_IFCHR | 0o666, major=1, minor=3),
        Entry("dev/tty", stat.S_IFCHR | 0o666, major=5, minor=0),
        Entry("dev/ttyAMA0", stat.S_IFCHR | 0o600, major=204, minor=64),
    ]
    entries.extend(Entry(name, stat.S_IFREG | 0o755, path.read_bytes()) for name, path in binaries.items())
    case_scripts = scripts(args.busybox_source)
    entries.extend(case_scripts)
    archive = out / "initramfs.cpio"
    archive.write_bytes(pack_newc(entries))
    manifest = {
        "schema": "keruba-m4-archive/1",
        "archive": {"bytes": archive.stat().st_size, "sha256": digest(archive)},
        "busybox": {
            "version": BUSYBOX_VERSION, "config_sha256": BUSYBOX_CONFIG_SHA,
            "source_sha256": BUSYBOX_SOURCE_SHA,
        },
        "binaries": inventories,
        "sources": {
            str(path.relative_to(COMPAT)): digest(path)
            for path in sorted(SOURCES.rglob("*")) if path.is_file()
        },
        "scripts": {script.name: sha256(script.data).hexdigest() for script in case_scripts},
        "seeds": SEEDS,
        "expected_observation": expected_observation(),
        "toolchain": {
            "clang": tool_record(clang, ["--version"]),
            "linker": tool_record(linker, ["-flavor", "gnu", "--version"]),
        },
        "build_argv": commands,
    }
    record_json(out / "archive.json", manifest)
    print(f"{archive} {manifest['archive']['sha256']}")


def tool(program):
    path = shutil.which(program)
    if path is None:
        raise RunError(f"missing executable: {program}")
    return str(Path(path).resolve())


def tool_record(executable, args):
    version = subprocess.check_output([executable, *args], env=ENV, text=True).splitlines()[0]
    return {"path": executable, "version": version, "sha256": digest(executable)}


class ObservationError(RunError):
    """The observation is missing, incomplete or inconsistent."""


class ObservationTimeout(ObservationError):
    """A guest exceeded the host deadline."""


STREAMS = ("stdout", "stderr")
INTERACTIVE_START = PREFIX + b"interactive"
INTERACTIVE_END = PREFIX + b"interactive-end"
# In the original loop, ash could print a newline and switch off ECHO
# before Linux finished echoing VINTR. Keep that exact protocol for old
# archives. The live trap waits for input before restoring the default
# handler and re-raising SIGINT in the foreground shell.
LOOP_DRIVE = (
    (PROMPT, b"printf 'HELLO\\n'\n"),
    (PROMPT, b"printf 'READY\\n'; while :; do :; done\n"),
    (b"\r\nREADY\r\n", b"\x03"),
    (PROMPT, b"printf 'ALIVE\\n'; /bin/busybox false; echo $?\n"),
    (PROMPT, b"exit 7\n"),
)
LEGACY_INTERACTIVE_EXPECTED = b"".join((
    PROMPT + LOOP_DRIVE[0][1] + b"HELLO\n",
    PROMPT + LOOP_DRIVE[1][1] + b"READY\n^C\n",
    PROMPT + LOOP_DRIVE[3][1] + b"ALIVE\n1\n",
    PROMPT + LOOP_DRIVE[4][1] + b"\n",
))
LOOP_EXPECTED = LEGACY_INTERACTIVE_EXPECTED.replace(b"\n", b"\r\n")

ACK_FORMAT = "echo-ack-crlf-v1"
DRIVE = (
    (PROMPT, b"trap 'read reply; trap - INT; kill -INT $$' INT; printf 'HELLO\\n'\n"),
    LOOP_DRIVE[1],
    LOOP_DRIVE[2],
    (b"^C", b"seen\n"),
    (PROMPT, b"printf 'ALIVE %s %s\\n' \"$reply\" \"$?\"; /bin/busybox false; echo $?\n"),
    LOOP_DRIVE[4],
)
INTERACTIVE_EXPECTED = b"".join((
    PROMPT + DRIVE[0][1] + b"HELLO\n",
    PROMPT + DRIVE[1][1] + b"READY\n^Cseen\n\n",
    PROMPT + DRIVE[4][1] + b"ALIVE seen 130\n1\n",
    PROMPT + DRIVE[5][1] + b"\n",
)).replace(b"\n", b"\r\n")


def archive_drive(archive_format):
    if archive_format == ACK_FORMAT:
        return DRIVE
    if archive_format in ("raw-crlf", "legacy-lf-metadata-only", "frozen-initial-no-embedded-expectation"):
        return LOOP_DRIVE
    raise RunError("unknown interactive protocol")


def record_frames(lines):
    return [line[len(PREFIX):].decode("ascii") for line in lines if line.startswith(PREFIX)]


def parse_wait(fields):
    if len(fields) == 3 and fields[1] == "exit" and re.fullmatch(r"[0-9]{1,3}", fields[2]):
        code = int(fields[2])
        if 0 <= code <= 255:
            return [fields[1], code]
    if len(fields) == 4 and fields[1] == "signal" and re.fullmatch(r"[0-9]{1,2}", fields[2]):
        signal = int(fields[2])
        if 1 <= signal <= 64 and fields[3] in ("core", "no-core"):
            return [fields[1], signal, fields[3]]
    raise ObservationError(f"invalid wait record: {' '.join(fields)}")


def parse_case(records, name):
    data = {stream: bytearray() for stream in STREAMS}
    eof = set()
    status = None
    effects = {}
    for record in records:
        fields = record.split(" ")
        kind = fields[0]
        if record == "case-end":
            if eof != set(STREAMS) or status is None:
                raise ObservationError(f"{name}: case ended without both EOFs and wait status")
            if effects.keys() != EFFECTS.get(name, {}).keys():
                raise ObservationError(f"{name}: missing or unexpected filesystem paths")
            return {
                **{f"{stream}_hex": data[stream].hex() for stream in STREAMS},
                **{f"{stream}_eof": True for stream in STREAMS},
                "status": status,
                "effects": effects,
            }
        if kind in ("data", "eof") and len(fields) == 3 and fields[1] in STREAMS:
            stream, value = fields[1:]
            if stream in eof or status is not None:
                raise ObservationError(f"{name}: data or duplicate EOF after {stream} EOF")
            if kind == "data":
                if not re.fullmatch(r"(?:[0-9a-f]{2}){1,256}", value):
                    raise ObservationError(f"{name}: invalid {stream} data frame")
                data[stream].extend(bytes.fromhex(value))
                if len(data[stream]) > STREAM_LIMIT:
                    raise ObservationError(f"{name}: {stream} limit exceeded")
            elif value == str(len(data[stream])):
                eof.add(stream)
            else:
                raise ObservationError(f"{name}: {stream} EOF byte count mismatch")
        elif kind == "wait" and eof == set(STREAMS) and status is None:
            status = parse_wait(fields)
        elif kind == "effect" and status is not None and len(fields) >= 3:
            path = fields[1]
            if path in effects or path not in EFFECTS.get(name, {}):
                raise ObservationError(f"{name}: duplicate or undeclared effect path {path!r}")
            if fields[2:] == ["missing"]:
                effects[path] = None
            elif len(fields) == 4 and re.fullmatch(r"[0-9]{1,6}", fields[2]) and re.fullmatch(r"-|(?:[0-9a-f]{2}){1,256}", fields[3]):
                effects[path] = {
                    "mode": int(fields[2]), "data_hex": "" if fields[3] == "-" else fields[3],
                }
            else:
                raise ObservationError(f"{name}: invalid effect record {record!r}")
        else:
            raise ObservationError(f"{name}: unexpected record {record!r}")
    raise ObservationError(f"{name}: missing case end")


def parse_serial(raw, initial=False, *, linux_notices=None):
    if len(raw) > SERIAL_LIMIT:
        raise ObservationError("serial log exceeds limit")
    if not raw.endswith(b"\n"):
        raise ObservationError("serial log has a truncated final line")
    # The collector protocol uses CRLF. The interactive transcript is returned
    # byte-for-byte, including line endings; boot logs remain separate.
    lines = raw.split(b"\n")
    start_marker = INTERACTIVE_START + b"\r"
    end_marker = INTERACTIVE_END + b"\r"
    begin_marker = PREFIX + b"begin\r"
    if lines.count(begin_marker) != 1:
        raise ObservationError("missing or duplicate initial collector frame")
    if lines.count(start_marker) != 1 or lines.count(end_marker) != 1:
        raise ObservationError("missing or duplicate interactive markers")
    begin = lines.index(begin_marker)
    first, last = lines.index(start_marker), lines.index(end_marker)
    if not begin < first < last:
        raise ObservationError("collector markers in wrong order")
    if any(line.startswith(PREFIX) for line in lines[:begin]):
        raise ObservationError("collector frame before begin")
    batch = lines[begin:first]
    if linux_notices is not None:
        # Linux may print this warning once on a busy TCG host. Admit only
        # a complete, separately timestamped line between two intact batch
        # frames. Never repair a split frame or edit interactive bytes.
        timer = rb"\[ *\d+\.\d{6}\] hrtimer: interrupt took [1-9]\d* ns\r"
        for i in range(1, len(batch) - 1):
            if re.fullmatch(timer, batch[i]):
                linux_notices.append({"line": begin + i + 1, "text": batch[i][:-1].decode("ascii")})
                batch = batch[:i] + batch[i + 1:]
                break
    if any(not line.startswith(PREFIX) or not line.endswith(b"\r") for line in batch):
        raise ObservationError("unframed or malformed output in batch")
    if any(line.startswith(PREFIX) for line in lines[first+1:last]):
        raise ObservationError("unexpected collector frame inside interactive transcript")
    if last + 2 >= len(lines) or not lines[last+1].startswith(PREFIX + b"wait ") or not lines[last+1].endswith(b"\r") or lines[last+2] != PREFIX + b"end\r":
        raise ObservationError("missing or invalid interactive status/end")
    if any(line.startswith(PREFIX) for line in lines[last+3:]):
        raise ObservationError("unexpected collector frame after end")
    try:
        records = iter(record_frames([line[:-1] for line in batch]))
        if next(records, None) != "begin":
            raise ObservationError("missing initial collector frame")
        cases = {}
        for name in INITIAL_CASE_IDS if initial else EXPECTED:
            record = next(records, None)
            if record != f"case {name}":
                raise ObservationError(f"expected case {name}, got {record!r}")
            cases[name] = parse_case(records, name)
        unexpected = next(records, None)
        if unexpected is not None:
            raise ObservationError(f"unexpected final batch record {unexpected!r}")
        transcript = b"\n".join(lines[first+1:last]) + b"\n"
        wait_record = lines[last+1][len(PREFIX):-1].decode("ascii")
    except UnicodeDecodeError as error:
        raise ObservationError("non-ASCII collector frame") from error
    return {"cases": cases, "interactive": {"transcript_hex": transcript.hex(),
            "status": parse_wait(wait_record.split(" "))}}


def expected_observation(initial=False, *, original_loop=False):
    return {
        "cases": {
            name: {
                "stdout_hex": stdout.hex(), "stdout_eof": True,
                "stderr_hex": stderr.hex(), "stderr_eof": True,
                "status": list(status),
                "effects": {
                    path: None if value is None else {"mode": value[0], "data_hex": value[1].hex()}
                    for path, value in EFFECTS.get(name, {}).items()
                },
            }
            for name, (stdout, stderr, status) in EXPECTED.items()
            if not initial or name in INITIAL_CASE_IDS
        },
        "interactive": {
            "transcript_hex": (LOOP_EXPECTED if initial or original_loop else INTERACTIVE_EXPECTED).hex(),
            "status": ["exit", 7],
        },
    }


def archive_expectation_format(built, initial):
    """Validate embedded expectations without changing observed guest bytes.

    The original frozen nine-case archive has no embedded corpus. The original
    full archive records an LF-only transcript in its metadata. That historical
    declaration is checked exactly, but new captures always use raw CRLF.
    """
    if initial:
        if "expected_observation" in built:
            raise RunError("unexpected expectations in frozen initial archive manifest")
        return "frozen-initial-no-embedded-expectation"
    expected = expected_observation(False)
    recorded = built.get("expected_observation")
    if recorded == expected:
        return ACK_FORMAT
    if recorded == expected_observation(original_loop=True):
        return "raw-crlf"
    legacy = {**expected, "interactive": {**expected["interactive"],
              "transcript_hex": LEGACY_INTERACTIVE_EXPECTED.hex()}}
    if recorded == legacy:
        return "legacy-lf-metadata-only"
    raise RunError("archive manifest corpus differs from this runner")


def transcript_difference(expected, actual):
    """Locate a raw byte difference without changing either observation."""
    try:
        left, right = bytes.fromhex(expected), bytes.fromhex(actual)
    except (TypeError, ValueError):
        return "invalid transcript encoding"
    limit = min(len(left), len(right))
    offset = next((i for i in range(limit) if left[i] != right[i]), limit)
    return (f"byte {offset}, expected {left[offset:offset + 24]!r}, "
            f"observed {right[offset:offset + 24]!r}")


def compare(expected, actual, allow_deferred_policy=False):
    policy = []
    failed = []
    if expected.keys() != actual.keys():
        raise RunError("observation fields differ")
    if expected["cases"].keys() != actual["cases"].keys():
        raise RunError("observations contain different case IDs")
    case_ids = set(expected["cases"])
    if case_ids not in (set(INITIAL_CASE_IDS), set(EXPECTED)):
        raise RunError("observation omits or adds declared case IDs")
    canonical = expected_observation()["cases"]["m3-deferred-call"]
    for name, case in expected["cases"].items():
        observed = actual["cases"][name]
        if allow_deferred_policy and name == "m3-deferred-call":
            if case != canonical:
                failed.append("m3-deferred-call: Linux reference must be the exact successful observation")
            elif observed == {**canonical, "status": ["exit", 77]}:
                policy.append(name)
            else:
                fields = [field for field, value in case.items() if observed.get(field) != value]
                if observed.keys() != case.keys():
                    fields.append("fields")
                failed.append("m3-deferred-call: " + (", ".join(fields) if fields else "missing required policy rejection"))
            continue
        fields = [field for field, value in case.items() if observed.get(field) != value]
        if observed.keys() != case.keys():
            fields.append("fields")
        if fields:
            failed.append(f"{name}: {', '.join(fields)}")
    if expected["interactive"].keys() != actual["interactive"].keys():
        failed.append("interactive: fields")
    for field, value in expected["interactive"].items():
        if actual["interactive"].get(field) != value:
            detail = f"interactive: {field}"
            if field == "transcript_hex":
                detail += " at " + transcript_difference(value, actual["interactive"].get(field))
            failed.append(detail)
    if failed:
        raise RunError("behavior mismatch in " + "; ".join(failed))
    return policy


def qemu_command(qemu, kernel, archive, *, cpus=1):
    if type(cpus) is not int or not 1 <= cpus <= 4:
        raise RunError("the pinned profile supports one to four CPUs")
    thread = "single" if cpus == 1 else "multi"
    return [
        qemu, "-machine", MACHINE, "-global", "fw_cfg_mem.dma_enabled=off",
        "-no-user-config", "-cpu", "cortex-a72", "-accel", f"tcg,thread={thread}",
        "-smp", str(cpus), "-m", "512M", "-nodefaults", "-nic", "none",
        "-display", "none", "-monitor", "none", "-serial", "stdio", "-no-reboot",
        "-kernel", str(kernel), "-initrd", str(archive), "-append", CMDLINE,
    ]


def drive_qemu(command, out, *, drive=DRIVE):
    raw = bytearray()
    sent = []
    timings = []
    start_ns = time.monotonic_ns()
    deadline = time.monotonic() + OUTPUT_TIMEOUT
    with (out / "qemu-stderr.log").open("wb") as qerr, (out / "serial.log").open("wb") as serial:
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=qerr, env=ENV, cwd=out) as process:
            try:
                phase = 0
                cursor = None
                pending = None
                with selectors.DefaultSelector() as watcher:
                    watcher.register(process.stdout, selectors.EVENT_READ)
                    while True:
                        now = time.monotonic_ns()
                        if pending is not None and now >= pending[1]:
                            marker_ns, _ = pending
                            command_bytes = drive[phase][1]
                            process.stdin.write(command_bytes)
                            process.stdin.flush()
                            sent_ns = time.monotonic_ns()
                            sent.append(command_bytes.hex())
                            timings.append({"phase": phase, "marker_ns": marker_ns-start_ns,
                                            "sent_ns": sent_ns-start_ns})
                            phase += 1
                            pending = None
                        if cursor is None:
                            marker = re.search(rb"(?m)^" + re.escape(INTERACTIVE_START) + rb"\r\n", raw)
                            if marker is not None:
                                cursor = marker.end()
                        if cursor is not None and pending is None and phase < len(drive):
                            token, _ = drive[phase]
                            found = raw.find(token, cursor)
                            if found >= 0:
                                cursor = found + len(token)
                                now = time.monotonic_ns()
                                # Only the READY-to-Ctrl-C edge is delayed; both
                                # kernels use the same wall-clock policy.
                                pending = (now, now + (INTERRUPT_PAUSE_NS if phase == 2 else 0))
                                continue
                        delay = max(0, deadline - time.monotonic())
                        if pending is not None:
                            delay = min(delay, max(0, (pending[1]-time.monotonic_ns()) / 1_000_000_000))
                        events = watcher.select(delay)
                        if not events:
                            if time.monotonic() >= deadline:
                                raise ObservationTimeout(f"guest deadline exceeded at serial phase {phase}")
                            continue
                        chunk = os.read(process.stdout.fileno(), 65536)
                        if not chunk:
                            break
                        serial.write(chunk)
                        if len(raw) + len(chunk) > SERIAL_LIMIT:
                            raise ObservationError("serial log exceeds limit")
                        raw.extend(chunk)
                if phase != len(drive):
                    raise ObservationError(f"serial ended at phase {phase}/{len(drive)}")
                try:
                    status = process.wait(timeout=max(0, deadline - time.monotonic()))
                except subprocess.TimeoutExpired as error:
                    raise ObservationTimeout("QEMU failed to exit after serial EOF") from error
                return bytes(raw), status
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()
                record_json(out / "serial-input.json", sent)
                record_json(out / "serial-timing.json", timings)


def validate_timings(timings, *, drive=DRIVE):
    if not isinstance(timings, list) or len(timings) != len(drive):
        raise RunError("interactive timing record is incomplete")
    previous = -1
    for i, event in enumerate(timings):
        if not isinstance(event, dict) or set(event) != {"phase", "marker_ns", "sent_ns"}:
            raise RunError("invalid interactive timing fields")
        marker, sent = event["marker_ns"], event["sent_ns"]
        if (type(marker) is not int or type(sent) is not int or type(event["phase"]) is not int
                or event["phase"] != i or marker < 0 or marker < previous or sent < marker):
            raise RunError("interactive timings are not monotonic")
        if i == 2 and sent - marker < INTERRUPT_PAUSE_NS:
            raise RunError("Ctrl-C was sent before the required pause")
        previous = sent


def check_linux_transport(raw, status, *, cpus=1):
    if status != 0:
        raise ObservationError(f"QEMU exited with status {status}")
    lines = raw.replace(b"\r\n", b"\n").split(b"\n")
    boot = rb"\[\s*\d+\.\d+\] "
    banner = boot + rb"Linux version " + re.escape(LINUX_VERSION.encode("ascii")) + rb" \(.*"
    powerdown = boot + rb"reboot: Power down"
    if sum(bool(re.fullmatch(banner, line)) for line in lines) != 1:
        raise ObservationError("missing or duplicate pinned Linux version banner")
    count = boot + rb"SMP: Total of (\d+) processors activated\."
    if [m[1] for line in lines if (m := re.fullmatch(count, line))] != [str(cpus).encode()]:
        raise ObservationError("Linux CPU count differs from launch")
    if sum(bool(re.fullmatch(powerdown, line)) for line in lines) != 1:
        raise ObservationError("missing or duplicate Linux powerdown message")
    errors = rb"Kernel panic|Attempted to kill init|Unable to handle kernel|Internal error|Call trace:|\bOops\b|BUG:"
    if any(re.search(errors, line, re.IGNORECASE) for line in lines):
        raise ObservationError("Linux error in serial transport")
    if next(i for i, line in enumerate(lines) if re.fullmatch(powerdown, line)) < lines.index(PREFIX + b"end"):
        raise ObservationError("Linux powerdown before end of collection")


def check_keruba_transport(raw, status, *, cpus=1):
    if status != 0:
        raise ObservationError(f"QEMU exited with status {status}")
    lines = raw.replace(b"\r\n", b"\n").split(b"\n")
    errors = rb"kernel panic|Keruba boot refused|Keruba fault"
    if any(re.search(errors, line, re.IGNORECASE) for line in lines):
        raise ObservationError("Keruba error in serial transport")
    markers = (
        rb"Keruba arm64 / FDT 0x[0-9a-f]+",
        rb"Keruba initrd .+",
        rb"Keruba EL0 /init .+",
        PREFIX + b"begin",
        PREFIX + b"end",
        b"Keruba power down",
    )
    positions = []
    for marker in markers:
        matching = [index for index, line in enumerate(lines) if re.fullmatch(marker, line)]
        if len(matching) != 1:
            raise ObservationError(f"missing or duplicate Keruba transport marker {marker!r}")
        positions.append(matching[0])
    if (positions[:4] != [0, 1, 2, 3 + int(cpus > 1)] or not positions[3] < positions[4] < positions[5]
            or any(lines[positions[-1] + 1:])):
        raise ObservationError("Keruba transport markers out of order or unexpected data outside collection")
    if cpus > 1 and lines[3] != f"Keruba SMP online={cpus}".encode():
        raise ObservationError("Keruba SMP startup mismatch")
    check_keruba_shutdown(lines[positions[4] + 1:positions[5]], cpus)


def parse_keruba_shutdown(shutdown, cpus):
    """Decode the stop sample, individual CPU returns and final park in order."""
    if cpus < 2 or len(shutdown) != cpus + 2:
        raise ObservationError("Keruba SMP shutdown mismatch")
    start = re.fullmatch(rb"Keruba SMP outstanding_at_stop=(0|[1-9]\d*)", shutdown[0])
    end = re.fullmatch(f"Keruba SMP parked={cpus-1} ".encode()
                       + rb"migrations=(\d+) overlap_ns=(\d+)", shutdown[-1])
    if not start or not end or int(start[1]) >= cpus:
        raise ObservationError("Keruba SMP shutdown mismatch")
    pending = int(start[1])
    per_cpu = []
    returned = set()
    for cpu, line in enumerate(shutdown[1:-1]):
        counters = re.fullmatch(f"Keruba SMP cpu={cpu} ".encode()
                                + rb"runs=(\d+) timer=(\d+)(?: drained_tid=([1-9]\d*))?", line)
        if not counters:
            raise ObservationError("invalid Keruba CPU counters")
        runs, timer = int(counters[1]), int(counters[2])
        if timer > runs or (cpu == 0 and not runs):
            raise ObservationError("invalid Keruba CPU counters")
        core = {"runs": runs, "timer": timer}
        if counters[3]:
            tid = int(counters[3])
            if not cpu or not runs or tid > 0x7fffffff or tid in returned:
                raise ObservationError("invalid Keruba worker return")
            returned.add(tid)
            core["drained_tid"] = tid
        per_cpu.append(core)
    # Earlier SMP stress archives counted entries without identifying them.
    # Once IDs are present they must account for every outstanding entry.
    if returned and len(returned) != pending:
        raise ObservationError("incomplete Keruba worker returns")
    return {"per_cpu": per_cpu, "parked": cpus - 1, "outstanding_at_stop": pending,
            "migrations": int(end[1]), "overlap_ns": int(end[2])}


def check_keruba_shutdown(shutdown, cpus, *, init_may_run=False):
    """Joined workloads normally exit from init. Some use a poweroff child."""
    if cpus == 1:
        if shutdown:
            raise ObservationError("unexpected data after collection")
        return {"parked": 0}
    result = parse_keruba_shutdown(shutdown, cpus)
    if result["outstanding_at_stop"] and not (
            init_may_run and result["outstanding_at_stop"] == 1
            and any(core.get("drained_tid") == 1 for core in result["per_cpu"])):
        raise ObservationError("Keruba SMP shutdown mismatch")
    return result


def boot_evidence(out, manifest):
    """Append one fresh boot to the persisted run manifest."""
    boot = out / f"boot-{len(manifest['observations']) + 1}"
    boot.mkdir()
    evidence = {"run": boot.name}
    manifest["observations"].append(evidence)
    return boot, evidence


def finish_evidence(out, manifest, boot, evidence):
    evidence["logs"] = {
        path.name: digest(path) for path in sorted(boot.iterdir()) if path.is_file()
    }
    record_json(out / "manifest.json", manifest)


def record_failure(evidence, error, *, reference=False):
    if isinstance(error, ObservationTimeout):
        evidence["result"] = "timeout"
    elif isinstance(error, (ObservationError, OSError)):
        evidence["result"] = "harness-error"
    else:
        evidence["result"] = "reference-error" if reference else "mismatch"
    evidence["detail"] = str(error)


def linux(args):
    image, config = args.image.resolve(), args.config.resolve()
    require_digest(image, LINUX_IMAGE_SHA)
    require_digest(config, LINUX_CONFIG_SHA)
    archive = args.archive.resolve()
    archive_manifest = archive.with_name("archive.json")
    built = json.loads(archive_manifest.read_text(encoding="utf-8"))
    if built["schema"] != "keruba-m4-archive/1":
        raise RunError("unsupported archive manifest schema")
    require_digest(archive, built["archive"]["sha256"])
    initial = built["archive"]["sha256"] == INITIAL_ARCHIVE_SHA
    archive_format = archive_expectation_format(built, initial)
    drive = archive_drive(archive_format)
    expected = expected_observation(initial, original_loop=drive == LOOP_DRIVE)
    qemu = tool_record(tool(args.qemu), ["--version"])
    version = re.fullmatch(r"QEMU emulator version ([^ ]+)(?: .*)?", qemu["version"])
    if version is None or version[1] != QEMU_VERSION:
        raise RunError(f"QEMU is not the pinned {QEMU_VERSION}: {qemu['version']}")
    out = args.out.resolve()
    out.mkdir()
    command = qemu_command(qemu["path"], image, archive, cpus=args.cpus)
    manifest = {
        "schema": "keruba-m4-linux-observation/1",
        "cpus": args.cpus,
        "linux": {
            "release": LINUX_VERSION, "commit": LINUX_COMMIT, "image": str(image),
            "image_sha256": LINUX_IMAGE_SHA, "config": str(config), "config_sha256": LINUX_CONFIG_SHA,
        },
        "archive": {
            "path": str(archive), "sha256": built["archive"]["sha256"],
            "manifest_sha256": digest(archive_manifest), "expectation_format": archive_format,
        },
        "qemu": qemu, "qemu_argv": command, "host_env": ENV,
        "runner_sha256": digest(Path(__file__)),
        "deadline_seconds": OUTPUT_TIMEOUT, "interrupt_pause_ns": INTERRUPT_PAUSE_NS,
        "comparison_scope": "raw interactive serial; framed raw stdout/stderr and declared effects; boot logs retained separately",
        "serial_limit_bytes": SERIAL_LIMIT,
        "stream_limit_bytes": STREAM_LIMIT,
        "observations": [],
    }
    record_json(out / "manifest.json", manifest)
    baseline = None
    failures = []
    for _ in range(2):
        boot, evidence = boot_evidence(out, manifest)
        try:
            require_digest(archive, built["archive"]["sha256"])
            raw, status = drive_qemu(command, boot, drive=drive)
            evidence["qemu_status"] = status
            if (boot / "qemu-stderr.log").read_bytes():
                raise ObservationError("unexpected QEMU stderr")
            validate_timings(json.loads((boot / "serial-timing.json").read_text(encoding="utf-8")), drive=drive)
            notices = []
            actual = parse_serial(raw, initial, linux_notices=notices)
            if notices:
                evidence["linux_notices"] = notices
            check_linux_transport(raw, status, cpus=args.cpus)
            record_json(boot / "result.json", actual)
            compare(expected, actual)
            if baseline is None:
                baseline = actual
            else:
                compare(baseline, actual)
            evidence["result"] = "pass"
        except (RunError, OSError) as error:
            record_failure(evidence, error, reference=True)
            failures.append(f"Linux reference {boot.name}: {error}")
        finally:
            finish_evidence(out, manifest, boot, evidence)
    if failures:
        raise RunError("\n".join(failures))
    count = len(expected["cases"])
    print(f"Linux {LINUX_VERSION}: {count} batch cases and interactive shell matched on 2 fresh boots")
    print(out / "manifest.json")


def reviewed_baseline(path, *, cpus=1):
    manifest = json.loads(path.read_text(encoding="utf-8"))
    if manifest["schema"] != "keruba-m4-linux-observation/1":
        raise RunError("unsupported Linux observation manifest schema")
    linux_info = manifest["linux"]
    if (linux_info["release"], linux_info["commit"], linux_info["image_sha256"],
        linux_info["config_sha256"]) != (LINUX_VERSION, LINUX_COMMIT, LINUX_IMAGE_SHA, LINUX_CONFIG_SHA):
        raise RunError("Linux baseline differs from the pinned release, Image or config")
    config = Path(linux_info["config"])
    image = Path(linux_info["image"])
    require_digest(image, LINUX_IMAGE_SHA)
    require_digest(config, LINUX_CONFIG_SHA)
    archive = Path(manifest["archive"]["path"])
    archive_sha = manifest["archive"]["sha256"]
    require_digest(archive, archive_sha)
    archive_manifest = archive.with_name("archive.json")
    require_digest(archive_manifest, manifest["archive"]["manifest_sha256"])
    qemu = manifest["qemu"]
    require_digest(qemu["path"], qemu["sha256"])
    current = tool_record(qemu["path"], ["--version"])
    version = re.fullmatch(r"QEMU emulator version ([^ ]+)(?: .*)?", current["version"])
    if current != qemu or version is None or version[1] != QEMU_VERSION:
        raise RunError("Linux baseline QEMU differs from the current pinned executable")
    command = qemu_command(qemu["path"], image, archive, cpus=cpus)
    if (
        manifest["cpus"] != cpus or manifest["qemu_argv"] != command or manifest["host_env"] != ENV
        or manifest["deadline_seconds"] != OUTPUT_TIMEOUT
        or manifest.get("interrupt_pause_ns") != INTERRUPT_PAUSE_NS
        or manifest.get("comparison_scope") != "raw interactive serial; framed raw stdout/stderr and declared effects; boot logs retained separately"
        or manifest.get("runner_sha256") != digest(Path(__file__))
        or manifest["serial_limit_bytes"] != SERIAL_LIMIT
        or manifest["stream_limit_bytes"] != STREAM_LIMIT
    ):
        raise RunError("Linux baseline differs from the pinned launch profile")

    results = []
    runs = manifest["observations"]
    if len(runs) != 2:
        raise RunError("Linux baseline must have two fresh boot observations")
    initial = archive_sha == INITIAL_ARCHIVE_SHA
    built = json.loads(archive_manifest.read_text(encoding="utf-8"))
    if archive_expectation_format(built, initial) != manifest["archive"].get("expectation_format"):
        raise RunError("Linux baseline archive expectation format differs")
    drive = archive_drive(manifest["archive"]["expectation_format"])
    expected = expected_observation(initial, original_loop=drive == LOOP_DRIVE)
    for index, run in enumerate(runs, start=1):
        if run["run"] != f"boot-{index}" or run["result"] != "pass":
            raise RunError("Linux baseline requires two successful boot observations")
        dirpath = path.parent / run["run"]
        for log in ("serial.log", "qemu-stderr.log", "serial-input.json", "serial-timing.json", "result.json"):
            require_digest(dirpath / log, run["logs"][log])
        raw = (dirpath / "serial.log").read_bytes()
        notices = []
        observed = parse_serial(raw, initial, linux_notices=notices)
        if notices != run.get("linux_notices", []):
            raise RunError(f"{run['run']} Linux notices differ from the serial log")
        if (dirpath / "qemu-stderr.log").read_bytes():
            raise RunError(f"{run['run']} has unexpected QEMU stderr")
        if json.loads((dirpath / "result.json").read_text(encoding="utf-8")) != observed:
            raise RunError(f"{run['run']} result differs from its serial log")
        check_linux_transport(raw, run["qemu_status"], cpus=cpus)
        serial_input = json.loads((dirpath / "serial-input.json").read_text(encoding="utf-8"))
        if serial_input != [command_bytes.hex() for _, command_bytes in drive]:
            raise RunError(f"{run['run']} did not send the pinned interactive input")
        timings = json.loads((dirpath / "serial-timing.json").read_text(encoding="utf-8"))
        validate_timings(timings, drive=drive)
        compare(expected, observed)
        results.append(observed)
    compare(results[0], results[1])
    return manifest, results, initial


def paired(args):
    reference_path = args.baseline.resolve()
    baseline, linux_results, initial = reviewed_baseline(reference_path, cpus=args.cpus)
    drive = archive_drive(baseline["archive"]["expectation_format"])
    kernel = args.kernel.resolve()
    kernel_sha = digest(kernel)
    command = list(baseline["qemu_argv"])
    command[command.index("-kernel") + 1] = str(kernel)
    out = args.out.resolve()
    out.mkdir()
    manifest = {
        "schema": "keruba-m4-paired-observation/1",
        "cpus": args.cpus,
        "linux_manifest": {"path": str(reference_path), "sha256": digest(reference_path)},
        "linux_qemu_argv": baseline["qemu_argv"],
        "keruba": {"image": str(kernel), "sha256": kernel_sha, "revision": args.keruba_revision},
        "archive": baseline["archive"], "qemu": baseline["qemu"], "qemu_argv": command,
        "host_env": ENV, "runner_sha256": digest(Path(__file__)),
        "interrupt_pause_ns": INTERRUPT_PAUSE_NS,
        "observations": [],
    }
    record_json(out / "manifest.json", manifest)
    keruba_results = []
    failures = []
    for linux_result in linux_results:
        boot, evidence = boot_evidence(out, manifest)
        try:
            require_digest(kernel, kernel_sha)
            require_digest(baseline["archive"]["path"], baseline["archive"]["sha256"])
            raw, status = drive_qemu(command, boot, drive=drive)
            evidence["qemu_status"] = status
            if (boot / "qemu-stderr.log").read_bytes():
                raise ObservationError("unexpected QEMU stderr")
            validate_timings(json.loads((boot / "serial-timing.json").read_text(encoding="utf-8")), drive=drive)
            actual = parse_serial(raw, initial)
            check_keruba_transport(raw, status, cpus=args.cpus)
            record_json(boot / "result.json", actual)
            # The historical m3-deferred-call name stays in the frozen CPIO.
            # The image now implements getcpu, including on a single CPU.
            policy = compare(linux_result, actual)
            if keruba_results:
                compare(keruba_results[0], actual)
            keruba_results.append(actual)
            evidence["policy_rejections"] = policy
            evidence["result"] = "pass"
        except (RunError, OSError) as error:
            record_failure(evidence, error)
            failures.append(f"{boot.name}: {error}")
        finally:
            finish_evidence(out, manifest, boot, evidence)
    if failures:
        raise RunError("\n".join(failures))
    count = len(linux_results[0]["cases"])
    print(f"Matched {count} batch cases and interactive shell on 2 fresh Keruba boots")
    print(out / "manifest.json")


def diff(args):
    notices = []
    reference = parse_serial(args.reference.read_bytes(), args.initial, linux_notices=notices)
    for notice in notices:
        print(f"Linux reference line {notice['line']}: {notice['text']}")
    candidate = parse_serial(args.candidate.read_bytes(), args.initial)
    compare(expected_observation(args.initial, original_loop=args.original_loop), reference)
    policy = compare(reference, candidate, args.allow_deferred_policy)
    print(f"Matched {len(reference['cases']) - len(policy)} batch cases and interactive shell")
    for case in policy:
        print(f"Policy rejection: {case}")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(required=True)
    command = sub.add_parser("build", help="build deterministic newc using the pinned BusyBox")
    command.set_defaults(action=build)
    command.add_argument("--out", required=True, type=Path, help="fresh output directory")
    command.add_argument("--busybox", required=True, type=Path)
    command.add_argument("--busybox-config", required=True, type=Path)
    command.add_argument("--busybox-source", required=True, type=Path)
    command.add_argument("--clang", default="clang")
    command.add_argument("--linker", default="rust-lld")

    command = sub.add_parser("linux", help="fresh-boot the pinned Linux guest twice")
    command.set_defaults(action=linux)
    command.add_argument("--image", required=True, type=Path)
    command.add_argument("--config", required=True, type=Path)
    command.add_argument("--archive", required=True, type=Path)
    command.add_argument("--out", required=True, type=Path, help="fresh output directory")
    command.add_argument("--qemu", default="qemu-system-aarch64")
    command.add_argument("--cpus", type=int, choices=range(1, 5), default=1)

    command = sub.add_parser("paired", help="fresh-boot Keruba twice with the accepted Linux archive/profile")
    command.set_defaults(action=paired)
    command.add_argument("--baseline", required=True, type=Path, help="Linux runner manifest.json")
    command.add_argument("--kernel", required=True, type=Path, help="Keruba arm64 boot artifact")
    command.add_argument("--keruba-revision", required=True, help="Keruba build revision or working-tree ID")
    command.add_argument("--cpus", type=int, choices=range(1, 5), default=1)
    command.add_argument("--out", required=True, type=Path, help="fresh output directory")

    command = sub.add_parser("compare", help="compare raw Linux and candidate serial logs")
    command.set_defaults(action=diff)
    command.add_argument("reference", type=Path)
    command.add_argument("candidate", type=Path)
    command.add_argument("--allow-deferred-policy", action="store_true")
    protocol = command.add_mutually_exclusive_group()
    protocol.add_argument("--initial", action="store_true", help="compare the pinned nine-case development archive")
    protocol.add_argument("--original-loop", action="store_true", help="compare the original 21-case Ctrl-C protocol")
    args = parser.parse_args(argv)
    try:
        args.action(args)
    except (RunError, OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
