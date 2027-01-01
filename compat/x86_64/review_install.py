#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Review the retained x86-64 installer and SSH disk exchange captures."""

from hashlib import sha256
import json
from pathlib import Path
import re
import runpy
import shlex
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
INSTALL = runpy.run_path(str(ROOT / "scripts/linux_install.py"))
DISK = runpy.run_path(str(ROOT / "compat/review-disk-check.py"))
SSH_DISK = runpy.run_path(str(ROOT / "compat/dropbear/run-ssh-disk.py"))
SSH = SSH_DISK["SSH"]
PROFILE = INSTALL["X86"]
SHA = SSH["sha"]
REQUIRE = DISK["require"]
SERIAL_LIMIT = 4 * 1024 * 1024
SSH_FILES = {
    "e2fsck.log", "qemu-stderr.log", "serial.log", "stdout.bin", "stderr.bin",
    "ssh-poweroff-stdout.bin", "ssh-poweroff-stderr.bin",
}
SSH_SOURCES = (
    "compat/disk_shutdown.py",
    "compat/dropbear/run-ssh-disk.py", "compat/dropbear/run-ssh-reference.py",
    "scripts/linux_ssh.py", "scripts/linux_disk.py", "compat/ext4/fixture.py",
)


def artifact(folder, name):
    path = folder / name
    REQUIRE(path.is_file() and not path.is_symlink(), f"missing regular capture file {name}")
    return path


def checked_hash(value):
    REQUIRE(isinstance(value, str) and bool(re.fullmatch(r"[0-9a-f]{64}", value)), "invalid capture digest")
    return value


def read_manifest(out, schema, cpus, accel, kernel_sha):
    REQUIRE(type(cpus) is int and 1 <= cpus <= 4 and accel in ("kvm", "tcg"), "invalid x86-64 profile")
    path = artifact(out, "manifest.json")
    data = path.read_bytes()
    manifest = json.loads(data)
    REQUIRE(manifest["schema"] == schema and manifest["result"] == "pass"
            and type(manifest["cpus"]) is int and manifest["cpus"] == cpus,
            "manifest does not describe a successful boot set for this CPU count")
    return manifest, {
        "manifest_sha256": sha256(data).hexdigest(), "arch": "x86_64", "cpus": cpus, "accel": accel,
        "kernel_sha256": checked_hash(kernel_sha), "linux_sha256": PROFILE["LINUX_SHA"],
        "busybox_sha256": PROFILE["BUSYBOX_SHA"],
    }


def original_paths(argv):
    qemu = Path(argv[0])
    kernel = Path(argv[argv.index("-kernel") + 1])
    block = json.loads(argv[argv.index("-blockdev") + 1])
    disk = Path(block["file"]["filename"])
    REQUIRE(all(path.is_absolute() for path in (qemu, kernel, disk)), "missing absolute launch input paths")
    return qemu, kernel, disk


def disk_change(record, previous, guest, kernel_sha, readonly, *, changed=False):
    expected = PROFILE["LINUX_SHA"] if guest == "linux" else kernel_sha
    before, after = (checked_hash(record[key]) for key in ("before", "after"))
    REQUIRE(record["kernel_sha256"] == expected and before == previous, "kernel digest or disk hash chain differs")
    REQUIRE((not readonly or after == before) and (not changed or after != before), "unexpected disk change")
    return {"guest": guest, "before": before, "after": after, "read_only": readonly}


def final_disk(path, observed, size=None):
    REQUIRE(SHA(path) == observed and (size is None or path.stat().st_size == size), "final disk differs from capture")
    with path.open("rb") as image:
        image.seek(1024)
        superblock = image.read(1024)
    REQUIRE(len(superblock) == 1024 and superblock[0x38:0x3c] == b"\x53\xef\x01\x00"
            and int.from_bytes(superblock[0x5c:0x60], "little") & 4  # compatible: journal
            and not int.from_bytes(superblock[0x60:0x64], "little") & 4, "disk is missing a clean ext4 journal")


