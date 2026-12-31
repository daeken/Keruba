#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build and test the AArch64 initramfs profile. Retain fresh evidence outside Git."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
ORACLE = Path.home() / "keruba-oracle"
PYTHON = (sys.executable, "-B")
CARGO = ("--locked", "--offline")
BUSYBOX = "compat/run-busybox-reference.py"
NETWORK = "kernel/linux-net/Cargo.toml"


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def inputs(network):
    """Fingerprint the kernel inputs including untracked work in a new checkout."""
    paths = ["Cargo.toml", "Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml",
             "scripts/linux_build.sh", "scripts/rust_tools.py",
             "kernel/linux/Cargo.toml", "kernel/linux/build.rs", "kernel/linux/linker.ld", "kernel/linux/src/**/*",
             "crates/arch-aarch64/Cargo.toml", "crates/arch-aarch64/src/**/*"]
    if network:
        paths += [NETWORK, "kernel/linux-net/Cargo.lock", "kernel/linux-net/arch-aarch64/Cargo.toml"]
    return fingerprints(paths)


def harness(network, smp=False):
    paths = ["scripts/linux_check.py", "scripts/linux_smoke.py", "scripts/linux_shell.py", "scripts/linux_x86.py",
             "scripts/linux_smp.py", "scripts/linux_cpus_test.py",
             "kernel/linux/tests/*", "kernel/m3-fixture-probe/fixture/fixture",
             BUSYBOX, "compat/test_run_busybox_reference.py", "compat/m4/**/*",
             "compat/shell/**/*", "compat/smoke/**/*"]
    if network:
        paths += ["scripts/linux_ssh.py", "compat/dropbear/**/*"]
    elif smp:
        # The CLI tests inspect the SSH launch flags offline as well.
        paths += ["scripts/linux_ssh.py", "compat/dropbear/*.py"]
    return fingerprints(paths)


def fingerprints(paths):
    files = {}
    for pattern in paths:
        for p in ROOT.glob(pattern):
            if p.is_file() and not p.name.startswith(".") and p.suffix not in (".pyc", ".md"):
                files[str(p.relative_to(ROOT))] = sha(p)
    if not files:
        raise RuntimeError("no inputs were found")
    return files


def save(out, manifest):
    tmp = out / "manifest.tmp"
    tmp.write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
    tmp.replace(out / "manifest.json")


