# SPDX-License-Identifier: MIT
"""Host checks for the Linux integration driver and QEMU CPU options."""

from contextlib import redirect_stderr, redirect_stdout
from hashlib import sha256
from io import StringIO
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
SHELL = ROOT / "scripts/linux_shell.py"
SSH = ROOT / "scripts/linux_ssh.py"
REFERENCE = ROOT / "compat/dropbear/run-ssh-reference.py"
DIFFERENTIAL = REFERENCE.with_name("run-ssh-pair.py")


class DriverTests(unittest.TestCase):
    def drive(self, *args, failures=None, missing=(), drop_image=False):
        checker = runpy.run_path(str(ROOT / "scripts/linux_check.py"))["main"]
        failures = failures or {}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / "checkout"
            out = root.with_name("evidence")
            oracle = root.with_name("oracle")
            linker = root.with_name("rust") / "lib/rustlib/test/bin/rust-lld"
            images = {name: root / "target/linux" / name / "Image" for name in ("image", "network")}
            for path in images.values():
                path.parent.mkdir(parents=True)
                path.write_bytes(b"stale")
            for name in (
                "m4-busybox/build/busybox", "m4-busybox/build/.config", "m4-busybox/inputs/busybox-1.37.0.tar.bz2",
                "6.12.121/out/Image", "6.12.121/out/config", "dropbear/build-c/dropbear", "dropbear/build-c/dropbearkey",
            ):
                if name in missing:
                    continue
                path = oracle / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.touch()
            linker.parent.mkdir(parents=True)
            linker.touch()
            launched = set()

            def finish(cmd, **kwargs):
                name = Path(kwargs["stdout"].name).stem
                launched.add(name)
                outcome = failures.get(name, 0)
                if isinstance(outcome, Exception):
                    raise outcome
                if name == "rust-host":
                    kwargs["stdout"].write(b"rustc fixture\nhost: test\n")
                elif name == "rust-sysroot":
                    kwargs["stdout"].write(f"{linker.parents[4]}\n".encode())
                else:
                    kwargs["stdout"].write(f"log for {name}\n".encode())
                if name == "archive" and outcome == 0:
                    (out / "archive").mkdir()
                    for file in ("initramfs.cpio", "archive.json"):
                        (out / "archive" / file).touch()
                if name == "smoke":
                    (out / "guest").mkdir()
                    for file in ("task-name.elf", "execat-groups.elf", "execat-helper.elf"):
                        (out / "guest" / file).touch()
                if name.startswith("linux") and outcome == 0:
                    (out / name).mkdir()
                    (out / name / "manifest.json").touch()
                for profile, path in images.items():
                    if name == f"{profile}-build" and outcome == 0:
                        if profile == "image" and drop_image:
                            path.unlink()
                        else:
                            path.write_bytes(profile.encode())
                return subprocess.CompletedProcess(cmd, outcome)

            with (patch.dict(checker.__globals__, ROOT=root, ORACLE=oracle,
                             inputs=lambda network: {"sources": "fixture"},
                             harness=lambda network, smp: {"harness": "fixture"}),
                  patch.object(sys, "argv", ["linux_check.py", "--out", str(out), *args]),
                  patch.dict(os.environ),
                  patch.object(subprocess, "run", side_effect=finish),
                  redirect_stderr(StringIO()), redirect_stdout(StringIO())):
                result = checker()
            manifest = json.loads((out / "manifest.json").read_text())
            checks = {entry["name"]: entry for entry in manifest["checks"]}
            self.assertEqual(launched, set(checks) - {name for name, row in checks.items() if "skipped" in row})
            for name, row in checks.items():
                log = out / (name + ".log")
                if name in launched:
                    self.assertEqual(row["log_sha256"], sha256(log.read_bytes()).hexdigest())
                else:
                    self.assertFalse(log.exists())
            self.assertEqual(set(manifest["kernels"]), {image.name for image in out.glob("*.Image")})
            for name, digest in manifest["kernels"].items():
                self.assertEqual(digest, sha256((out / name).read_bytes()).hexdigest())
            return result, manifest, checks

    def test_independent_failures_are_sticky(self):
        names = ("format", "image-tests", "image-lint", "linux-2cpu", "network-format", "immediate-linux")
        result, manifest, checks = self.drive("--network", "--smp", "--stress",
                                              failures=dict.fromkeys(names, 1))
        self.assertEqual((result, manifest["result"]), (1, "failure"))
        for name in names:
            self.assertEqual(checks[name]["status"], 1)
            self.assertIn(name + " failed", manifest["detail"])
        self.assertEqual(checks["paired-2cpu"]["skipped"]["blocked_by"], ["linux-2cpu"])
        for name in ("smoke-4cpu", "network-smoke-4cpu", "paired", "paired-3cpu", "paired-4cpu",
                     "concurrent-smp-keruba", "ssh-series", "smp", "immediate-keruba"):
            self.assertEqual(checks[name]["status"], 0)
        self.assertEqual(checks["network-format"]["command"],
                         ["cargo", "fmt", "--check", "--manifest-path", "kernel/linux-net/Cargo.toml"])

    def test_failed_build_cannot_use_stale_image(self):
        result, manifest, checks = self.drive("--network", failures={"image-build": 1})
        self.assertEqual((result, manifest["result"]), (1, "failure"))
        self.assertEqual(set(manifest["kernels"]), {"network.Image"})
        for name in ("smoke", "paired", "system-cpio", "task-names", "shell-keruba", "shell-metadata"):
            self.assertIn("image-build", checks[name]["skipped"]["blocked_by"])
        for name in ("linux", "shell-linux", "network-build", "network-smoke", "ssh-pair", "ssh-shell"):
            self.assertEqual(checks[name]["status"], 0)

    def test_failed_network_build_leaves_image_and_linux_control_available(self):
        result, manifest, checks = self.drive("--network", failures={"network-build": 1})
        self.assertEqual((result, manifest["result"]), (1, "failure"))
        self.assertEqual(set(manifest["kernels"]), {"image.Image"})
        for name in ("network-smoke", "ssh-pair", "ssh-shell", "concurrent-keruba"):
            self.assertEqual(checks[name]["skipped"]["blocked_by"], ["network-build"])
        for name in ("smoke", "paired", "concurrent-linux", "ssh-series-tests"):
            self.assertEqual(checks[name]["status"], 0)

    def test_archive_and_smoke_failures_leave_independent_comparisons(self):
        result, manifest, checks = self.drive("--smp", failures={"archive": 1, "smoke": 1})
        self.assertEqual((result, manifest["result"]), (1, "failure"))
        self.assertEqual(checks["linux-3cpu"]["skipped"]["blocked_by"], ["archive"])
        self.assertEqual(checks["paired-3cpu"]["skipped"]["blocked_by"], ["linux-3cpu"])
        for name in ("smoke-4cpu", "task-names", "shell-linux", "shell-keruba", "smp"):
            self.assertEqual(checks[name]["status"], 0)

    def test_missing_inputs_skip_only_their_consumers(self):
        result, manifest, checks = self.drive("--network", missing=("6.12.121/out/config", "dropbear/build-c/dropbear"))
        self.assertEqual((result, manifest["result"]), (1, "failure"))
        self.assertTrue(checks["linux"]["skipped"]["missing_inputs"][0].endswith("/6.12.121/out/config"))
        self.assertEqual(checks["paired"]["skipped"]["blocked_by"], ["linux"])
        self.assertTrue(checks["ssh-shell"]["skipped"]["missing_inputs"][0].endswith("/dropbear/build-c/dropbear"))
        for name in ("archive", "system-cpio", "shell-linux", "shell-keruba", "network-smoke", "ssh-pair-tests"):
            self.assertEqual(checks[name]["status"], 0)

    def test_tool_launch_and_artifact_copy_errors_still_allow_other_checks(self):
        result, manifest, checks = self.drive("--network", failures={"rust-host": FileNotFoundError("rustc")},
                                              drop_image=True)
        self.assertEqual((result, manifest["result"]), (1, "failure"))
        self.assertEqual(checks["rust-host"]["error"], "rustc")
        self.assertIsNone(checks["rust-host"]["status"])
        self.assertIn("error", checks["image-build"])
        self.assertNotIn("image.Image", manifest["kernels"])
        for name in ("image-tests", "network-lint", "rust-sysroot"):
            self.assertEqual(checks[name]["skipped"]["blocked_by"], ["rust-host"])
        for name in ("format", "image-guest-lint", "shell-linux", "network-build", "ssh-shell"):
            self.assertEqual(checks[name]["status"], 0)

    def test_default_unpaired_run_needs_no_oracle_files(self):
        result, manifest, checks = self.drive(missing=("m4-busybox/build/busybox", "6.12.121/out/Image"))
        self.assertEqual((result, manifest["result"]), (0, "pass"))
        self.assertFalse(manifest["paired"])
        self.assertEqual(list(checks), ("rust-host format image-tests image-lint image-guest-lint "
                                       "image-build smoke-oracles smoke collector-tests").split())


