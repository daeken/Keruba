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
    completed = set()
    failures = []

    def run(name, *argv, env=None, needs=(), files=(), finish=None):
        cmd = [str(value) if value is not None else None for value in argv]
        entry = {"name": name, "command": cmd}
        manifest["checks"].append(entry)
        blocked = [check for check in needs if check not in completed]
        missing = [str(path) for path in files if not path.is_file()]
        if blocked or missing:
            entry.update(status=None, skipped={"blocked_by": blocked, "missing_inputs": missing})
            reasons = [f"blocked by {', '.join(blocked)}"] if blocked else []
            if missing:
                reasons.append(f"unavailable inputs {', '.join(missing)}")
            message = f"{name} skipped: {'; '.join(reasons)}"
            failures.append(message)
            print(message, file=sys.stderr, flush=True)
            save(out, manifest)
            return

        print("Checking", name, flush=True)
        save(out, manifest)
        log = out / (name + ".log")
        entry["status"] = None
        try:
            with log.open("xb") as output:
                result = subprocess.run(cmd, cwd=ROOT, env=env, stdout=output, stderr=subprocess.STDOUT)
            entry["status"] = result.returncode
            if result.returncode == 0 and finish is not None:
                finish(log)
        except (OSError, ValueError, subprocess.SubprocessError) as error:
            entry["error"] = str(error)
            print(f"{name}: {error}", file=sys.stderr)
        finally:
            if log.is_file():
                entry["log_sha256"] = sha(log)
            save(out, manifest)
        if entry["status"] != 0 or "error" in entry:
            if "log_sha256" in entry:
                print(log.read_text(errors="replace")[-3000:], file=sys.stderr)
            failures.append(f"{name} failed, see {log}")
        else:
            completed.add(name)

    host = None
    lld = None

    def load_host(log):
        nonlocal host
        manifest["rust"] = log.read_text().strip()
        host = next((line[6:] for line in manifest["rust"].splitlines() if line.startswith("host: ")), None)
        if not host:
            raise ValueError("rustc -vV did not identify the host target")

    def load_linker(log):
        nonlocal lld
        sysroot = Path(log.read_text().strip())
        if not sysroot.is_absolute():
            raise ValueError("rustc returned an invalid sysroot")
        lld = sysroot / "lib/rustlib" / host / "bin/rust-lld"

    def profile(network):
        name = "network" if network else "image"
        cargo = (("--manifest-path", NETWORK) if network
                 else ("-p", "keruba-linux", "--features", "image"))
        run(f"{name}-tests", "cargo", "test", *CARGO, *cargo, "--target", host, needs=("rust-host",))
        run(f"{name}-lint", "cargo", "clippy", *CARGO, *cargo, "--target", host,
            "--tests", "--", "-D", "warnings", needs=("rust-host",))
        target = ROOT / "target/linux" / name
        guest = (*cargo, "--bin", "keruba-linux")
        run(f"{name}-guest-lint", "cargo", "clippy", *CARGO, *guest, "--release",
            "--", "-D", "warnings", env={**os.environ, "CARGO_TARGET_DIR": str(target)})
        image = out / f"{name}.Image"

        def snapshot(_log):
            shutil.copyfile(target / "Image", image)
            manifest["kernels"][image.name] = sha(image)

        run(f"{name}-build", "bash", "scripts/linux_build.sh", *(["--network"] if network else []),
            finish=snapshot)
        return image

    def probes(kernel, network=False):
        prefix = "network-" if network else ""
        build = "network-build" if network else "image-build"
        for cpus in ((1, 4) if opts.smp else (1,)):
            suffix = "" if cpus == 1 else "-4cpu"
            run(prefix + "smoke" + suffix, *PYTHON, "scripts/linux_smoke.py",
                *(["--network"] if network else []), "--pty-exec", "--kernel", kernel,
                "--cpus", str(cpus), "--out", out / (prefix + "guest" + suffix), needs=(build,))

    def paired_checks(image):
        m4 = ORACLE / "m4-busybox"
        busybox = m4 / "build/busybox"
        config = m4 / "build/.config"
        source = m4 / "inputs/busybox-1.37.0.tar.bz2"
        linux = ORACLE / "6.12.121/out/Image"
        linux_config = linux.with_name("config")
        archive = out / "archive/initramfs.cpio"
        shell_files = (busybox, linux)

        run("rust-sysroot", "rustc", "--print", "sysroot", needs=("rust-host",), finish=load_linker)
        linker_files = (lld,) if lld is not None else ()
        run("archive", *PYTHON, BUSYBOX, "build", "--clang", opts.clang, "--linker", lld,
            "--busybox", busybox, "--busybox-config", config, "--busybox-source", source,
            "--out", archive.parent, needs=("rust-sysroot",), files=(busybox, config, source, *linker_files))
        for cpus in (range(1, 5) if opts.smp else (1,)):
            suffix = f"-{cpus}cpu" if cpus > 1 else ""
            baseline, paired = "linux" + suffix, "paired" + suffix
            run(baseline, *PYTHON, BUSYBOX, "linux", "--image", linux, "--config", linux_config,
                "--archive", archive, "--cpus", str(cpus), "--out", out / baseline,
                needs=("archive",), files=(linux, linux_config, archive, archive.with_name("archive.json")))
            run(paired, *PYTHON, BUSYBOX, "paired", "--baseline", out / baseline / "manifest.json",
                "--kernel", image, "--keruba-revision", "source-" + manifest["inputs_sha256"],
                "--cpus", str(cpus), "--out", out / paired, needs=("image-build", baseline),
                files=(out / baseline / "manifest.json",))

        run("system-cpio", *PYTHON, "compat/shell/test_cpio.py", "--linux-image", linux,
            "--kernel", image, "--out", out / "system-cpio", needs=("image-build",), files=shell_files)
        run("busybox-init", *PYTHON, "compat/shell/test_cpio.py", "--busybox-init", "--linux-image", linux,
            "--kernel", image, "--out", out / "busybox-init", needs=("image-build",), files=shell_files)
        # Smoke compiles these before booting any case. Fresh binaries are
        # usable here even when a separate smoke observation fails.
        task_files = tuple(out / "guest" / (probe + ".elf")
                           for probe in ("task-name", "execat-groups", "execat-helper"))
        run("task-names", *PYTHON, "compat/shell/test_cpio.py", "--task-probes", out / "guest",
            "--linux-image", linux, "--kernel", image, "--out", out / "task-names",
            needs=("image-build",), files=(*shell_files, *task_files))
        terminal_env = os.environ.copy()
        terminal_env.pop("KERUBA_SMP_CPUS", None)
        stress_cpus = "4" if opts.smp else "1"
        if opts.smp:
            terminal_env["KERUBA_SMP_CPUS"] = "4"
        shells = (("linux", "--linux-image", linux, (), shell_files),
                  ("keruba", "--kernel", image, ("image-build",), (busybox,)))
        for name, flag, kernel, needs, files in shells:
            run(f"shell-{name}", *PYTHON, "compat/shell/test_shell.py", flag, kernel,
                env=terminal_env, needs=needs, files=files)
        run("shell-metadata", *PYTHON, "compat/shell/test_metadata.py", "--linux-image", linux,
            "--kernel", image, "--out", out / "shell-metadata", needs=("image-build",), files=shell_files)
        if opts.network:
            run("network-format", "cargo", "fmt", "--check", "--manifest-path", NETWORK)
            net = profile(True)
            probes(net, True)
            for suite in ("reference", "pair", "series"):
                run(f"ssh-{suite}-tests", *PYTHON, f"compat/dropbear/test_run_ssh_{suite}.py")
            ssh_files = (busybox, *(ORACLE / "dropbear/build-c" / name for name in ("dropbear", "dropbearkey")))
            run("ssh-pair", *PYTHON, "compat/dropbear/run-ssh-pair.py", "--keruba", net,
                "--out", out / "ssh", needs=("network-build",), files=(*ssh_files, linux))
            run("ssh-shell", *PYTHON, "compat/dropbear/test_linux_ssh.py", "-v",
                env={**terminal_env, "KERUBA_SSH_TEST_KERNEL": str(net)},
                needs=("network-build",), files=ssh_files)
            for cpus in ((1, 4) if opts.smp else (1,)):
                prefix = "concurrent" if cpus == 1 else "concurrent-smp"
                for name, kernel, needs, files in (
                    ("linux", linux, (), (*ssh_files, linux)),
                    ("keruba", net, ("network-build",), ssh_files),
                ):
                    case = f"{prefix}-{name}"
                    run(case, *PYTHON, "compat/dropbear/test_concurrent.py", "--kernel", kernel,
                        "--cpus", str(cpus), "--out", out / case, needs=needs, files=files)
            if opts.stress:
                run("ssh-series", *PYTHON, "compat/dropbear/run-ssh-series.py",
                    "--kernel", net, "--cpus", stress_cpus, "--count", "25", "--out", out / "ssh-series",
                    needs=("network-build",), files=ssh_files)
        if opts.smp:
            run("smp-options", *PYTHON, "scripts/linux_cpus_test.py")
            run("smp-oracles", *PYTHON, "scripts/linux_smp.py", "--selftest")
            run("smp", *PYTHON, "scripts/linux_smp.py", "--image", linux, "--busybox", busybox,
                "--kernel", image, "--clang", opts.clang, "--linker", lld, "--out", out / "smp",
                *(["--network-kernel", net] if opts.network else []),
                needs=("image-build", "rust-sysroot", *(["network-build"] if opts.network else [])),
                files=(*shell_files, *linker_files))
        if opts.stress:
            for name, flag, kernel, needs, files in shells:
                run(f"immediate-{name}", *PYTHON, "compat/shell/test_immediate.py", flag, kernel,
                    "--cpus", stress_cpus, "--iterations", "500", "--out", out / f"immediate-{name}",
                    needs=needs, files=files)

    run("rust-host", "rustc", "-vV", finish=load_host)
    run("format", "cargo", "fmt", "--check", "-p", "keruba-linux")
    image = profile(False)
    run("smoke-oracles", *PYTHON, "scripts/linux_smoke.py", "--selftest")
    probes(image)
    run("collector-tests", *PYTHON, "compat/test_run_busybox_reference.py")
    if opts.paired:
        paired_checks(image)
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
    manifest = {
        "schema": "keruba-initramfs-check/1", "result": "incomplete", "kernels": {}, "checks": [],
        "paired": opts.paired, "network": opts.network, "stress": opts.stress, "smp": opts.smp,
    }
    try:
        files = inputs(opts.network)
        tests = harness(opts.network, opts.smp)
        digest = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
        manifest.update(inputs=files, inputs_sha256=digest, harness=tests, runner_sha256=sha(Path(__file__)))
        run_checks(opts, out, manifest)
        if (inputs(opts.network) != files or harness(opts.network, opts.smp) != tests
                or any(sha(out / name) != expected for name, expected in manifest["kernels"].items())):
            raise RuntimeError("kernel sources, harness or image snapshots changed during the run")
        manifest["result"] = "pass"
    except (RuntimeError, OSError, subprocess.SubprocessError, KeyboardInterrupt) as exc:
        manifest.update(result="failure", detail=str(exc) or type(exc).__name__)
        print(f"Check failed: {exc}", file=sys.stderr)
        return 1
    finally:
        save(out, manifest)
    print(f"Passed {len(manifest['checks'])} checks. See {out / 'manifest.json'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