def run_checks(opts, out, manifest):
    def run(name, *argv, env=None):
        cmd = list(map(str, argv))
        print("Checking", name, flush=True)
        entry = {"name": name, "command": cmd}
        manifest["checks"].append(entry)
        save(out, manifest)
        log = out / (name + ".log")
        with log.open("xb") as output:
            result = subprocess.run(cmd, cwd=ROOT, env=env, stdout=output, stderr=subprocess.STDOUT)
        entry.update(status=result.returncode, log_sha256=sha(log))
        save(out, manifest)
        if result.returncode:
            print(log.read_text(errors="replace")[-3000:], file=sys.stderr)
            raise RuntimeError(f"{name} failed, see {log}")

    failures = []

    def observe(name, *argv, env=None):
        # Compare independent boots even after a transcript mismatch. Build
        # steps and harness self-tests still fail immediately. An observation
        # failure always fails the complete run, even if later guests pass.
        try:
            run(name, *argv, env=env)
        except RuntimeError as error:
            failures.append(str(error))
            return False
        return True

    def rustc(*args):
        return subprocess.check_output(["rustc", *args], cwd=ROOT, text=True).strip()

    def profile(network):
        name = "network" if network else "image"
        cargo = (("--manifest-path", NETWORK) if network
                 else ("-p", "keruba-linux", "--features", "image"))
        run(f"{name}-tests", "cargo", "test", *CARGO, *cargo, "--target", host)
        run(f"{name}-lint", "cargo", "clippy", *CARGO, *cargo, "--target", host,
            "--tests", "--", "-D", "warnings")
        target = ROOT / "target/linux" / name
        guest = (*cargo, "--bin", "keruba-linux")
        run(f"{name}-guest-lint", "cargo", "clippy", *CARGO, *guest, "--release",
            "--", "-D", "warnings", env={**os.environ, "CARGO_TARGET_DIR": str(target)})
        run(f"{name}-build", "bash", "scripts/linux_build.sh", *(["--network"] if network else []))
        image = out / f"{name}.Image"
        shutil.copyfile(target / "Image", image)
        manifest["kernels"][image.name] = sha(image)
        return image

    def probes(kernel, network=False):
        prefix = "network-" if network else ""
        for cpus in ((1, 4) if opts.smp else (1,)):
            suffix = "" if cpus == 1 else "-4cpu"
            run(prefix + "smoke" + suffix, *PYTHON, "scripts/linux_smoke.py",
                *(["--network"] if network else []), "--pty-exec", "--kernel", kernel,
                "--cpus", str(cpus), "--out", out / (prefix + "guest" + suffix))

    manifest["rust"] = rustc("-vV")
    host = next(s[6:] for s in manifest["rust"].splitlines() if s.startswith("host: "))
    run("format", "cargo", "fmt", "--check", "-p", "keruba-linux")
    image = profile(False)
    run("smoke-oracles", *PYTHON, "scripts/linux_smoke.py", "--selftest")
    probes(image)
    run("collector-tests", *PYTHON, "compat/test_run_busybox_reference.py")
    if not opts.paired:
        return
    m4 = ORACLE / "m4-busybox"
    linux = ORACLE / "6.12.121/out"
    lld = Path(rustc("--print", "sysroot")) / "lib/rustlib" / host / "bin/rust-lld"
    run("archive", *PYTHON, BUSYBOX, "build", "--clang", opts.clang, "--linker", lld,
        "--busybox", m4 / "build/busybox", "--busybox-config", m4 / "build/.config",
        "--busybox-source", m4 / "inputs/busybox-1.37.0.tar.bz2", "--out", out / "archive")
    for cpus in (range(1, 5) if opts.smp else (1,)):
        suffix = f"-{cpus}cpu" if cpus > 1 else ""
        baseline, paired = "linux" + suffix, "paired" + suffix
        if not observe(baseline, *PYTHON, BUSYBOX, "linux", "--image", linux / "Image",
                       "--config", linux / "config", "--archive", out / "archive/initramfs.cpio",
                       "--cpus", str(cpus), "--out", out / baseline):
            # The paired collector requires an accepted Linux baseline at this count.
            continue
        observe(paired, *PYTHON, BUSYBOX, "paired", "--baseline", out / baseline / "manifest.json",
                "--kernel", image, "--keruba-revision", "source-" + manifest["inputs_sha256"],
                "--cpus", str(cpus), "--out", out / paired)
    observe("system-cpio", *PYTHON, "compat/shell/test_cpio.py", "--linux-image", linux / "Image",
            "--kernel", image, "--out", out / "system-cpio")
    observe("busybox-init", *PYTHON, "compat/shell/test_cpio.py", "--busybox-init", "--linux-image", linux / "Image",
            "--kernel", image, "--out", out / "busybox-init")
    observe("task-names", *PYTHON, "compat/shell/test_cpio.py", "--task-probes", out / "guest",
            "--linux-image", linux / "Image", "--kernel", image, "--out", out / "task-names")
    terminal_env = os.environ.copy()
    terminal_env.pop("KERUBA_SMP_CPUS", None)
    stress_cpus = "4" if opts.smp else "1"
    if opts.smp:
        terminal_env["KERUBA_SMP_CPUS"] = "4"
    for name, flag, kernel in (("linux", "--linux-image", linux / "Image"), ("keruba", "--kernel", image)):
        observe(f"shell-{name}", *PYTHON, "compat/shell/test_shell.py", flag, kernel, env=terminal_env)
    observe("shell-metadata", *PYTHON, "compat/shell/test_metadata.py", "--linux-image", linux / "Image",
            "--kernel", image, "--out", out / "shell-metadata")
    if opts.network:
        net = profile(True)
        probes(net, True)
        for suite in ("reference", "pair", "series"):
            run(f"ssh-{suite}-tests", *PYTHON, f"compat/dropbear/test_run_ssh_{suite}.py")
        observe("ssh-pair", *PYTHON, "compat/dropbear/run-ssh-pair.py", "--keruba", net,
                "--out", out / "ssh")
        observe("ssh-shell", *PYTHON, "compat/dropbear/test_linux_ssh.py", "-v",
                env={**terminal_env, "KERUBA_SSH_TEST_KERNEL": str(net)})
        for cpus in ((1, 4) if opts.smp else (1,)):
            prefix = "concurrent" if cpus == 1 else "concurrent-smp"
            for name, kernel in (("linux", linux / "Image"), ("keruba", net)):
                case = f"{prefix}-{name}"
                observe(case, *PYTHON, "compat/dropbear/test_concurrent.py",
                        "--kernel", kernel, "--cpus", str(cpus), "--out", out / case)
        if opts.stress:
            observe("ssh-series", *PYTHON, "compat/dropbear/run-ssh-series.py",
                    "--kernel", net, "--cpus", stress_cpus, "--count", "25", "--out", out / "ssh-series")
    if opts.smp:
        run("smp-options", *PYTHON, "scripts/linux_cpus_test.py")
        run("smp-oracles", *PYTHON, "scripts/linux_smp.py", "--selftest")
        observe("smp", *PYTHON, "scripts/linux_smp.py", "--image", linux / "Image",
                "--busybox", m4 / "build/busybox", "--kernel", image,
                "--clang", opts.clang, "--linker", lld, "--out", out / "smp",
                *(["--network-kernel", net] if opts.network else []))
    if opts.stress:
        for name, flag, kernel in (("linux", "--linux-image", linux / "Image"), ("keruba", "--kernel", image)):
            observe(f"immediate-{name}", *PYTHON, "compat/shell/test_immediate.py", flag, kernel,
                    "--cpus", stress_cpus, "--iterations", "500", "--out", out / f"immediate-{name}")
    if failures:
        raise RuntimeError("\n".join(failures))


