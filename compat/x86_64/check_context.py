#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the x86 signal and preemption programs as children of ash on both kernels."""

import argparse
import json
from pathlib import Path
import re
import runpy
import stat
import subprocess

HERE = Path(__file__).resolve().parent
PARENT = runpy.run_path(str(HERE / "review.py"))
SMOKE = PARENT["SMOKE"]["CHECK"]
BUSY = PARENT["BUSY"]["CHECK"]
CPIO = PARENT["SHARED"]["CPIO"]
read = PARENT["SHARED"]["read"]
require, sha = PARENT["require"], PARENT["sha"]
PROGRAMS = ("signal", "signal-context", "preempt")
EXPECTED = (b"CONTEXT_BEGIN\r\nsignal-ok\r\nsignal=0\r\nsignal-context-ok\r\n"
            b"signal-context=0\r\npreempt-ok\r\npreempt=0\r\nCONTEXT_END\r\n")


def initramfs(run):
    script = ["#!/bin/sh", "echo CONTEXT_BEGIN"]
    for name in PROGRAMS:
        script += ["/" + name, "echo " + name + "=$?"]
    script += ["echo CONTEXT_END", "exec /bin/busybox poweroff -f", ""]
    ref = SMOKE["ref"]
    e = ref.Entry
    executable = stat.S_IFREG | 0o755
    busybox = (run / "guestbin/busybox").read_bytes()
    entries = [
        e("bin", stat.S_IFDIR | 0o755), e("dev", stat.S_IFDIR | 0o755),
        e("dev/console", stat.S_IFCHR | 0o600, major=5, minor=1),
        e("dev/null", stat.S_IFCHR | 0o666, major=1, minor=3),
        e("bin/sh", stat.S_IFLNK | 0o777, b"busybox"),
        e("bin/busybox", executable, busybox),
        e("init", executable, "\n".join(script).encode()),
    ]
    entries += [e(name, executable, (run / "probes/smoke" / (name + ".elf")).read_bytes())
                for name in PROGRAMS]
    return ref.pack_newc(entries), SMOKE["elf_info"](busybox, "busybox").entry


def check_output(raw, guest, cpus, size, entry):
    if guest == "keruba":
        SMOKE["check_keruba"](raw, size, entry, EXPECTED, cpus=cpus, status=None)
    else:
        CPIO["check"]("linux", raw, EXPECTED, x86=True)
        before = raw.partition(EXPECTED)[0]
        version = re.findall(BUSY["PRINTK"] + rb"Linux version ([^ ]+) ", before)
        online = re.findall(BUSY["PRINTK"] + rb"smp: Brought up 1 node, (\d+) CPUs?\r\n", before)
        require(version == [SMOKE["ref"].LINUX_VERSION.encode()] and online == [str(cpus).encode()],
                "wrong Linux release or online CPU count")


def compare(run, out, launch=None):
    """Use the verified comparison as the sole source of guest images and programs."""
    parent = read(run / "manifest.json")
    summary = PARENT["review"](run, parent)
    require(summary == read(run / "review.json"), "parent comparison changed")
    data, entry = initramfs(run)
    archive = out / "initramfs.cpio"
    if launch is not None:
        require(str(launch) == parent["qemu"]["path"] and sha(launch) == summary["qemu"]["sha256"],
                "use the same QEMU as the parent comparison")
        out.mkdir(mode=0o700, parents=True, exist_ok=False)
        archive.write_bytes(data)
    require(archive.read_bytes() == data, "different context archive")
    qemu = parent["qemu"]["path"]
    archive_digest = sha(archive)
    comparison_digest = sha(run / "review.json")
    results = {}
    for devices, image in (("serial", "image.Image"), ("network", "network.Image")):
        for cpus in range(1, 5):
            for guest, kernel in (("linux", run / "guestbin/bzImage"), ("keruba", run / image)):
                for iteration in (1, 2):
                    name = f"{devices}-{cpus}-{guest}-{iteration}"
                    folder = out / name
                    command = BUSY["command"](qemu, kernel, archive, cpus=cpus, accel=summary["accel"],
                                              network=devices == "network")
                    if launch is not None:
                        digest = summary["kernels"][image] if guest == "keruba" else summary["corpus"]["linux"]["sha256"]
                        require(sha(kernel) == digest and sha(archive) == archive_digest, f"{name} inputs changed")
                        folder.mkdir()
                        _, _, status = SMOKE["smoke"].boot(command, 30, folder)
                        (folder / "boot.json").write_text(json.dumps({"command": command, "status": status}) + "\n")
                    require(read(folder / "boot.json") == {"command": command, "status": 0}
                            and not (folder / "qemu-stderr.bin").read_bytes(), f"{name} boot or diagnostics")
                    check_output((folder / "serial.bin").read_bytes(), guest, cpus, len(data), entry)
                    results[name] = PARENT["GATE"]["artifact_hash"](folder)
    require(archive.read_bytes() == data and sha(run / "review.json") == comparison_digest,
            "inputs changed during the comparison")
    record = {"schema": "keruba-x86-context/1", "driver_sha256": sha(__file__),
              "comparison_sha256": comparison_digest, "archive_sha256": archive_digest,
              "expected_hex": EXPECTED.hex(), "boots": results}
    if launch is not None:
        (out / "review.json").write_text(json.dumps(record, indent=2, sort_keys=True) + "\n")
    else:
        require(read(out / "review.json") == record, "context evidence changed")
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--comparison", required=True, type=Path, help="successful check.py directory")
    parser.add_argument("--qemu", default=SMOKE["linux_x86"].DEFAULT_QEMU)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--out", type=Path)
    mode.add_argument("--review", type=Path)
    args = parser.parse_args()
    try:
        launch = None if args.review else PARENT["GATE"]["require_tool"](args.qemu)
        record = compare(args.comparison.resolve(), (args.out or args.review).resolve(), launch)
        print(f"Matched signal delivery, context restoration and preemption on {len(record['boots'])} boots")
    except (OSError, KeyError, TypeError, ValueError, RuntimeError, SMOKE["SmokeError"],
            BUSY["RunError"], subprocess.SubprocessError) as error:
        parser.exit(1, f"context comparison failed: {error}\n")


if __name__ == "__main__":
    main()
