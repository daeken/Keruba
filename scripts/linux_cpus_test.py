# SPDX-License-Identifier: MIT
"""Host checks for the Linux launchers' QEMU CPU options."""

from pathlib import Path
import runpy
import subprocess
import sys
import unittest


ROOT = Path(__file__).resolve().parents[1]
SHELL = ROOT / "scripts/linux_shell.py"
SSH = ROOT / "scripts/linux_ssh.py"
REFERENCE = ROOT / "compat/dropbear/run-ssh-reference.py"
DIFFERENTIAL = REFERENCE.with_name("run-ssh-pair.py")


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
            (corpus, "linux"), (corpus, "paired"),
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
