# SPDX-License-Identifier: MIT
"""Offline checks for the Dropbear archive, launch controls and observations."""

import base64
from hashlib import sha256
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

DRIVER = runpy.run_path(str(Path(__file__).with_name("run-ssh-reference.py")))


def unpack_newc(archive):
    """Read a fixture archive, including raw modes and device numbers."""
    entries = {}
    offset = 0
    while offset < len(archive):
        header = archive[offset:offset + 110]
        if header[:6] != b"070701":
            raise ValueError("bad fixture header")
        fields = [int(header[i:i + 8], 16) for i in range(6, 110, 8)]
        name_length = fields[11]
        name = archive[offset + 110:offset + 109 + name_length].decode("ascii")
        offset = (offset + 110 + name_length + 3) & ~3
        if name == "TRAILER!!!":
            if any(archive[offset:]) or len(archive) % 512:
                raise ValueError("bad fixture padding")
            return entries
        size = fields[6]
        if name in entries:
            raise ValueError("duplicate fixture entry")
        entries[name] = (fields[1], fields[9], fields[10], archive[offset:offset + size])
        offset = (offset + size + 3) & ~3
    raise ValueError("missing fixture trailer")


class ArchiveTests(unittest.TestCase):
    def test_device_only_smoke_has_no_host_port(self):
        launch = DRIVER["qemu_command"]("qemu", Path("/kernel"), "/test/initrd", None, None)
        self.assertEqual(launch[launch.index("-serial") + 1], "stdio")
        self.assertEqual(launch[launch.index("-netdev") + 1], "user,id=net0,restrict=on,ipv6=off")
        self.assertNotIn("hostfwd", " ".join(launch))

    def test_optional_data_disk_mounts_before_the_regular_init(self):
        pack = DRIVER["make_archive"]
        args = (b"busybox", b"server", b"fixture", b"fixture")
        plain = unpack_newc(pack(*args))
        self.assertNotIn("dev/vda", plain)
        for mode in ("ro", "rw"):
            mounted = unpack_newc(pack(*args, disk_mode=mode))
            self.assertEqual(mounted["dev/vda"], (0o60600, 254, 0, b""))
            self.assertEqual(mounted["mnt"][0], 0o40755)
            self.assertIn(f"-o {mode} /dev/vda /mnt".encode(), mounted["init"][3])
            self.assertEqual(mounted["sbin/network-init"], plain["init"])
        with self.assertRaises(ValueError):
            pack(*args, disk_mode="invalid")

    def test_determinism_and_protected_credentials(self):
        pack = DRIVER["make_archive"]
        args = (b"busybox fixture", b"server fixture", b"fake host fixture", b"fake auth fixture")
        archive = pack(*args)
        self.assertEqual(archive, pack(*args))
        entries = unpack_newc(archive)
        self.assertEqual(sha256(archive).hexdigest(), "d22b31c6e66d2beee33acebbf7825956b4afbc4603cbcc9d73c52fe4f2a90a61")
        self.assertEqual(sha256(pack(*args, pty=True)).hexdigest(), "27be5f681a67b2ed7b08153013f1d94ea22ed37c0f36693a38604ac0d030b0b6")
        self.assertNotIn("dev/zero", entries)
        self.assertNotIn("dev/full", entries)
        self.assertEqual(entries["etc/dropbear/host_ed25519_key"], (0o100600, 0, 0, args[2]))
        self.assertEqual(entries["root/.ssh/authorized_keys"], (0o100600, 0, 0, args[3] + b"\n"))
        self.assertEqual(entries["root/.ssh"][0], 0o40700)
        self.assertEqual(entries["dev/ptmx"][:3], (0o20666, 5, 2))
        self.assertEqual(entries["dev/urandom"][:3], (0o20666, 1, 9))
        self.assertEqual(entries["bin/sh"], (0o120777, 0, 0, b"busybox"))
        self.assertNotIn("etc/keruba-ssh-pty", entries)
        self.assertEqual(unpack_newc(pack(*args, pty=True))["etc/keruba-ssh-pty"], (0o100444, 0, 0, b""))
        terminal = unpack_newc(pack(*args, applets=("sh", "busybox", "ls", "id")))
        self.assertEqual(terminal["bin/sh"], entries["bin/sh"])
        self.assertEqual(terminal["bin/busybox"], entries["bin/busybox"])
        self.assertEqual(terminal["bin/ls"], (0o120777, 0, 0, b"busybox"))
        self.assertEqual(terminal["bin/id"], terminal["bin/ls"])
        self.assertEqual(terminal["dev/zero"], (0o20666, 1, 5, b""))
        self.assertEqual(terminal["dev/full"], (0o20666, 1, 7, b""))
        root = Path(__file__).resolve().parents[2]
        applets = runpy.run_path(str(root / "scripts/linux_shell.py"))["APPLETS"]
        interactive = unpack_newc(pack(*args, pty=True, applets=applets))
        self.assertEqual(len(interactive) + 1, 97)
        for name in ("cmp", "truncate", "awk", "uniq", "diff", "gzip", "gunzip", "taskset", "nproc"):
            self.assertEqual(interactive["bin/" + name], (0o120777, 0, 0, b"busybox"))

    def test_sensitive_named_files_are_created_mode_600(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "placeholder"
            DRIVER["write_private"](path, b"synthetic")
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
            with self.assertRaises(FileExistsError):
                DRIVER["write_private"](path, b"overwrite")


class CleanupTests(unittest.TestCase):
    def test_hangup_removes_scratch_and_core_limits_are_inherited(self):
        driver = str(Path(__file__).with_name("run-ssh-reference.py"))
        script = """
import ctypes
import os
import resource
import runpy
import signal
import subprocess
import sys

driver = runpy.run_path(sys.argv[1])
previous = signal.getsignal(signal.SIGHUP)
try:
    with driver["protected_session"]():
        assert resource.getrlimit(resource.RLIMIT_CORE) == (0, 0)
        if sys.platform == "linux":
            assert ctypes.CDLL(None).prctl(3, 0, 0, 0, 0) == 0
        code = "import resource; assert resource.getrlimit(resource.RLIMIT_CORE) == (0, 0)"
        subprocess.run([sys.executable, "-c", code], check=True)
        with driver["private_directory"]() as scratch:
            driver["write_private"](scratch / "fixture", b"synthetic")
            os.kill(os.getpid(), signal.SIGHUP)
except driver["Interrupted"] as error:
    assert error.signum == signal.SIGHUP
    assert not scratch.exists()
    assert signal.getsignal(signal.SIGHUP) == previous
else:
    raise AssertionError("SIGHUP did not interrupt the session")
"""
        subprocess.run([sys.executable, "-B", "-c", script, driver], check=True, timeout=10)

    def test_hangup_during_cleanup_is_delivered_after_unlink(self):
        driver = str(Path(__file__).with_name("run-ssh-reference.py"))
        script = """
from pathlib import Path
import os
import runpy
import signal
import sys

driver = runpy.run_path(sys.argv[1])
try:
    with driver["protected_session"]():
        with driver["private_directory"]() as scratch:
            (scratch / "fixture").touch()
            with driver["finish_cleanup"]():
                os.kill(os.getpid(), signal.SIGHUP)
                (scratch / "fixture").unlink()
except driver["Interrupted"] as error:
    assert error.signum == signal.SIGHUP
    assert not scratch.exists()
else:
    raise AssertionError("the pending SIGHUP was lost")
"""
        subprocess.run([sys.executable, "-B", "-c", script, driver], check=True, timeout=10)


class LaunchTests(unittest.TestCase):
    def test_docker_start_failure_names_the_platform_without_printing_helper_output(self):
        for x86, platform in ((True, "linux/amd64"), (False, "linux/arm64")):
            args = SimpleNamespace(x86_64=x86, docker=sys.executable, docker_context="desktop-linux",
                                   dropbearkey=Path("/guest/dropbearkey"))
            responses = [subprocess.CompletedProcess([], 0, stdout=b"unix:///tmp/docker.sock\n"),
                         subprocess.CompletedProcess([], 125, stdout=b"private output", stderr=b"private error")]
            with self.subTest(platform=platform), patch.object(subprocess, "run", side_effect=responses) as run:
                with self.assertRaisesRegex(DRIVER["RunError"], platform) as failure:
                    DRIVER["container_host_key"](args, Path("/tmp/key helper"), {})
                argv = run.call_args.args[0]
                self.assertEqual(argv[argv.index("--platform") + 1], platform)
                self.assertIn("--pull=never", argv)
                self.assertIn(DRIVER["CONTAINER"], str(failure.exception))
                self.assertNotIn("private", str(failure.exception))

    def test_qemu_has_only_restricted_loopback_host_forward(self):
        launch = DRIVER["qemu_command"]("qemu", Path("/kernel"), "/temp/boot", "/logs/serial", 30022)
        self.assertEqual(launch[launch.index("-netdev") + 1], (
            "user,id=net0,restrict=on,ipv6=off,hostfwd=tcp:127.0.0.1:30022-10.0.2.15:22"
        ))
        self.assertEqual(launch.count("-netdev"), 1)
        self.assertNotIn("-enable-kvm", launch)
        self.assertIn("virtio-mmio.force-legacy=false", launch)
        self.assertIn("virtio-rng-device,rng=rng0", launch)

    def test_ssh_has_only_disposable_identity_and_strict_host_key(self):
        launch = DRIVER["ssh_command"]("ssh", 30022, "/temp/id", "/temp/known")
        self.assertEqual(launch[:6], ["ssh", "-T", "-F", "/dev/null", "-i", "/temp/id"])
        self.assertEqual(launch.count("-i"), 1)
        self.assertIn("IdentityAgent=none", launch)
        self.assertIn("IdentitiesOnly=yes", launch)
        self.assertIn("StrictHostKeyChecking=yes", launch)
        self.assertIn("HostKeyAlgorithms=ssh-ed25519", launch)
        self.assertIn("GlobalKnownHostsFile=/dev/null", launch)
        self.assertIn("UserKnownHostsFile=/temp/known", launch)
        self.assertIn("ClearAllForwardings=yes", launch)
        self.assertIn("root@127.0.0.1", launch)
        forced = DRIVER["ssh_command"]("ssh", 30022, "/temp/id", "/temp/known", pty=True)
        self.assertEqual(forced[1], "-tt")

    def test_only_complete_ed25519_key_line_is_accepted(self):
        public = base64.b64encode(b"\0\0\0\x0bssh-ed25519\0\0\0\x20" + bytes(32))
        line = b"ssh-ed25519 " + public
        self.assertEqual(DRIVER["key_line"](line + b" comment\n"), line)
        with self.assertRaises(DRIVER["RunError"]):
            DRIVER["key_line"](line + b"\n" + line + b"\n")

    def test_wrong_bytes_or_status_are_rejected(self):
        command = ["ssh"]
        status, stdout, stderr = (DRIVER[name] for name in ("EXIT", "STDOUT", "STDERR"))
        compare = DRIVER["compare"]
        compare(subprocess.CompletedProcess(command, status, stdout, stderr))
        for mismatch in (
            (0, stdout, stderr),
            (status, stdout + b"\0", stderr),
            (status, stdout, b""),
        ):
            with self.subTest(mismatch=mismatch), self.assertRaises(DRIVER["RunError"]):
                compare(subprocess.CompletedProcess(command, *mismatch))

    def test_auth_negative_requires_local_denial_and_no_remote_output(self):
        denial = b"root@127.0.0.1: Permission denied (publickey).\r\n"
        rejected = DRIVER["DENIED"]
        compare = DRIVER["compare"]
        compare(subprocess.CompletedProcess(["ssh"], 255, b"", denial), rejected)
        for stdout, stderr in ((b"REMOTE", denial), (b"", b"Connection reset by peer\n")):
            with self.subTest(stdout=stdout, stderr=stderr), self.assertRaises(DRIVER["RunError"]):
                compare(subprocess.CompletedProcess(["ssh"], 255, stdout, stderr), rejected)

    def test_bulk_echo_is_byte_exact_and_contains_every_byte_value(self):
        bulk = DRIVER["LARGE"]
        self.assertGreaterEqual(len(bulk.input), 130 * 1024)
        self.assertEqual(len(set(bulk.input)), 256)
        compare = DRIVER["compare"]
        compare(subprocess.CompletedProcess(["ssh"], 0, bulk.input, b""), bulk)
        damaged = bulk.input[:-1] + bytes([bulk.input[-1] ^ 1])
        with self.assertRaises(DRIVER["RunError"]):
            compare(subprocess.CompletedProcess(["ssh"], 0, damaged, b""), bulk)


if __name__ == "__main__":
    unittest.main()
