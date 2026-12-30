# SPDX-License-Identifier: MIT
"""Host checks for the Linux launchers' QEMU CPU options."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
SHELL = ROOT / "scripts/linux_shell.py"
SSH = ROOT / "scripts/linux_ssh.py"
REFERENCE = ROOT / "compat/dropbear/run-ssh-reference.py"
DIFFERENTIAL = REFERENCE.with_name("run-ssh-pair.py")


class CpuOptionsTests(unittest.TestCase):
    def test_failed_linux_boot_blocks_only_its_pair_and_still_fails_the_run(self):
        check = runpy.run_path(str(ROOT / "scripts/linux_check.py"))["run_checks"]
        opts = SimpleNamespace(network=True, smp=True, stress=True, paired=True, clang="clang")
        record = {"checks": [], "kernels": {}, "inputs_sha256": "test"}

        def finish(cmd, **kwargs):
            name = Path(kwargs["stdout"].name).stem
            return subprocess.CompletedProcess(cmd, int(name in {"linux-2cpu", "immediate-linux"}))

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for profile in ("image", "network"):
                target = root / "target/linux" / profile
                target.mkdir(parents=True)
                (target / "Image").write_bytes(b"fixture")
            with (patch.dict(check.__globals__, ROOT=root),
                  patch.object(subprocess, "run", side_effect=finish),
                  patch.object(subprocess, "check_output", side_effect=["host: test", "/rust"]),
                  redirect_stderr(StringIO()), redirect_stdout(StringIO()),
                  self.assertRaises(RuntimeError) as failure):
                check(opts, root, record)
        statuses = {c["name"]: c["status"] for c in record["checks"]}
        self.assertNotIn("paired-2cpu", statuses)
        for name in ("linux-2cpu", "immediate-linux"):
            self.assertEqual(statuses[name], 1)
            self.assertIn(name + " failed", str(failure.exception))
        for name in ("smoke-4cpu", "network-smoke-4cpu", "paired", "paired-3cpu", "paired-4cpu", "concurrent-smp-keruba",
                     "ssh-series", "smp", "immediate-keruba"):
            self.assertEqual(statuses[name], 0)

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
