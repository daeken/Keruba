#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Pass one journaled data volume from ARM to x86-64 and back, using private copies."""
import argparse
import json
from pathlib import Path
import runpy
import shlex
import stat
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "compat/ext4"))
import fixture
import test_root

REVIEW = runpy.run_path(str(ROOT / "compat/review-disk-check.py"))
GATE, DISK = REVIEW["GATE"], REVIEW["DRIVER"]
sha, require = GATE["sha"], REVIEW["require"]
X86 = DISK["X86"]
ARM = DISK["REF"]
SCHEMA = "keruba-ext4-cross-arch/1"
# (kernel, version of the data on entry, version on exit). Equal versions
# imply a read-only device as well as a read-only guest mount.
STAGES = {
    "arm": [("keruba", 0, 1), ("linux", 1, 1)],
    "x86": [("keruba", 1, 2), ("linux", 2, 3), ("keruba", 3, 3)],
    "return": [("linux", 3, 4), ("keruba", 4, 4)],
}


def verify(version):
    if not version:
        return ["[ ! -e /mnt/hard ]"]
    directory = "share" if version == 1 else "release"
    path = "/mnt/" + directory
    payload = "".join(line + "\\n" for line in ("arm-keruba", "x86-keruba", "x86-linux", "arm-linux")[:version])
    checks = [
        f"printf '{payload}' | cmp - {path}/relative",
        f'[ "$(readlink {path}/relative)" = ../hard ]',
        f'[ "$(stat -c %i {path}/data)" = "$(stat -c %i /mnt/hard)" ]',
        '[ "$(stat -c %h /mnt/hard)" = 2 ]', '[ "$(stat -c %a /mnt/hard)" = 640 ]',
        '[ "$(stat -c %s /mnt/sparse)" = 8196 ]',
        "dd if=/mnt/sparse bs=4096 count=2 2>/dev/null | cmp -n 8192 - /dev/zero",
        '[ "$(tail -c 4 /mnt/sparse)" = tail ]',
        f"echo '{ARM.BUSYBOX_SHA}  /mnt/arm.bin' | busybox sha256sum -c -",
    ]
    if version >= 2:
        checks += [f"echo '{X86['BUSYBOX_SHA']}  /mnt/x86.bin' | busybox sha256sum -c -"]
    return checks


def steps(before, after):
    readonly = before == after
    mount = "mount -n -t ext4 " + ("-o ro " if readonly else "") + "/dev/vda /mnt"
    commands = [mount] + verify(before)
    if readonly:
        commands += [
            "if (echo unexpected >/mnt/new) 2>/dev/null; then exit 91; fi",
            "[ ! -e /mnt/new ]",
        ]
    else:
        commands += {
            1: ["mkdir /mnt/share", "echo arm-keruba >/mnt/share/data", "chmod 640 /mnt/share/data",
                "ln /mnt/share/data /mnt/hard", "ln -s ../hard /mnt/share/relative",
                "printf tail | dd of=/mnt/sparse bs=4096 seek=2 2>/dev/null",
                "cp /bin/busybox /mnt/arm.bin"],
            2: ["mv /mnt/share /mnt/release", "echo x86-keruba >>/mnt/hard", "cp /bin/busybox /mnt/x86.bin"],
            3: ["echo x86-linux >>/mnt/release/relative"],
            4: ["echo arm-linux >>/mnt/release/data"],
        }[after]
        commands += ["sync"] + verify(after)
    return commands + ["umount /mnt"]


def archive(binary, x86, before, after):
    """Pass checks as a file so the input line stays short even with two hashes."""
    entries = DISK["SHELL"]["archive_entries"](binary, x86=x86)
    item = ARM.Entry
    script = ("#!/bin/sh\nset -ex\n" + "\n".join(steps(before, after)) + "\n").encode()
    entries += [item("mnt", stat.S_IFDIR | 0o755),
                item("dev/vda", stat.S_IFBLK | 0o600, major=DISK["VDA_MAJOR"], minor=0),
                item("exchange.sh", stat.S_IFREG | 0o755, script)]
    entries += [item("bin/" + name, stat.S_IFLNK | 0o777, b"busybox") for name in ("mount", "umount")]
    return ARM.pack_newc(entries)