class CpuOptionsTests(unittest.TestCase):
    def test_only_cpu_options_change_in_command(self):
        shell = runpy.run_path(str(SHELL))
        reference = runpy.run_path(str(REFERENCE))
        args = ("qemu", Path("/kernel"), Path("/initrd"))
        self.assertEqual(shell["qemu_command"](*args), shell["reference"].qemu_command(*args))
        launchers = (
            (shell["qemu_command"], args),
            (reference["qemu_command"], ("qemu", Path("/kernel"), "/initrd", "/serial", 30022)),
        )
        for launch, arguments in launchers:
            default = launch(*arguments)
            smp = default.index("-smp") + 1
            accel = default.index("-accel") + 1
            self.assertEqual((default[smp], default[accel]), ("1", "tcg,thread=single"))
            for count in range(1, 5):
                with self.subTest(launcher=launch.__module__, cpus=count):
                    expected = default.copy()
                    expected[smp] = str(count)
                    expected[accel] = "tcg,thread=single" if count == 1 else "tcg,thread=multi"
                    self.assertEqual(launch(*arguments, cpus=count), expected)

    def test_supported_cpu_counts_on_cli(self):
        corpus = ROOT / "compat/run-busybox-reference.py"
        for launcher, *args in (
            (SHELL,), (SSH,), (REFERENCE,), (REFERENCE.with_name("test_concurrent.py"),),
            (REFERENCE.with_name("run-ssh-series.py"),), (ROOT / "compat/shell/test_immediate.py",),
            (corpus, "linux"), (corpus, "paired"), (ROOT / "scripts/linux_smoke.py",),
        ):
            with self.subTest(launcher=launcher.name, args=args):
                command = [sys.executable, "-B", str(launcher), *args]
                help_text = subprocess.check_output([*command, "--help"], text=True)
                self.assertIn("--cpus {1,2,3,4}", help_text)
                for count in ("0", "5"):
                    completed = subprocess.run(
                        [*command, "--cpus", count], capture_output=True, text=True,
                    )
                    self.assertEqual(completed.returncode, 2)
                    self.assertIn("--cpus: invalid choice", completed.stderr)
        help_text = subprocess.check_output(
            [sys.executable, "-B", str(DIFFERENTIAL), "--help"], text=True,
        )
        self.assertNotIn("--cpus", help_text)


if __name__ == "__main__":
    unittest.main()