def fsck(path):
    text = path.read_text()
    lines = text.splitlines()
    copy = lines[-1].partition(":")[0] if lines else None
    REQUIRE(copy in ("./image", "/tmp/image"), "unexpected e2fsck target")
    DISK["check_fsck"](text, copy=copy)
    return SHA(path)


def serial(path):
    REQUIRE(path.stat().st_size <= SERIAL_LIMIT, "serial capture exceeds size limit")
    data = path.read_bytes()
    lower = data.lower()
    REQUIRE(not any(error in lower for error in (
        b"kernel panic", b"oops:", b"bug:", b"keruba boot refused", b"keruba disk shutdown errno",
        b"keruba block timeout",
    )), "serial capture contains a guest failure")
    return data


def review_install(out: Path, kernel_sha: str, cpus: int, accel: str):
    """Check three installation boots and four compressed-tree exchange boots."""
    out = out.expanduser().resolve(strict=True)
    manifest, report = read_manifest(out, "keruba-install/1", cpus, accel, kernel_sha)
    size = manifest["size_mib"]
    REQUIRE(manifest["arch"] == "x86_64" and manifest["busybox_sha256"] == PROFILE["BUSYBOX_SHA"]
            and type(size) is int and 16 <= size <= 512, "invalid installer profile")
    archive = artifact(out, "install.cpio").read_bytes()
    archive_sha = sha256(archive).hexdigest()
    REQUIRE(archive_sha == manifest["archive_sha256"], "installer initramfs digest differs")
    unpack = runpy.run_path(str(ROOT / "compat/shell/test_shell.py"))["unpack_newc"]
    busybox = unpack(archive)["bin/busybox"][3]
    REQUIRE(sha256(busybox).hexdigest() == PROFILE["BUSYBOX_SHA"]
            and archive == INSTALL["DRIVER"]["archive"](busybox, x86=True), "installer initramfs differs from fixture")

    verify = INSTALL["verify_commands"](PROFILE["BUSYBOX_SHA"])
    install = (
        ("install", "keruba", INSTALL["INSTALL"], False),
        ("keruba", "keruba", verify + INSTALL["WRITE"], False),
        ("linux", "linux", verify + INSTALL["READ_ONLY"], True),
    )
    exchange = (
        ("keruba-pack", "keruba", INSTALL["PACK"], False),
        ("linux-repack", "linux", INSTALL["REPACK"], False),
        ("keruba-deploy", "keruba", INSTALL["DEPLOY"], False),
        ("linux-inspect", "linux", INSTALL["INSPECT"], True),
    )
    boots, paths = {}, {}
    previous = checked_hash(manifest["empty_sha256"])
    original = None
    for folder, stages, records in (
        (out, install, manifest["boots"]), (out / "archive", exchange, manifest["archive_boots"]),
    ):
        REQUIRE(folder.is_dir() and not folder.is_symlink() and set(records) == {row[0] for row in stages},
                "missing or unexpected installer stage")
        for name, guest, steps, readonly in stages:
            with_initrd = name == "install"
            record = records[name]
            REQUIRE(record["initrd"] is with_initrd and record["read_only"] is readonly,
                    "installer boot source or access mode differs")
            saved = disk_change(record, previous, guest, kernel_sha, readonly,
                                changed=with_initrd or (stages is exchange and not readonly))
            argv = shlex.split(artifact(folder, name + ".command.txt").read_text())
            qemu, kernel, disk = original_paths(argv)
            if original is None:
                original = disk.parent
            disk_dir = original if stages is install else original / "archive"
            REQUIRE(qemu == paths.setdefault("qemu", qemu) and kernel == paths.setdefault(guest, kernel),
                    "inconsistent installer tool or kernel path")
            expected = INSTALL["DRIVER"]["fixture_command"](
                str(qemu), kernel, original / "install.cpio" if with_initrd else None,
                disk_dir / "root.img", cpus=cpus, root=not with_initrd, readonly=readonly, x86=True, accel=accel,
            )
            REQUIRE(argv == expected, f"{name}: installer launch profile differs")
            marker = f"INSTALL-OK-{name}"
            steps = steps + [f'[ "$(nproc)" = {cpus} ]', f"echo {marker}"]
            REQUIRE(artifact(folder, name + ".stdin").read_bytes() == INSTALL["test_root"].shell_input(steps),
                    f"{name}: installer commands differ")
            raw = serial(artifact(folder, name + ".serial.log"))
            output = {marker.encode(), b"ROOT-TEST-PASS", b"ROOT-STATUS:0"}
            lines = raw.replace(b"\r", b"").splitlines()
            REQUIRE([line for line in lines if line in output] == [marker.encode(), b"ROOT-TEST-PASS", b"ROOT-STATUS:0"],
                    f"{name}: missing or misordered installer result")
            boot = DISK["Boot"](name, guest, "root.img", root=not with_initrd, readonly=readonly)
            DISK["check_serial"](raw, boot, "install")
            DISK["review_x86"](raw, boot, cpus)
            REQUIRE(not artifact(folder, name + ".stderr.log").stat().st_size, f"{name}: unexpected QEMU stderr")
            boots[name] = {**saved, "initrd": with_initrd, "serial_sha256": sha256(raw).hexdigest(),
                           "fsck_sha256": fsck(artifact(folder, name + ".e2fsck.log"))}
            previous = saved["after"]
        final_disk(artifact(folder, "root.img"), previous, size << 20)
        if stages is install:
            REQUIRE(previous == manifest["root_sha256"], "installed root digest differs")
    return {**report, "schema": "keruba-x86-install-review/1", "size_mib": size, "boots": boots,
            "install_archive_sha256": archive_sha, "root_sha256": manifest["root_sha256"],
            "archive_root_sha256": previous}