def run(args, out):
    x86 = args.stage == "x86"
    require(bool(args.input) == (args.stage != "arm"), "only the first stage creates a fresh volume")
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    folder = out / "boots"
    folder.mkdir()
    image = folder / "data.img"
    pin = X86["LINUX_SHA"] if x86 else ARM.LINUX_IMAGE_SHA
    linux = args.linux_image or (X86["GUESTBIN"] / "bzImage" if x86 else test_root.LINUX)
    bb = args.busybox or (X86["GUESTBIN"] / "busybox" if x86 else fixture.BUSYBOX)
    qemu = GATE["require_tool"](args.qemu or (X86["DEFAULT_QEMU"] if x86 else "qemu-system-aarch64"))
    copy = GATE["snapshot"]
    record = {"schema": SCHEMA, "stage": args.stage, "accel": args.accel if x86 else "tcg",
              "native_tools": fixture.use_native(x86), "driver": sha(__file__), "emulator": sha(qemu),
              "linux": copy(linux.expanduser(), out / "linux.Image", pin),
              "keruba": copy(args.kernel.expanduser(), out / "kernel.Image"), "boots": []}
    record["busybox"] = copy(bb.expanduser(), out / "busybox", X86["BUSYBOX_SHA"] if x86 else ARM.BUSYBOX_SHA)
    binary = (out / "busybox").read_bytes()
    if args.input:
        digest = copy(args.input.expanduser(), image)
    else:
        digest = fixture.create(image, journal=True, empty=True, inodes=4096)
    for i, (guest, before, after) in enumerate(STAGES[args.stage]):
        name = f"{i}-{guest}"
        initrd = folder / (name + ".cpio")
        initrd.write_bytes(archive(binary, x86, before, after))
        kernel = out / REVIEW["KERNELS"][guest]
        argv = DISK["fixture_command"](qemu, kernel, initrd, image, cpus=4, readonly=before == after,
                                       x86=x86, accel=args.accel)
        (folder / (name + ".command.txt")).write_text(shlex.join(map(str, argv)) + "\n")
        actions = ["/bin/sh /exchange.sh"]
        data = test_root.shell_input(actions)
        (folder / (name + ".stdin")).write_bytes(data)
        require(sha(image) == digest, "image changed between guests")
        test_root.boot(argv, actions, folder / (name + ".serial.log"), folder / (name + ".stderr.log"), 90)
        (folder / (name + ".e2fsck.log")).write_text(fixture.check(image, x86=x86))
        current = sha(image)
        require((digest == current) == (before == after), f"{name} disk change")
        record["boots"].append({"name": name, "before": digest, "after": current})
        digest = current
        print(args.stage, name, "clean", digest, flush=True)
    record["artifacts"] = GATE["artifact_hash"](folder)
    (out / "manifest.json").write_text(json.dumps(record, indent=2, sort_keys=True) + "\n")


def review(parent):
    stages = {}
    previous = None
    arm_kernel = None
    for stage, plan in STAGES.items():
        x86 = stage == "x86"
        out = parent / stage
        folder = out / "boots"
        data = REVIEW["load"](out / "manifest.json")
        require(data["schema"] == SCHEMA and data["driver"] == sha(__file__) and data["stage"] == stage
                and data["artifacts"] == GATE["artifact_hash"](folder), "changed exchange")
        require(data["linux"] == sha(out / "linux.Image") == (X86["LINUX_SHA"] if x86 else ARM.LINUX_IMAGE_SHA)
                and data["keruba"] == sha(out / "kernel.Image"), "kernel binding")
        if not x86:
            arm_kernel = arm_kernel or data["keruba"]
            require(data["keruba"] == arm_kernel, "different ARM kernels")
        profile = REVIEW["X86Profile"](data["accel"], data["native_tools"]) if x86 else None
        binary = (out / "busybox").read_bytes()
        require(sha(out / "busybox") == data["busybox"] == (X86["BUSYBOX_SHA"] if x86 else ARM.BUSYBOX_SHA),
                "wrong BusyBox")
        origins = set()
        for i, ((guest, before, after), item) in enumerate(zip(plan, data["boots"], strict=True)):
            name = f"{i}-{guest}"
            require(item["name"] == name and (previous is None or previous == item["before"])
                    and (item["after"] == item["before"]) == (before == after), "broken disk handoff")
            require((folder / (name + ".stdin")).read_bytes() == test_root.shell_input(["/bin/sh /exchange.sh"])
                    and (folder / (name + ".cpio")).read_bytes() == archive(binary, x86, before, after),
                    "different file checks")
            boot = REVIEW["Boot"](name, guest, "data.img", root=False, readonly=before == after)
            REVIEW["review_boot"](folder, "exchange", boot, 4, origins, x86=profile)
            require(not (folder / (name + ".stderr.log")).read_bytes(), "unexpected QEMU diagnostic")
            previous = item["after"]
        require(sha(folder / "data.img") == previous, "final volume changed")
        stages[stage] = data
    return {"schema": SCHEMA, "cpus": 4, "stages": stages, "final_sha256": previous}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    which = parser.add_mutually_exclusive_group(required=True)
    which.add_argument("--stage", choices=STAGES)
    which.add_argument("--review", type=Path, help="directory with all three completed stages")
    parser.add_argument("--out", type=Path, help="new directory for this stage")
    parser.add_argument("--kernel", type=Path)
    parser.add_argument("--input", type=Path, help="previous stage's boots/data.img")
    parser.add_argument("--busybox", type=Path)
    parser.add_argument("--linux-image", type=Path)
    parser.add_argument("--qemu")
    parser.add_argument("--accel", choices=("kvm", "tcg"), default=X86["DEFAULT_ACCEL"])
    args = parser.parse_args()
    if args.stage and (not args.out or not args.kernel):
        parser.error("a stage requires --out and --kernel")
    try:
        if args.review:
            print(json.dumps(review(args.review.resolve()), sort_keys=True, indent=2))
        else:
            run(args, args.out.expanduser().resolve())
    except (OSError, KeyError, ValueError, TypeError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f"cross-architecture disk check failed: {exc}\n")


if __name__ == "__main__":
    main()
