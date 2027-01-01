#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare a single initramfs on two Linux boots and two Keruba boots."""
import argparse
from functools import partial
import json
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
check_poweroff = runpy.run_path(str(HERE / "serial_check.py"))["check_poweroff"]
SMOKE = runpy.run_path(str(ROOT / "scripts/linux_smoke.py"))
M4 = SMOKE["reference"]
X86 = runpy.run_path(str(ROOT / "scripts/linux_x86.py"))
INIT = HERE / "simple-init.sh"
EXPECTED = b"START_ASH\r\n10000\r\nLAST_ASH\r\n"
NAME_SCRIPT = HERE / "task-names.sh"
NAME_PROGRAMS = {"test/init": "task-name", "test/execat-groups": "execat-groups", "helper": "execat-helper"}
NAME_EXPECTED = b"TASK_BEGIN\r\ntask-name-ok\r\nname=0\r\nexecat-groups-ok\r\nexec=0\r\nTASK_END\r\n"


def task_archive(probes, busybox):
    e = M4.Entry
    entries = [e(name, stat.S_IFDIR | 0o755) for name in ("test", "dev", "bin")]
    entries += [
        e("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        e("dev/null", stat.S_IFCHR | 0o666, major=1, minor=3),
        e("bin/sh", stat.S_IFLNK | 0o777, b"busybox"),
        e("bin/busybox", stat.S_IFREG | 0o755, busybox.read_bytes()),
        e("init", stat.S_IFREG | 0o755, NAME_SCRIPT.read_bytes()),
    ]
    entries.extend(e(path, stat.S_IFREG | 0o755, (probes / (program + ".elf")).read_bytes())
                   for path, program in NAME_PROGRAMS.items())
    return M4.pack_newc(entries)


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


def check(guest, raw, expected=EXPECTED, *, x86=False):
    # Preserve bytes between the markers, including every CR and LF.
    lines = expected.splitlines()
    if raw.count(lines[0]) != 1 or raw.count(lines[-1]) != 1 or raw.count(expected) != 1:
        raise ValueError(f"{guest} script output differs")
    before, _, tail = raw.partition(expected)
    if guest == "keruba":
        prefix = (rb"Keruba x86_64 / PVH 0x[0-9a-f]+\n"
                  rb"Keruba initrd 0x[0-9a-f]+\.\.0x[0-9a-f]+, 16384 frames\n"
                  rb"Keruba CPL3") if x86 else SMOKE["BOOT"] + rb"Keruba EL0"
        if not re.fullmatch(prefix + rb" /init entry=0x[0-9a-f]+ sp=0x[0-9a-f]+\n", before):
            raise ValueError("unexpected Keruba startup")
    elif not re.search(rb"Run /init as init process\r\n$", before):
        raise ValueError("unexpected Linux transport")
    check_poweroff(guest, raw, tail)


def check_names(guest, raw, *, x86=False):
    check(guest, raw, NAME_EXPECTED, x86=x86)


INIT_COMMAND = b"cd /proc/1;cat comm cmdline;echo;readlink exe;tty;echo $0;exit\n"
INIT_EXPECTED = b"\r\ninit\r\ninit\x00\x00\r\n/bin/busybox\r\n/dev/ttyAMA0\r\n-/bin/sh\r\n"


def check_init(guest, raw, *, expected=INIT_EXPECTED):
    prompt = b"keruba$ "
    observed = prompt + INIT_COMMAND[:-1] + expected
    if raw.count(prompt) != 1 or raw.count(observed) != 1:
        raise ValueError(f"{guest} BusyBox init identity, login shell or serial output differs")
    check_poweroff(guest, raw, raw.split(observed, 1)[1])


def check_guest_output(entry, guest, validate, raw):
    """Keep the first failed boot and separate a bad reference from a mismatch."""
    try:
        validate(guest, raw)
    except (M4.RunError, ValueError) as error:
        outcome = "reference-error" if guest == "linux" else "mismatch"
        entry.update(result=outcome, detail=str(error))
        raise ValueError(f"{entry['name']} {outcome}: {error}") from error
    entry["result"] = "pass"


def compare(args, out, record, login):
    linux = args.linux_image.resolve()
    busybox = args.busybox.resolve()
    M4.require_digest(linux, X86["LINUX_SHA"] if args.x86_64 else M4.LINUX_IMAGE_SHA)
    record["busybox_sha256"] = M4.require_digest(busybox, X86["BUSYBOX_SHA"] if args.x86_64 else M4.BUSYBOX_SHA)
    drive = ()
    if login is not None:
        command, expected, validate = login
        drive = ((b"keruba$ ", command),)
        (out / "commands.ash").write_bytes(command)
        (out / "expected.bin").write_bytes(expected)
        record.update(inittab_sha256=M4.digest(HERE / "inittab"),
                      profile_sha256=M4.digest(HERE / "profile"),
                      command_hex=command.hex(), expected_hex=expected.hex())
    elif args.task_probes:
        record.update(init_sha256=M4.digest(NAME_SCRIPT), expected_hex=NAME_EXPECTED.hex(),
                      programs={name: M4.digest(args.task_probes / (name + ".elf"))
                                for name in NAME_PROGRAMS.values()})
        validate = partial(check_names, x86=args.x86_64)
    else:
        record["init_sha256"] = M4.digest(INIT)
        validate = partial(check, x86=args.x86_64)
    qemu = M4.tool_record(M4.tool(args.qemu), ["--version"])
    if not args.x86_64 and qemu["version"].split()[:4] != ["QEMU", "emulator", "version", M4.QEMU_VERSION]:
        raise ValueError("unexpected QEMU")
    record["qemu"] = qemu
    archive = out / "initramfs.cpio"
    if login is not None:
        launcher = ROOT / "scripts/linux_shell.py"
        record["launcher_sha256"] = M4.digest(launcher)
        subprocess.run([sys.executable, "-B", str(launcher), "--busybox", str(busybox),
                        "--pack-only", "--archive-out", str(archive), *(["--x86_64"] if args.x86_64 else [])],
                       check=True, timeout=30)
        M4.require_digest(HERE / "inittab", record["inittab_sha256"])
        M4.require_digest(HERE / "profile", record["profile_sha256"])
        M4.require_digest(launcher, record["launcher_sha256"])
    elif args.task_probes:
        archive.write_bytes(task_archive(args.task_probes, busybox))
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
            if args.x86_64:
                command = X86["qemu_command"](qemu["path"], image, archive, accel=args.accel)
                command[-1] = command[-1].replace(" quiet ", " ")
            else:
                command = M4.qemu_command(qemu["path"], image, archive)
            entry = {"name": folder.name, "kernel_sha256": hashes[guest], "qemu_argv": command}
            record["boots"].append(entry)
            M4.require_digest(image, hashes[guest])
            raw, err, status = SMOKE["boot"](command, 25, folder, drive=drive)
            entry.update(qemu_status=status, serial_sha256=M4.digest(folder / "serial.bin"))
            if err or status:
                raise ValueError(f"QEMU exit {status}, stderr {err[:128]!r}")
            M4.require_digest(archive, record["archive_sha256"])
            M4.require_digest(image, entry["kernel_sha256"])
            check_guest_output(entry, guest, validate, raw)


def main(*, metadata=None):
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("--linux-image", "--kernel", "--out"):
        parser.add_argument(name, type=Path, required=True)
    X86["options"](parser)
    parser.add_argument("--busybox", type=Path)
    parser.add_argument("--qemu")
    if metadata is None:
        mode = parser.add_mutually_exclusive_group()
        mode.add_argument("--busybox-init", action="store_true")
        mode.add_argument("--task-probes", type=Path, help="reuse the ELF files from linux_smoke.py --pty-exec")
    args = parser.parse_args()
    X86["defaults"](parser, args)
    args.qemu = args.qemu or "qemu-system-aarch64"
    args.busybox = args.busybox or Path.home() / "keruba-oracle/m4-busybox/build/busybox"
    out = args.out.resolve()
    if out.is_relative_to(ROOT):
        parser.error("choose a fresh directory outside the checkout")
    out.mkdir(mode=0o700)
    if metadata is not None:
        schema, login = "shell-metadata/2", metadata
    elif args.busybox_init:
        expected = INIT_EXPECTED.replace(b"ttyAMA0", b"ttyS0") if args.x86_64 else INIT_EXPECTED
        schema, login = "busybox-init/1", (INIT_COMMAND, expected, partial(check_init, expected=expected))
    else:
        schema, login = ("task-names/1" if args.task_probes else "system-cpio/1"), None
    record = {"schema": "keruba-" + schema, "boots": [], "result": "incomplete"}
    try:
        compare(args, out, record, login)
        record["result"] = "pass"
        print(schema.split("/")[0], "matched on two Linux and two Keruba boots.")
        return 0
    except (OSError, ValueError, RuntimeError, M4.RunError, SMOKE["SmokeError"], subprocess.SubprocessError) as error:
        record.update(result="failure", detail=str(error))
        print(error, file=sys.stderr)
        return 1
    finally:
        (out / "manifest.json").write_text(json.dumps(record, indent=2) + "\n")


if __name__ == "__main__":
    sys.exit(main())
