# SPDX-License-Identifier: MIT
"""Host PTY regressions for the live SSH console."""

import errno
import fcntl
import os
from pathlib import Path
import pty
import runpy
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
import tty
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
LAUNCHER = ROOT / "scripts/linux_ssh.py"
M = runpy.run_path(str(LAUNCHER))
KERNEL = os.environ.get("KERUBA_SSH_TEST_KERNEL")
SMP_CPUS = os.environ.get("KERUBA_SMP_CPUS")
DISK_KERNEL = os.environ.get("KERUBA_SSH_DISK_KERNEL")
PROMPT = b"keruba-ssh$ "


def terminal_config(fd):
    config = termios.tcgetattr(fd)
    # Darwin may leave a transient pending-input bit after ICANON changes.
    config[3] &= ~getattr(termios, "PENDIN", 0)
    return config


class LauncherTests(unittest.TestCase):
    def test_build_selects_network_profile(self):
        with tempfile.TemporaryDirectory() as scratch:
            kernel = Path(scratch) / "Image"
            kernel.touch()
            build = subprocess.CompletedProcess([], 0, str(kernel) + "\n")
            with patch.object(subprocess, "run", return_value=build) as mocked:
                self.assertEqual(M["build_kernel"](), kernel.resolve())
            command = mocked.call_args.args[0]
            self.assertEqual(command, ["bash", str(ROOT / "scripts/linux_build.sh"), "--network"])
            with patch.object(subprocess, "run", return_value=build) as mocked:
                self.assertEqual(M["build_kernel"](disk=True), kernel.resolve())
            self.assertEqual(mocked.call_args.args[0], [*command, "--disk"])

    def test_stdio_is_inherited_and_terminal_mode_is_restored(self):
        master, slave = pty.openpty()
        prev = terminal_config(slave)

        class FakeSSH:
            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def poll(self):
                return 7

            def wait(self):
                tty.setraw(slave)
                self.raw = termios.tcgetattr(slave)
                return 7

        try:
            process = FakeSSH()
            with patch.object(subprocess, "Popen", return_value=process) as mocked:
                self.assertEqual(M["terminal_session"](["ssh", "-tt"], slave), 7)
            self.assertNotEqual(prev, process.raw)
            self.assertEqual(terminal_config(slave), prev)
            self.assertNotIn("stdin", mocked.call_args.kwargs)
            self.assertNotIn("stdout", mocked.call_args.kwargs)
            self.assertNotIn("stderr", mocked.call_args.kwargs)
            self.assertNotIn("SSH_AUTH_SOCK", mocked.call_args.kwargs["env"])
        finally:
            os.close(master)
            os.close(slave)

    def test_closed_terminal_does_not_mask_hangup(self):
        master, slave = pty.openpty()

        class HungUpSSH:
            def __enter__(self):
                return self

            def __exit__(self, *_):
                return False

            def poll(self):
                return 129

            def wait(self):
                raise M["Interrupted"](signal.SIGHUP)

        try:
            with (
                patch.object(subprocess, "Popen", return_value=HungUpSSH()),
                patch.object(termios, "tcsetattr", side_effect=OSError(errno.EIO, "terminal gone")),
                self.assertRaises(M["Interrupted"]),
            ):
                M["terminal_session"](["ssh", "-tt"], slave)
        finally:
            os.close(master)
            os.close(slave)

    @unittest.skipUnless(KERNEL, "set KERUBA_SSH_TEST_KERNEL to an Image or build")
    def test_live_shell_ctrl_c_and_local_terminal_restore(self):
        self.exercise_terminal(hangup=False)

    @unittest.skipUnless(KERNEL, "set KERUBA_SSH_TEST_KERNEL to an Image or build")
    def test_live_shell_hangup_stops_the_guest_and_restores_terminal(self):
        self.exercise_terminal(hangup=True)

    @unittest.skipUnless(KERNEL and SMP_CPUS is not None,
                         "set KERUBA_SSH_TEST_KERNEL and KERUBA_SMP_CPUS to exercise SMP")
    def test_live_shell_smp_affinity(self):
        self.exercise_terminal(hangup=False, cpus=SMP_CPUS)

    @unittest.skipUnless(DISK_KERNEL, "set KERUBA_SSH_DISK_KERNEL to a network,disk Image or build")
    def test_live_shell_journal_persists_on_a_readonly_reboot(self):
        fixture = runpy.run_path(str(ROOT / "compat/ext4/fixture.py"))
        with tempfile.TemporaryDirectory() as folder:
            disk = Path(folder) / "data, volume.img"
            fixture["create"](disk, journal=True, inodes=4096, empty=True)
            self.exercise_terminal(hangup=False, cpus=SMP_CPUS, disk=disk)
            fixture["check"](disk)
            digest = M["DRIVER"]["sha"](disk)
            self.exercise_terminal(hangup=False, cpus=SMP_CPUS, disk=disk, readonly=True)
            self.assertEqual(M["DRIVER"]["sha"](disk), digest)
            fixture["check"](disk)

    def exercise_terminal(self, *, hangup, cpus=None, disk=None, readonly=False):
        if cpus is not None and disk is None:
            steps = runpy.run_path(str(ROOT / "compat/shell/test_shell.py"))["smp_steps"](cpus)
        master, slave = pty.openpty()
        process = None
        transcript = bytearray()
        cursor = 0
        deadline = time.monotonic() + 50

        def wait_for(token):
            nonlocal cursor
            while True:
                offset = transcript.find(token, cursor)
                if offset >= 0:
                    cursor = offset + len(token)
                    return
                delay = max(0, deadline - time.monotonic())
                if not select.select([master], [], [], min(delay, 0.25))[0]:
                    if delay == 0 or (process is not None and process.poll() is not None):
                        self.fail(f"no {token!r} in transcript {bytes(transcript)!r}")
                    continue
                data = os.read(master, 4096)
                if not data:
                    self.fail(f"terminal ended before {token!r}: {bytes(transcript)!r}")
                transcript.extend(data)

        try:
            prev = terminal_config(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
            env = {**os.environ, "TERM": "dumb"}
            command = [sys.executable, "-B", str(LAUNCHER)]
            kernel = DISK_KERNEL if disk else KERNEL
            if kernel != "build":
                command.extend(("--kernel", kernel))
            if disk:
                command.extend(("--disk", str(disk)))
                if readonly:
                    command.append("--read-only")
            if cpus is not None:
                command.extend(("--cpus", cpus))
            process = subprocess.Popen(
                command,
                stdin=slave, stdout=slave, stderr=slave, env=env,
                start_new_session=True,
            )
            wait_for(PROMPT)
            os.write(master, b"stty size; id -u; ls /bin/ls\n")
            wait_for(b"\r\n24 80\r\n0\r\n/bin/ls\r\n")
            wait_for(PROMPT)
            os.write(master, b"tty; cat /proc/1/comm /proc/$PPID/comm\n")
            wait_for(b"\r\n/dev/pts/0\r\ndropbear\r\ndropbear\r\n")
            wait_for(PROMPT)
            if disk is not None:
                os.write(master, b"cat /proc/mounts\n")
                mode = b"ro" if readonly else b"rw"
                wait_for(b"\r\n/dev/vda /mnt ext4 " + mode + b",relatime 0 0\r\n")
                wait_for(PROMPT)
                if not readonly:
                    os.write(master, b"echo saved-over-ssh >/mnt/message && sync /mnt/message\n")
                    wait_for(PROMPT)
                os.write(master, b"cat /mnt/message\n")
                wait_for(b"\r\nsaved-over-ssh\r\n")
                wait_for(PROMPT)
                os.write(master, b"exit\n")
                expected = 0
            elif cpus is not None:
                for line, output in steps:
                    os.write(master, line + b"\n")
                    wait_for(output)
                    wait_for(PROMPT)
                os.write(master, b"exit\n")
                expected = 0
            elif hangup:
                processes = subprocess.check_output(
                    ["/bin/ps", "-A", "-o", "pid=", "-o", "ppid=", "-o", "comm="], text=True,
                )
                children = [line.split(maxsplit=2) for line in processes.splitlines()]
                qemu = [
                    int(pid) for pid, parent, binary in children
                    if int(parent) == process.pid and Path(binary).name.startswith("qemu-system")
                ]
                self.assertEqual(len(qemu), 1)
                process.send_signal(signal.SIGHUP)
                expected = 128 + signal.SIGHUP
            else:
                os.write(master, b"printf 'INT-READY\\n'; while :; do :; done\n")
                wait_for(b"\r\nINT-READY\r\n")
                os.write(master, b"\x03")
                wait_for(PROMPT)
                os.write(master, b"printf 'POST-INTERRUPT\\n'\n")
                wait_for(b"\r\nPOST-INTERRUPT\r\n")
                wait_for(PROMPT)
                os.write(master, b"exit 7\n")
                expected = 7
            # OpenSSH drains terminal output while restoring canonical mode.
            drain_deadline = time.monotonic() + 12
            while process.poll() is None and time.monotonic() < drain_deadline:
                if select.select([master], [], [], 0.1)[0]:
                    transcript.extend(os.read(master, 4096))
            self.assertEqual(process.poll(), expected, bytes(transcript))
            self.assertEqual(terminal_config(slave), prev)
            if hangup:
                with self.assertRaises(ProcessLookupError):
                    os.kill(qemu[0], 0)
        finally:
            if process is not None and process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    unittest.main()