def review_ssh_disk(out: Path, kernel_sha: str, cpus: int, accel: str):
    """Check four SSH disk boots without retaining any SSH archive or client arguments."""
    out = out.expanduser().resolve(strict=True)
    manifest, report = read_manifest(out, "keruba-ssh-disk/1", cpus, accel, kernel_sha)
    REQUIRE(manifest["source_sha256"] == {name: SHA(ROOT / name) for name in SSH_SOURCES},
            "SSH disk driver sources differ from the capture")
    pinned = {"busybox": PROFILE["BUSYBOX_SHA"], "dropbear": PROFILE["DROPBEAR_SHA"],
              "dropbearkey": PROFILE["DROPBEARKEY_SHA"]}
    REQUIRE({name: entry["sha256"] for name, entry in manifest["binaries"].items()} == pinned,
            "SSH guest binaries differ from the x86-64 pins")
    stages = (("keruba-create", "keruba", "create", False), ("linux-append", "linux", "append", False),
              ("keruba-inspect", "keruba", "inspect", True), ("linux-inspect", "linux", "inspect", True))
    names = {stage[0] for stage in stages}
    REQUIRE(set(manifest["boots"]) == names and {path.name for path in out.iterdir()} == names | {"manifest.json", "data.img"},
            "missing or unexpected SSH disk evidence")
    previous = manifest["boots"]["keruba-create"]["before"]
    boots, paths, archives = {}, {}, {}
    for name, guest, phase, readonly in stages:
        folder = out / name
        record = manifest["boots"][name]
        REQUIRE(record["phase"] == phase and record["result"] == "pass", f"{name}: missing successful SSH phase")
        saved = disk_change(record, previous, guest, kernel_sha, readonly, changed=not readonly)
        archive = record["archive"]
        REQUIRE(type(archive["bytes"]) is int and archive["bytes"] > 0, f"{name}: invalid SSH archive length")
        identity = (checked_hash(archive["sha256"]), archive["bytes"])
        REQUIRE(identity == archives.setdefault(readonly, identity), f"{name}: paired SSH archive differs")

        argv = record["qemu_argv"]
        qemu, kernel, disk = original_paths(argv)
        ssh = record["ssh"]["path"]
        REQUIRE(qemu == paths.setdefault("qemu", qemu) and disk == paths.setdefault("disk", disk)
                and kernel == paths.setdefault(guest, kernel) and ssh == paths.setdefault("ssh", ssh)
                and Path(ssh).is_absolute() and disk.name == "data.img" and str(qemu) == record["qemu"]["path"],
                f"{name}: SSH launch inputs differ")
        network = argv[argv.index("-netdev") + 1]
        port = re.search(r",hostfwd=tcp:127\.0\.0\.1:([1-9][0-9]{0,4})-10\.0\.2\.15:22$", network)
        REQUIRE(port is not None, f"{name}: missing local forwarded SSH port")
        port = int(port[1])
        expected = PROFILE["qemu_command"](
            str(qemu), kernel, "<private-temp>/initramfs.cpio", cpus=cpus, accel=accel, network=True,
            serial=disk.parent / name / "serial.log", port=port, disk=disk, readonly=readonly,
        )
        REQUIRE(argv == expected, f"{name}: SSH guest launch profile differs")
        REQUIRE(record["ssh_argv"] == SSH["ssh_command"](
            ssh, port, "<private-temp>/client", f"<private-temp>/known_hosts-{port}"
        ), f"{name}: SSH client profile or redaction differs")

        REQUIRE(folder.is_dir() and not folder.is_symlink() and {path.name for path in folder.iterdir()} == SSH_FILES,
                f"{name}: unexpected SSH capture files")
        evidence = {filename: SHA(artifact(folder, filename)) for filename in SSH_FILES}
        REQUIRE(evidence == record["evidence_sha256"], f"{name}: SSH capture digests differ")
        case = SSH_DISK["exchange"](phase, cpus)
        REQUIRE(type(record["status"]) is int, f"{name}: missing remote exit status")
        observed = SimpleNamespace(returncode=record["status"], stdout=(folder / "stdout.bin").read_bytes(),
                                   stderr=(folder / "stderr.bin").read_bytes())
        SSH["compare"](observed, case)
        REQUIRE(record["input_sha256"] == sha256(case.input).hexdigest()
                and record["output_sha256"] == evidence["stdout.bin"], f"{name}: SSH stream digest differs")

        power = record["poweroff"]
        REQUIRE(power["graceful"] is True and power["qemu_status"] == 0 and record["qemu_exit_before_cleanup"] == 0
                and record["qemu_exit"] == 0 and not (folder / "qemu-stderr.log").stat().st_size,
                f"{name}: missing clean QEMU shutdown")
        raw = serial(folder / "serial.log")
        lines = raw.replace(b"\r", b"").splitlines()
        end = b"Keruba power down" if guest == "keruba" else b"reboot: Power down"
        requested = b"KERUBA-SSH v1 poweroff requested"
        ready = raw.find(SSH_DISK["CONSOLE"]["READY"])
        REQUIRE(lines and lines[-1].endswith(end) and 0 <= ready < raw.find(requested) and raw.count(requested) == 1,
                f"{name}: missing Dropbear readiness or poweroff evidence")
        if guest == "keruba":
            DISK["review_x86"](raw, DISK["Boot"](name, guest, "data.img", root=False, readonly=readonly), cpus)
        fsck(folder / "e2fsck.log")
        boots[name] = {**saved, "phase": phase, "serial_sha256": evidence["serial.log"],
                       "fsck_sha256": evidence["e2fsck.log"],
                       "input_bytes": len(case.input), "input_sha256": record["input_sha256"],
                       "output_bytes": len(observed.stdout), "output_sha256": evidence["stdout.bin"]}
        previous = saved["after"]
    REQUIRE(archives[False][0] != archives[True][0], "read-only and writable SSH archive hashes agree")
    final_disk(artifact(out, "data.img"), previous)
    return {**report, "schema": "keruba-x86-ssh-disk-review/1", "boots": boots, "data_sha256": previous,
            "dropbear_sha256": pinned["dropbear"], "dropbearkey_sha256": pinned["dropbearkey"]}