def main():
    homebrew = Path("/opt/homebrew/opt/llvm/bin/clang")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--paired", action="store_true", help="include Linux and BusyBox and both direct shells")
    parser.add_argument("--network", action="store_true", help="also run both paired suites and the local SSH launcher")
    parser.add_argument("--smp", action="store_true",
                        help="include paired 2-4 CPU boots, four-CPU terminals and four CPUs for optional stress runs")
    parser.add_argument("--stress", action="store_true", help="include paired checks and 500 immediate interrupts per kernel, plus 25 logins if --network")
    parser.add_argument("--clang", default=str(homebrew) if homebrew.is_file() else "clang",
                        help="compiler for BusyBox corpus collector (originally LLVM 21.1.6)")
    parser.add_argument("--out", type=Path, help="fresh external evidence directory")
    opts = parser.parse_args()
    opts.paired |= opts.network or opts.stress or opts.smp
    os.environ["PATH"] = str(Path.home() / ".cargo/bin") + os.pathsep + os.environ["PATH"]
    os.environ["CARGO_TARGET_DIR"] = str(ROOT / "target")
    if opts.out:
        out = opts.out.resolve()
        if out.is_relative_to(ROOT):
            parser.error("keep evidence outside the checkout")
        out.mkdir(exist_ok=False, parents=True, mode=0o700)
    else:
        ORACLE.mkdir(parents=True, exist_ok=True)
        out = Path(tempfile.mkdtemp(dir=ORACLE, prefix="check-"))
    print(f"Evidence in {out}", flush=True)
    files = inputs(opts.network)
    tests = harness(opts.network, opts.smp)
    digest = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
    manifest = {
        "schema": "keruba-initramfs-check/1", "result": "incomplete", "inputs": files,
        "inputs_sha256": digest, "harness": tests, "kernels": {}, "checks": [], "runner_sha256": sha(Path(__file__)),
        "paired": opts.paired, "network": opts.network, "stress": opts.stress, "smp": opts.smp,
    }
    try:
        run_checks(opts, out, manifest)
        if (inputs(opts.network) != files or harness(opts.network, opts.smp) != tests
                or any(sha(out / name) != expected for name, expected in manifest["kernels"].items())):
            raise RuntimeError("kernel sources, harness or image snapshots changed during the run")
        manifest["result"] = "pass"
    except (RuntimeError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as exc:
        manifest.update(result="failure", detail=str(exc))
        print(f"Check failed: {exc}", file=sys.stderr)
        return 1
    finally:
        save(out, manifest)
    print(f"Passed {len(manifest['checks'])} checks. See {out / 'manifest.json'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
