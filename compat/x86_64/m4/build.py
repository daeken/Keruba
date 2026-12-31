#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the x86-64 M4 archive with the shared BusyBox case corpus."""

import argparse
from hashlib import sha256
import os
from pathlib import Path
import runpy
import shlex
import stat
import struct
import subprocess

HERE = Path(__file__).resolve().parent
COMPAT = HERE.parents[1]
REFERENCE = runpy.run_path(str(COMPAT / "run-busybox-reference.py"))
SMOKE_BUILD = runpy.run_path(str(HERE.parent / "smoke" / "build.py"))
ORACLE = Path.home() / "keruba-oracle"
BUSYBOX = ORACLE / "x86_64" / "guestbin" / "busybox"
SOURCE = ORACLE / "m4-busybox" / "inputs" / f"busybox-{REFERENCE['BUSYBOX_VERSION']}.tar.bz2"
BUSYBOX_SHA = "37a231ea6e957223e8961bcca06bdeafb13587a6530b5ff21fb8240ecd352346"
BUSYBOX_CONFIG_SHA = "45d801e7ead5a72209cd61df1214ad4edd0b5b695b408cf91f9e222ca0daa484"
Entry = REFERENCE["Entry"]
RunError = REFERENCE["RunError"]


def elf_inventory(path):
    """Describe the same ELF fields as the AArch64 archive manifest."""
    elf = path.read_bytes()
    if len(elf) < 64 or elf[:7] != b"\x7fELF\x02\x01\x01":
        raise RunError(f"{path} is not a little-endian ELF64")
    kind, machine, _, entry, offset = struct.unpack_from("<HHIQQ", elf, 16)
    ph_size, count = struct.unpack_from("<HH", elf, 54)
    if kind != 2 or machine != 62 or ph_size != 56 or offset + ph_size * count > len(elf):
        raise RunError(f"{path} is not an x86-64 ET_EXEC with complete ELF64 program headers")
    headers = []
    for index in range(count):
        kind, flags, start, address, _, file_size, memory_size, align = struct.unpack_from(
            "<II6Q", elf, offset + index * ph_size,
        )
        if kind in (2, 3):
            raise RunError(f"{path} has a PT_DYNAMIC or PT_INTERP segment")
        if start + file_size > len(elf):
            raise RunError(f"{path} program header {index} exceeds its file")
        headers.append({
            "type": kind, "flags": flags, "offset": start, "vaddr": address,
            "filesz": file_size, "memsz": memory_size, "align": align,
        })
    if not any(h["type"] == 1 and h["flags"] & 1 and
               h["vaddr"] <= entry < h["vaddr"] + h["filesz"] for h in headers):
        raise RunError(f"{path} entry does not lie in a file-backed executable segment")
    return {"sha256": sha256(elf).hexdigest(), "bytes": len(elf), "entry": entry, "headers": headers}


def build(out: Path, busybox=BUSYBOX, busybox_source=SOURCE, *, busybox_config=None,
          clang="clang", linker=None):
    """Build initramfs.cpio and archive.json in a fresh output directory."""
    busybox = Path(busybox).resolve()
    if busybox_config is None:
        busybox_config = busybox.with_name("busybox.config")
    require_digest = REFERENCE["require_digest"]
    require_digest(busybox, BUSYBOX_SHA)
    require_digest(busybox_config, BUSYBOX_CONFIG_SHA)
    require_digest(busybox_source, REFERENCE["BUSYBOX_SOURCE_SHA"])

    tool = REFERENCE["tool"]
    clang = tool(clang)
    linker = tool(linker or SMOKE_BUILD["default_lld"]())
    flavor = ["-flavor", "gnu"] if Path(linker).name in ("lld", "rust-lld") else []
    shared = COMPAT / "m4" / "collector.c"
    source_files = {"collector": shared, "start": HERE / "start.S",
                    "abi-probe": HERE / "abi-probe.S", "fixture": HERE / "fixture.S"}
    commands = [
        [clang, *SMOKE_BUILD["COMPILE"], "-c", str(path), "-o", f"{name}.o"]
        for name, path in source_files.items()
    ] + [
        [linker, *flavor, *SMOKE_BUILD["LINK"], *objects, "-o", name]
        for name, objects in (("init", ["start.o", "collector.o"]),
                              ("abi-probe", ["abi-probe.o"]), ("fixture", ["fixture.o"]))
    ]
    out = out.resolve()
    out.mkdir(parents=True)
    with (out / "build.log").open("wb") as log:
        for command in commands:
            log.write((shlex.join(command) + "\n").encode("utf-8"))
            log.flush()
            subprocess.run(command, check=True, cwd=out, env=REFERENCE["ENV"], stdout=log, stderr=log)

    binaries = {
        "init": out / "init", "bin/busybox": busybox,
        "m3/abi-probe": out / "abi-probe", "m3/fixture": out / "fixture",
    }
    inventories = {name: elf_inventory(path) for name, path in binaries.items()}
    entries = [Entry(name, stat.S_IFDIR | mode) for name, mode in (
        ("bin", 0o755), ("cases", 0o755), ("dev", 0o755), ("m3", 0o755), ("tmp", 0o1777),
    )] + [
        Entry("bin/sh", stat.S_IFLNK | 0o777, b"busybox"),
        Entry("bin/cat", stat.S_IFLNK | 0o777, b"busybox"),
        Entry("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        Entry("dev/null", stat.S_IFCHR | 0o666, major=1, minor=3),
        Entry("dev/tty", stat.S_IFCHR | 0o666, major=5, minor=0),
        Entry("dev/ttyS0", stat.S_IFCHR | 0o600, major=4, minor=64),
    ]
    entries.extend(Entry(name, stat.S_IFREG | 0o755, path.read_bytes()) for name, path in binaries.items())
    scripts = REFERENCE["scripts"](busybox_source)
    entries.extend(scripts)
    archive = out / "initramfs.cpio"
    archive.write_bytes(REFERENCE["pack_newc"](entries))
    digest = REFERENCE["digest"]
    tool_record = REFERENCE["tool_record"]
    manifest = {
        "schema": "keruba-m4-archive/1",
        "architecture": "x86_64",
        "archive": {"bytes": archive.stat().st_size, "sha256": digest(archive)},
        "busybox": {
            "version": REFERENCE["BUSYBOX_VERSION"], "config_sha256": BUSYBOX_CONFIG_SHA,
            "source_sha256": REFERENCE["BUSYBOX_SOURCE_SHA"],
        },
        "binaries": inventories,
        "sources": {str(path.relative_to(COMPAT)): digest(path) for path in source_files.values()},
        "scripts": {script.name: sha256(script.data).hexdigest() for script in scripts},
        "seeds": REFERENCE["SEEDS"],
        "expected_observation": REFERENCE["expected_observation"](),
        "toolchain": {"clang": tool_record(clang, ["--version"]),
                      "linker": tool_record(linker, [*flavor, "--version"])},
        "build_argv": commands,
    }
    REFERENCE["record_json"](out / "archive.json", manifest)
    return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--busybox", type=Path, default=BUSYBOX)
    parser.add_argument("--busybox-config", type=Path)
    parser.add_argument("--busybox-source", type=Path, default=SOURCE)
    parser.add_argument("--clang", default=os.getenv("CLANG", "clang"))
    parser.add_argument("--linker", "--ld", default=os.getenv("LD_LLD"))
    args = parser.parse_args()
    try:
        archive = build(**vars(args))
    except (OSError, RunError, RuntimeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"M4 archive build failed: {error}\n")
    print(f"{archive} {REFERENCE['digest'](archive)}")


if __name__ == "__main__":
    main()
