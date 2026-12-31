#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run or independently recheck the q35 userspace and device comparisons."""
import argparse
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SHARED = runpy.run_path(str(ROOT / "compat/review-linux-check.py"))
GATE = runpy.run_path(str(ROOT / "scripts/linux_disk_check.py"))
M4 = SHARED["M4"]
X86 = SHARED["CPIO"]["X86"]
sha = GATE["sha"]
require = SHARED["require"]
SCHEMA = "keruba-x86-comparison/1"
KERNELS = {
    "image.Image": [],
    "disk.Image": ["--disk"],
    "network.Image": ["--network"],
    "network-disk.Image": ["--network", "--disk"],
}
SHELL_CASES = ("system-cpio", "busybox-init", "task-names", "shell-metadata")


def fingerprints():
    kernels = SHARED["CHECK"]["inputs"](True)
    kernels.update(GATE["fingerprint"](["kernel/linux/linker-x86_64.ld"]))
    harness = SHARED["CHECK"]["harness"](True, True)
    harness.update(GATE["fingerprint"]([
        "compat/x86_64/artifacts.sha256", "compat/x86_64/check.py", "compat/x86_64/review.py",
        "compat/x86_64/check_busybox.py", "compat/x86_64/check_smoke.py",
        "compat/x86_64/linux_tcg_serial.py", "compat/disk_shutdown.py",
        "compat/x86_64/review_busybox.py", "compat/x86_64/review_smoke.py",
        "compat/x86_64/review_install.py", "compat/x86_64/m4/**/*", "compat/x86_64/smoke/**/*",
        "compat/x86_64/smp/**/*", "compat/review-linux-check.py", "compat/ext4/fixture.py",
        "compat/ext4/guest_profile.py", "compat/ext4/test_root.py", "scripts/linux_disk.py",
        "scripts/linux_install.py", "scripts/linux_disk_check.py",
    ]))
    return {"kernel_sources": GATE["mapping_hash"](kernels), "test_sources": GATE["mapping_hash"](harness)}


def plan(out, qemu, accel, stress):
    """Only paths inside the capture are passed as guest inputs."""
    linux = out / "guestbin/bzImage"
    image, net = out / "image.Image", out / "network.Image"
    disk, combined = out / "disk.Image", out / "network-disk.Image"
    probes, archive = out / "probes", out / "archive.cpio"
    profile = ["--qemu", qemu, "--accel", accel]
    bb = ["--busybox", out / "guestbin/busybox"]
    serial = ["--x86_64", *profile, *bb]
    pair = [*serial, "--kernel", image, "--linux-image", linux]
    ssh = [*serial, "--dropbear", out / "guestbin/dropbear", "--dropbearkey", out / "guestbin/dropbearkey"]
    steps = {}

    def add(name, script, args, *, files=True):
        path = script if script.startswith("scripts/") else "compat/" + script
        argv = [sys.executable, "-B", path, *args]
        if files:
            argv += ["--out", out / name]
        require(name not in steps, "duplicate comparison")
        steps[name] = {"argv": list(map(str, argv)), "files": files}

    for cpus in range(1, 5):
        for network in (False, True):
            suffix = f"-{cpus}cpu" if cpus > 1 else ""
            prefix = "network-" if network else ""
            opts = [*profile, "--cpus", cpus, "--kernel", net if network else image]
            if network:
                opts.append("--network")
            add(prefix + "guest" + suffix, "x86_64/check_smoke.py",
                [*opts, *bb, "--built", probes, *(["--linux", linux] if cpus > 1 else [])])
            add(prefix + "paired" + suffix, "x86_64/check_busybox.py",
                [*opts, "--linux", linux, "--archive", archive])
    add("system-cpio", "shell/test_cpio.py", pair)
    add("busybox-init", "shell/test_cpio.py", [*pair, "--busybox-init"])
    add("task-names", "shell/test_cpio.py", [*pair, "--task-probes", probes / "smoke"])
    add("shell-metadata", "shell/test_metadata.py", pair)
    for name, flag, kernel in (("linux", "--linux-image", linux), ("keruba", "--kernel", image)):
        add("shell-" + name, "shell/test_shell.py", [*serial, flag, kernel], files=False)
        if stress:
            add("immediate-" + name, "shell/test_immediate.py",
                [*serial, flag, kernel, "--cpus", 4, "--iterations", 500])
    add("ssh", "dropbear/run-ssh-pair.py", [*ssh, "--keruba", net, "--linux", linux])
    add("ssh-shell", "dropbear/test_linux_ssh.py",
        ["-v", *ssh, "--kernel", net, "--disk-kernel", combined, "--cpus", 4], files=False)
    for cpus in (1, 4):
        for guest, kernel in (("linux", linux), ("keruba", net)):
            prefix = "concurrent" if cpus == 1 else "concurrent-smp"
            add(prefix + "-" + guest, "dropbear/test_concurrent.py", [*ssh, "--kernel", kernel, "--cpus", cpus])
    add("ssh-series", "dropbear/run-ssh-series.py", [*ssh, "--kernel", net, "--cpus", 4, "--count", 25])
    add("ssh-disk", "dropbear/run-ssh-disk.py", [*ssh, "--kernel", combined, "--cpus", 4, "--linux-image", linux])
    for cpus in (1, 4):
        add(f"install-{cpus}cpu", "scripts/linux_install.py",
            [*serial, "--kernel", disk, "--cpus", cpus, "--linux-image", linux, "--check-archive"])
    return steps


