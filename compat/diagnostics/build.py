#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the freestanding descriptor, wait and deferred-disk diagnostic fixtures."""

import argparse
from pathlib import Path
import runpy
import stat
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PAIRED = runpy.run_path(str(HERE.parent / "blocking/check.py"))
EXT4 = runpy.run_path(str(HERE.parent / "ext4/fixture.py"))
MODES = {"fd-limit": 1, "blocked-read": 2, "shared-write": 3}
DISK_BYTES = 16 * 1024 * 1024
BLOCK_BYTES = 4096
SECTOR_BYTES = 512
INITIAL_PAGE = b"A" * BLOCK_BYTES
MAKE_DISK = r"""set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC
mkdir -p root/sbin root/dev root/proc root/run root/sys root/tmp
cat > root/sbin/init
chmod 755 root/sbin/init
dd if=/dev/zero bs=4096 count=1 status=none | tr '\000' 'A' > root/diagnostic-shared
truncate -s "$1" root.img
mke2fs -q -F -t ext4 -b 4096 -I 256 -N 256 -m 0 -U "$2" \
  -E "hash_seed=$2,root_owner=0:0,nodiscard,lazy_itable_init=0" -O "$3" -d root root.img
cat root.img
"""
INSPECT_DISK = """set -eu
cat > root.img
debugfs -R 'blocks /diagnostic-shared' root.img
debugfs -R 'dump /diagnostic-shared page.bin' root.img >&2
cat page.bin
"""


def inspect(data):
    """Verify the pristine page and derive its aligned 512-byte sector range."""
    header, separator, page = data.partition(b"\n")
    words = header.split()
    if not separator or len(words) != 1 or not words[0].isdigit():
        raise ValueError("expected a single allocated filesystem block for diagnostic-shared")
    block = int(words[0])
    if not 0 < block < DISK_BYTES // BLOCK_BYTES or page != INITIAL_PAGE:
        raise ValueError("diagnostic-shared block or pristine byte content differs")
    sectors = BLOCK_BYTES // SECTOR_BYTES
    return {"path": "/diagnostic-shared", "size_bytes": BLOCK_BYTES, "block": block,
            "first_sector_512": block * sectors, "sector_count_512": sectors}


def make_disk(out, elf, x86):
    disk = out / "shared-write.img"
    native = EXT4["use_native"](x86)
    formatter = EXT4["tools"](MAKE_DISK, DISK_BYTES, EXT4["UUID"], EXT4["FEATURES"], native=native)
    with elf.open("rb") as source, disk.open("xb") as target:
        subprocess.run(formatter, stdin=source, stdout=target, timeout=120, check=True)
    if disk.stat().st_size != DISK_BYTES:
        raise ValueError("formatter did not produce the requested 16 MiB image")
    (out / "e2fsck.log").write_text(EXT4["check"](disk, x86=x86), encoding="utf-8")
    tool = EXT4["tools"](INSPECT_DISK, native=native)
    with disk.open("rb") as source, (out / "debugfs.log").open("xb") as log:
        result = subprocess.run(tool, stdin=source, stdout=subprocess.PIPE, stderr=log, timeout=120, check=True)
    return disk, inspect(result.stdout)


def build(args):
    out = PAIRED["fresh"](args.out)
    x86 = args.arch == "x86_64"
    arm = PAIRED["arm_tools"]()
    x86_build = runpy.run_path(str(ROOT / "compat/x86_64/smoke/build.py"))
    clang = PAIRED["executable"](args.clang)
    linker = PAIRED["executable"](args.linker or x86_build["default_lld"]())
    flavor = ["-flavor", "gnu"] if Path(linker).name in {"lld", "rust-lld"} else []
    compile_flags = x86_build["COMPILE"] if x86 else arm["COMPILE"]
    link_flags = x86_build["LINK"] if x86 else arm["LINK"][2:]
    smoke = ROOT / ("compat/x86_64/smoke" if x86 else "compat/smoke")
    start, probe = smoke / "guest-start.S", HERE / "probe.c"
    digest = PAIRED["digest"]
    manifest = {
        "arch": args.arch, "artifacts": {},
        "clang": PAIRED["version"](clang), "linker": PAIRED["version"](linker, *flavor),
        "sources": {str(path.relative_to(ROOT)): digest(path) for path in (start, probe)},
    }
    with tempfile.TemporaryDirectory(dir=out) as scratch:
        work = Path(scratch)
        entry = work / "start.o"
        subprocess.run([clang, *compile_flags, "-c", start, "-o", entry], check=True)
        for name, mode in MODES.items():
            obj, elf = work / "probe.o", work / "init"
            subprocess.run([clang, *compile_flags, f"-DDIAG_MODE={mode}", "-c", probe, "-o", obj], check=True)
            subprocess.run([linker, *flavor, *link_flags, entry, obj, "-o", elf], check=True)
            if name == "shared-write":
                artifact, manifest["shared_file"] = make_disk(out, elf, x86)
            else:
                init = arm["Entry"]("init", stat.S_IFREG | 0o755, elf.read_bytes())
                artifact = out / f"{name}.cpio"
                artifact.write_bytes(arm["pack_newc"]([init]))
            manifest["artifacts"][name] = {"path": artifact.name, "sha256": digest(artifact),
                                           "init_sha256": digest(elf)}
            print(artifact)
    PAIRED["write_json"](out / "build.json", manifest)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--arch", choices=PAIRED["ARCHES"], required=True)
    cli.add_argument("--out", type=Path, required=True, help="fresh output directory")
    cli.add_argument("--clang", default="clang")
    cli.add_argument("--linker", "--ld")
    args = cli.parse_args(argv)
    try:
        build(args)
    except (ValueError, OSError, RuntimeError, subprocess.SubprocessError) as error:
        cli.exit(2, f"diagnostic fixture: {error}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
