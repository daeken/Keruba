#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Use system cpio and a plain /init script. No collector or custom packer."""
import argparse
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SMOKE = runpy.run_path(str(ROOT / "scripts/linux_smoke.py"))
M4 = SMOKE["reference"]
INIT = HERE / "simple-init.sh"
EXPECTED = b"START_ASH\r\n10000\r\nLAST_ASH\r\n"


def pack(archive, busybox, cpio):
    with tempfile.TemporaryDirectory(dir=archive.parent) as folder:
        root = Path(folder)
        for name in ("bin", "dev", "tmp"):
            (root / name).mkdir()
        shutil.copyfile(busybox, root / "bin/busybox")
        shutil.copyfile(INIT, root / "init")
        for name in ("", "bin", "dev", "tmp", "bin/busybox", "init"):
            (root / name).chmod(0o755)
        (root / "bin/sh").symlink_to("busybox")
        entries = b".\n./bin\n./bin/busybox\n./bin/sh\n./tmp\n./dev\n./init\n"
        with archive.open("xb") as output:
            subprocess.run([cpio, "-o", "-H", "newc"], cwd=root, input=entries, stdout=output,
                           env=M4.ENV, check=True, timeout=15)


def check(guest, raw):
    # Preserve bytes between the markers, including every CR and LF.
    if raw.count(b"START_ASH") != 1 or raw.count(b"LAST_ASH") != 1 or raw.count(EXPECTED) != 1:
        raise ValueError(f"{guest} script output differs")
    before, _, tail = raw.partition(EXPECTED)
    if guest == "keruba":
        if not re.fullmatch(SMOKE["BOOT"] + rb"Keruba EL0 /init entry=0x[0-9a-f]+ sp=0x[0-9a-f]+\n", before):
            raise ValueError("unexpected Keruba startup")
        if tail != SMOKE["POST"]:
            raise ValueError("missing Keruba poweroff")
    elif (not re.search(rb"Run /init as init process\r\n$", before)
          or not tail.endswith(b"reboot: Power down\r\n")
          or re.search(rb"Kernel panic|Oops:|BUG:|Call trace:", raw)):
        raise ValueError("unexpected Linux transport")


INIT_COMMAND = b"cat /proc/1/comm;cat /proc/1/cmdline;echo;tty;echo $0;exit\n"
INIT_EXPECTED = b"\r\ninit\r\ninit\x00\x00\r\n/dev/ttyAMA0\r\n-/bin/sh\r\n"


def check_init(guest, raw):
    prompt = b"keruba$ "
    observed = prompt + INIT_COMMAND[:-1] + INIT_EXPECTED
    if raw.count(prompt) != 1 or raw.count(observed) != 1:
        raise ValueError(f"{guest} BusyBox init identity, login shell or serial output differs")
    tail = raw.split(observed, 1)[1]
    if guest == "keruba":
        if tail != b"Keruba power down\n":
            raise ValueError("unexpected output before Keruba poweroff")
    elif not re.fullmatch(rb"(?:\[ *[0-9]+\.[0-9]+\] [^\r\n]*\r\n)*\[ *[0-9]+\.[0-9]+\] reboot: Power down\r\n", tail):
        raise ValueError("unexpected output before Linux poweroff")
    if re.search(rb"Kernel panic|Oops:|BUG:|Call trace:|Keruba fault|Keruba boot refused", raw, re.I):
        raise ValueError(f"{guest} boot error")


def compare(args, out, record):
    linux = args.linux_image.resolve()
    busybox = args.busybox.resolve()
    M4.require_digest(linux, M4.LINUX_IMAGE_SHA)
    record["busybox_sha256"] = M4.require_digest(busybox, M4.BUSYBOX_SHA)
    if args.busybox_init:
        record.update(inittab_sha256=M4.digest(HERE / "inittab"),
                      profile_sha256=M4.digest(HERE / "profile"),
                      command_hex=INIT_COMMAND.hex(), expected_hex=INIT_EXPECTED.hex())
    else:
        record["init_sha256"] = M4.digest(INIT)
    qemu = M4.tool_record(M4.tool("qemu-system-aarch64"), ["--version"])
    if qemu["version"].split()[:4] != ["QEMU", "emulator", "version", M4.QEMU_VERSION]:
        raise ValueError("unexpected QEMU")
    record["qemu"] = qemu
    archive = out / "initramfs.cpio"
    if args.busybox_init:
        launcher = ROOT / "scripts/linux_shell.py"
        record["launcher_sha256"] = M4.digest(launcher)
        subprocess.run([sys.executable, "-B", str(launcher), "--busybox", str(busybox),
                        "--pack-only", "--archive-out", str(archive)],
                       check=True, timeout=30)
        M4.require_digest(HERE / "inittab", record["inittab_sha256"])
        M4.require_digest(HERE / "profile", record["profile_sha256"])
        M4.require_digest(launcher, record["launcher_sha256"])
    else:
        cpio = M4.tool("cpio")
        record["cpio"] = M4.tool_record(cpio, ["--version"])
        pack(archive, busybox, cpio)
    record["archive_sha256"] = M4.digest(archive)
    images = (("linux", linux), ("keruba", args.kernel.resolve()))
    hashes = {guest: M4.digest(image) for guest, image in images}
    for guest, image in images:
        for index in (1, 2):
            folder = out / f"{guest}-{index}"
            folder.mkdir()
            command = M4.qemu_command(qemu["path"], image, archive)
            entry = {"name": folder.name, "kernel_sha256": hashes[guest], "qemu_argv": command}
            record["boots"].append(entry)
            drive = ((b"keruba$ ", INIT_COMMAND),) if args.busybox_init else ()
            M4.require_digest(image, hashes[guest])
            raw, err, status = SMOKE["boot"](command, 25, folder, drive=drive)
            entry.update(qemu_status=status, serial_sha256=M4.digest(folder / "serial.bin"))
            if err or status:
                raise ValueError(f"QEMU exit {status}, stderr {err[:128]!r}")
            M4.require_digest(archive, record["archive_sha256"])
            M4.require_digest(image, entry["kernel_sha256"])
            (check_init if args.busybox_init else check)(guest, raw)
            entry["result"] = "pass"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("--linux-image", "--kernel", "--out"):
        parser.add_argument(name, type=Path, required=True)
    parser.add_argument("--busybox", type=Path, default=Path.home() / "keruba-oracle/m4-busybox/build/busybox")
    parser.add_argument("--busybox-init", action="store_true")
    args = parser.parse_args()
    out = args.out.resolve()
    if out.is_relative_to(ROOT):
        parser.error("choose a fresh directory outside the checkout")
    out.mkdir(mode=0o700)
    record = {"schema": "keruba-busybox-init/1" if args.busybox_init else "keruba-system-cpio/1",
              "boots": [], "result": "incomplete"}
    try:
        compare(args, out, record)
        record["result"] = "pass"
        print(("BusyBox init" if args.busybox_init else "System cpio /init script")
              + " matched on two Linux and two Keruba boots.")
        return 0
    except (OSError, ValueError, RuntimeError, M4.RunError, SMOKE["SmokeError"], subprocess.SubprocessError) as error:
        record.update(result="failure", detail=str(error))
        print(error, file=sys.stderr)
        return 1
    finally:
        (out / "manifest.json").write_text(json.dumps(record, indent=2) + "\n")


if __name__ == "__main__":
    sys.exit(main())