def guest_pins():
    return {name: digest for digest, name in
            (line.split() for line in (HERE / "artifacts.sha256").read_text().splitlines())}


def prepare(out, args):
    snapshot = GATE["snapshot"]
    (out / "guestbin").mkdir()
    for name, digest in guest_pins().items():
        dest = out / "guestbin" / name
        snapshot(args.guestbin.expanduser() / name, dest, digest)
        if name == "dropbearkey":
            dest.chmod(0o500)
    (out / "probes").mkdir()
    for group in ("smoke", "smp"):
        target = out / "probes" / group
        if args.built:
            target.mkdir()
            source = args.built.expanduser() / group
            builder = runpy.run_path(str(HERE / group / "build.py"))
            for name in builder["PROBES" if group == "smp" else "PROGRAMS"]:
                path = source / f"{name}.elf"
                snapshot(path, target / path.name)
        else:
            subprocess.run([sys.executable, "-B", HERE / group / "build.py", "--out", target],
                           cwd=ROOT, check=True)
    if args.archive:
        archive = args.archive.expanduser()
    else:
        builder = runpy.run_path(str(HERE / "m4/build.py"))
        archive = builder["build"](out / "archive", busybox=out / "guestbin/busybox",
                                   busybox_source=args.busybox_source.expanduser())
    arch_sha = snapshot(archive, out / "archive.cpio")
    kernels = {}
    for name, flags in KERNELS.items():
        print(f"Building {name}", flush=True)
        command = ["bash", "scripts/linux_build.sh", "--x86_64", *flags]
        built = subprocess.check_output(command, text=True, cwd=ROOT).splitlines()[-1]
        kernels[name] = snapshot(Path(built), out / name)
    return {"archive_sha256": arch_sha, "kernels": kernels, "probes": GATE["artifact_hash"](out / "probes")}


def run(out, args):
    out.mkdir(mode=0o700, parents=True, exist_ok=False)
    qemu = M4["tool_record"](M4["tool"](args.qemu), ["--version"])
    record = {"schema": SCHEMA, "result": "incomplete", "origin": str(out),
              "qemu": qemu, "accel": args.accel, "native_helper": sys.platform == "linux" and os.uname().machine == "x86_64",
              "stress": args.stress, "sources": fingerprints(), "checks": {},
              "rustc": subprocess.check_output(["rustc", "-vV"], text=True, cwd=ROOT)}
    save = SHARED["CHECK"]["save"]
    save(out, record)
    record.update(prepare(out, args))
    save(out, record)
    failures = []
    env = dict(os.environ, KERUBA_SMP_CPUS="4", PYTHONDONTWRITEBYTECODE="1", TZ="UTC", LC_ALL="C")
    for name, step in plan(out, qemu["path"], args.accel, args.stress).items():
        log = out / (name + ".log")
        with log.open("xb") as stream:
            process = subprocess.run(step["argv"], cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                                     stdout=stream, stderr=subprocess.STDOUT)
        entry = {"argv": step["argv"], "status": process.returncode, "log_sha256": sha(log)}
        if process.returncode:
            failures.append(name)
        elif step["files"]:
            entry["artifacts"] = GATE["artifact_hash"](out / name)
        record["checks"][name] = entry
        print(name, "FAIL" if process.returncode else "PASS", flush=True)
        save(out, record)
    record["result"] = "failed" if failures else "pass"
    save(out, record)
    require(not failures, "failed comparisons " + ", ".join(failures))
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--out", type=Path, help="fresh comparison directory")
    mode.add_argument("--review", type=Path, help="revalidate an existing run without booting")
    parser.add_argument("--qemu", default=X86["DEFAULT_QEMU"])
    parser.add_argument("--accel", choices=("kvm", "tcg"), default=X86["DEFAULT_ACCEL"])
    parser.add_argument("--guestbin", type=Path, default=X86["GUESTBIN"])
    parser.add_argument("--busybox-source", type=Path, default=Path.home() / "keruba-oracle/m4-busybox/inputs/busybox-1.37.0.tar.bz2")
    parser.add_argument("--archive", type=Path, help="prebuilt M4 cpio archive")
    parser.add_argument("--built", type=Path, help="prebuilt smoke/ and smp/ ELF subdirectories")
    parser.add_argument("--stress", action="store_true", help="require 500 byte-exact immediate interrupts on each kernel")
    args = parser.parse_args()
    try:
        out = (args.review or args.out).expanduser().resolve()
        record = SHARED["read"](out / "manifest.json") if args.review else run(out, args)
        summary = runpy.run_path(str(HERE / "review.py"))["review"](out, record)
        if args.review:
            require(summary == SHARED["read"](out / "review.json"), "review changed")
        else:
            (out / "review.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")
        print(f"Reviewed {len(record['checks'])} comparisons in {out}")
    except (OSError, KeyError, TypeError, IndexError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f"x86-64 comparison failed: {error}\n")


if __name__ == "__main__":
    main()
