#!/usr/bin/env python3
"""Host unit tests for compat/run-linux-reference.py.

These exercise the observation parser, the raw-byte reader, the host
deadline and the command-line conventions without a real QEMU boot:
malformed, duplicated, reordered and truncated frames, banner and power-down
placeholders, bare carriage returns, usage exits, the per-run scratch and
container-compiler conventions, and a fake emulator for bounded teardown.
Run with `python3 compat/test_run_linux_reference.py`.
"""

import importlib.util
import os
import shutil
import signal
import stat
import tempfile
import threading
import time
import unittest
import unittest.mock

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location(
    "run_linux_reference", os.path.join(HERE, "run-linux-reference.py"))
RUNNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RUNNER)

BANNER = ("[    0.000000] Linux version 6.12.121 (builder@keruba) "
          "(aarch64-linux-gnu-gcc (Debian 12.2.0) 12.2.0) "
          "#1 SMP PREEMPT Thu Dec 10 07:02:39 UTC 2026")
POWERDOWN = "[    1.000000] reboot: Power down"
FRAMES = list(RUNNER.EXPECTED_FRAMES)


def log(lines, eol="\n"):
    return "".join(line + eol for line in lines)


def good_log(eol="\n"):
    return log([BANNER] + FRAMES + [POWERDOWN], eol)


def good_lines():
    return [BANNER] + FRAMES + [POWERDOWN]


class CheckLogTest(unittest.TestCase):
    def accept(self, lines, eol="\n"):
        info = RUNNER.check_log(log(lines, eol))
        self.assertEqual(info["banner"], "6.12.121")

    def reject(self, lines, eol="\n"):
        with self.assertRaises(RUNNER.CheckError):
            RUNNER.check_log(log(lines, eol))

    def test_accepts_the_expected_frames(self):
        self.accept(good_lines())

    def test_accepts_crlf_complete_lines(self):
        self.accept(good_lines(), eol="\r\n")

    def test_rejects_missing_frame(self):
        self.reject(good_lines()[:-2] + [POWERDOWN])

    def test_rejects_duplicate_frame(self):
        self.reject([BANNER] + FRAMES + [FRAMES[1], POWERDOWN])

    def test_rejects_reordered_frames(self):
        self.reject([BANNER, FRAMES[0], FRAMES[1], FRAMES[3], FRAMES[2], POWERDOWN])

    def test_rejects_other_hex(self):
        wrong = FRAMES[1].replace("4b4552554241204d33000a", "4b4552554241204d330a")
        self.reject([BANNER, FRAMES[0], wrong] + FRAMES[2:] + [POWERDOWN])

    def test_rejects_no_eof_and_overflow(self):
        self.reject(good_lines()[:2] + [FRAMES[1].replace("eof=1", "eof=0")] +
                    FRAMES[2:] + [POWERDOWN])
        self.reject(good_lines()[:2] + [FRAMES[1].replace("overflow=0", "overflow=1")] +
                    FRAMES[2:] + [POWERDOWN])

    def test_rejects_other_termination(self):
        self.reject([BANNER] + FRAMES[:2] +
                    ["KERUBA-ORACLE v1 exit kind=signaled sig=11"] + FRAMES[3:] +
                    [POWERDOWN])
        self.reject([BANNER] + FRAMES[:2] +
                    ["KERUBA-ORACLE v1 exit kind=timeout"] + FRAMES[3:] +
                    [POWERDOWN])

    def test_rejects_closure_first_hang_record(self):
        # A fixture that closes stdout and then hangs: EOF with no bytes, then
        # the collector's own timeout. Never a passing observation.
        self.reject([BANNER, FRAMES[0],
                     "KERUBA-ORACLE v1 stdout len=0 eof=1 hex= overflow=0",
                     "KERUBA-ORACLE v1 exit kind=timeout", FRAMES[3],
                     POWERDOWN])

    def test_rejects_bare_cr_inside_a_record(self):
        self.reject(["note\rtruncated"] + good_lines())

    def test_rejects_extra_frame_line(self):
        self.reject([BANNER] + FRAMES + ["KERUBA-ORACLE v1 extra"] + [POWERDOWN])
        self.reject([BANNER] + FRAMES + ["KERUBA-ORACLE v2 exit kind=signaled"] +
                    [POWERDOWN])
        self.reject([BANNER] + FRAMES + ["  KERUBA-ORACLE v1 end"] + [POWERDOWN])
        self.reject([BANNER] + FRAMES[:-1] + [FRAMES[-1] + " "] + [POWERDOWN])

    def test_rejects_frame_that_is_not_at_line_start(self):
        self.reject([BANNER, "[  0.1] " + FRAMES[0]] + FRAMES[1:] + [POWERDOWN])

    def test_rejects_unterminated_tail(self):
        with self.assertRaises(RUNNER.CheckError):
            RUNNER.check_log(good_log()[:-1])

    def test_rejects_guest_failure_text(self):
        for text in ("[  0.2] Kernel panic - not syncing: boom",
                     "[  0.2] Unable to handle kernel NULL pointer dereference",
                     "[  0.2] BUG: unable to handle page fault",
                     "[  0.2] Call trace:"):
            self.reject([BANNER] + FRAMES + [text, POWERDOWN])

    def test_accepts_the_full_release_record(self):
        self.accept(good_lines())

    def test_rejects_truncated_or_altered_banners(self):
        self.reject(FRAMES + [POWERDOWN])  # none
        self.reject([BANNER, BANNER] + FRAMES + [POWERDOWN])  # two boots
        self.reject(["[    0.000000] Linux version 6.12.121 ("] + FRAMES +
                    [POWERDOWN])  # a prefix is not a record
        self.reject(["[    0.0] Linux version 6.12.121 (x) (gcc) #1 SMP"] +
                    FRAMES + [POWERDOWN])  # no PREEMPT record
        self.reject(["[    0.0] Linux version 6.12.122 (x) (gcc) "
                     "#1 SMP PREEMPT Thu Dec 10 2026"] + FRAMES + [POWERDOWN])
        self.reject(["Linux version 6.12.121 (x) (gcc) #1 SMP PREEMPT Thu"] +
                    FRAMES + [POWERDOWN])  # not a kernel message line
        self.reject(FRAMES + [BANNER, POWERDOWN])  # banner after begin

    def test_rejects_bare_cr_inside_the_banner(self):
        corrupted = BANNER.replace("(builder@keruba)",
                                   "(builder@keruba)\rquoted text")
        self.reject([corrupted] + FRAMES + [POWERDOWN])

    def test_rejects_powerdown_problems(self):
        self.reject([BANNER] + FRAMES)  # none
        self.reject([BANNER, FRAMES[0], POWERDOWN] + FRAMES[1:])  # early
        self.reject(good_lines() + [POWERDOWN])  # repeated
        self.reject([BANNER] + FRAMES +
                    ["[    1.0] reboot: Power down now"])
        self.reject([BANNER] + FRAMES + ["reboot: Power down"])  # no timestamp
        self.reject(good_lines() + ["[    1.1] printk: still here"])


class ReadLogTest(unittest.TestCase):
    def read(self, data):
        with tempfile.TemporaryDirectory() as directory:
            path = os.path.join(directory, "serial.log")
            with open(path, "wb") as handle:
                handle.write(data)
            return RUNNER.read_log(path)

    def test_reader_returns_raw_bytes(self):
        raw = good_log().encode()
        self.assertIsInstance(self.read(raw), bytes)
        self.assertEqual(self.read(raw), raw)

    def test_preserves_bytes_so_a_bare_cr_cannot_split_lines(self):
        raw = (BANNER + "\r" + log(FRAMES + [POWERDOWN])).encode()
        self.assertEqual(self.read(raw), raw)
        with self.assertRaises(RUNNER.CheckError):
            RUNNER.check_log(self.read(raw))

    def test_crlf_file_still_parses(self):
        RUNNER.check_log(self.read(good_log(eol="\r\n").encode()))

    def test_trailing_partial_record_is_rejected(self):
        raw = (good_log() + "KERUBA-ORACLE v1").encode()
        with self.assertRaises(RUNNER.CheckError):
            RUNNER.check_log(self.read(raw))

    def test_trailing_complete_line_after_powerdown_is_rejected(self):
        raw = (good_log() + "[    1.1] printk: still here\n").encode()
        with self.assertRaises(RUNNER.CheckError):
            RUNNER.check_log(self.read(raw))


class UsageTest(unittest.TestCase):
    def test_missing_required_arguments_exit_4(self):
        self.assertEqual(RUNNER.main([]), 4)
        self.assertEqual(RUNNER.main(["--image", "x"]), 4)

    def test_removed_development_flags_exit_4(self):
        for flag in ("--check-log", "--fixture-src", "--collector-src",
                     "--allow-unpinned-qemu"):
            self.assertEqual(RUNNER.main(["--image", "x", "--config", "x", flag, "y"]), 4)

    def test_timeout_must_be_finite_and_positive(self):
        for value in ("nan", "inf", "-inf", "0", "-1"):
            self.assertEqual(
                RUNNER.main(["--image", "x", "--config", "x",
                             "--timeout", value]), 4)


class ScratchTest(unittest.TestCase):
    def test_each_run_gets_a_new_child_of_the_given_parent(self):
        with tempfile.TemporaryDirectory() as parent:
            first = RUNNER.make_scratch(parent)
            second = RUNNER.make_scratch(parent)
            try:
                self.assertNotEqual(first, second)
                for path in (first, second):
                    self.assertTrue(path.startswith(parent))
                    self.assertTrue(os.path.isdir(path))
                    self.assertTrue(os.path.basename(path).startswith(
                        RUNNER.SCRATCH_PREFIX))
            finally:
                shutil.rmtree(first)
                shutil.rmtree(second)


class CompilerConventionTest(unittest.TestCase):
    def test_workdir_token_is_substituted(self):
        self.assertEqual(
            RUNNER.compiler_command(
                ["docker", "exec", "-w", "{workdir}", "cc"], "/runs/one"),
            ["docker", "exec", "-w", "/runs/one", "cc"])

    def test_compiler_sees_the_run_directory_through_the_convention(self):
        with tempfile.TemporaryDirectory() as workdir:
            stub = os.path.join(workdir, "cc.sh")
            with open(stub, "w") as handle:
                handle.write(
                    "#!/bin/sh\n"
                    "if [ \"$1\" = \"--version\" ]; then echo stub-cc 1; exit 0; fi\n"
                    "test -n \"$KERUBA_WORKDIR\" || exit 9\n"
                    "echo \"pwd=$(pwd -P)\" >> \"$KERUBA_WORKDIR/convention.txt\"\n"
                    "out=\n"
                    "while [ $# -gt 0 ]; do\n"
                    "  if [ \"$1\" = \"-o\" ]; then out=$2; fi\n"
                    "  shift\n"
                    "done\n"
                    "[ -n \"$out\" ] || exit 8\n"
                    ": > \"$out\"\n")
            os.chmod(stub, os.stat(stub).st_mode | stat.S_IEXEC)
            env = os.environ.copy()
            env["KERUBA_WORKDIR"] = workdir
            fixture, init, compiler, argv = RUNNER.build_guest(
                workdir, [stub], env)
            self.assertTrue(os.path.isfile(fixture))
            self.assertTrue(os.path.isfile(init))
            self.assertIn("stub-cc 1", compiler)
            self.assertIn(stub, argv)
            self.assertIn("-Wl,--build-id=none", argv)
            with open(os.path.join(workdir, "convention.txt")) as handle:
                observed = handle.read().splitlines()
            self.assertEqual(len(observed), 2)
            self.assertEqual(observed[0], "pwd=%s" % os.path.realpath(workdir))


class LifecycleTest(unittest.TestCase):
    def make_fake_emulator(self, directory, ignore_term=False):
        script = os.path.join(directory, "fake-emulator.sh")
        pidfile = os.path.join(directory, "emulator.pid")
        marker = os.path.join(directory, "emulator.started")
        lines = ["#!/bin/sh"]
        if ignore_term:
            lines.append("trap '' TERM")
        lines += [": > '%s'" % marker, "echo $$ > '%s'" % pidfile,
                  "while :; do sleep 1; done"]
        with open(script, "w") as handle:
            handle.write("\n".join(lines) + "\n")
        os.chmod(script, os.stat(script).st_mode | stat.S_IEXEC)
        return script, pidfile, marker

    def read_pid(self, path):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            if os.path.exists(path):
                with open(path) as handle:
                    return int(handle.read().strip())
            time.sleep(0.01)
        self.fail("fake emulator never started")

    def assert_gone(self, pid):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.05)
        self.fail("process %d survived teardown" % pid)

    def test_host_deadline_stops_a_running_emulator(self):
        with tempfile.TemporaryDirectory() as directory:
            script, pidfile, marker = self.make_fake_emulator(directory)
            started = time.monotonic()
            argv, status, serial, stderr = RUNNER.run_qemu(
                script, "image", "initramfs", directory,
                os.environ.copy(), 0.3)
            self.assertLess(time.monotonic() - started, 5)
            self.assertIsNone(status)
            self.assertIn(script, argv)
            self.assertTrue(os.path.exists(marker))
            self.assert_gone(self.read_pid(pidfile))

    def test_signal_is_deferred_and_teardown_is_bounded(self):
        with tempfile.TemporaryDirectory() as directory:
            script, pidfile, marker = self.make_fake_emulator(
                directory, ignore_term=True)
            before = signal.getsignal(signal.SIGTERM)
            started = time.monotonic()

            def signal_when_running():
                deadline = time.monotonic() + 5
                while not os.path.exists(marker) and time.monotonic() < deadline:
                    time.sleep(0.01)
                os.kill(os.getpid(), signal.SIGTERM)

            sender = threading.Thread(target=signal_when_running)
            sender.start()
            try:
                with self.assertRaises(KeyboardInterrupt):
                    RUNNER.run_qemu(script, "image", "initramfs", directory,
                                    os.environ.copy(), 30)
            finally:
                sender.join()
            # SIGTERM is ignored by the fake emulator, so teardown must fall
            # through to SIGKILL without hanging on the bounded reap.
            self.assertLess(time.monotonic() - started, 15)
            self.assertIs(signal.getsignal(signal.SIGTERM), before)
            self.assert_gone(self.read_pid(pidfile))

    def test_signal_after_emulator_exit_still_cancels(self):
        class FakeProcess:
            pid = None
            returncode = 0

            def __init__(self):
                self.polls = 0

            def poll(self):
                self.polls += 1
                if self.polls == 2:
                    # The emulator has already exited; the signal arrives
                    # between the final poll and cleanup.
                    os.kill(os.getpid(), signal.SIGTERM)
                    return 0
                return None if self.polls == 1 else 0

            def wait(self, timeout=None):
                return self.returncode

        fake = FakeProcess()
        before = signal.getsignal(signal.SIGTERM)
        with tempfile.TemporaryDirectory() as directory, \
                unittest.mock.patch.object(RUNNER.subprocess, "Popen",
                                           return_value=fake):
            with self.assertRaises(KeyboardInterrupt):
                RUNNER.run_qemu("fake-emulator", "image", "initramfs",
                                directory, os.environ.copy(), 30)
        self.assertIs(signal.getsignal(signal.SIGTERM), before)

    def test_unreaped_sigkill_is_an_environment_error(self):
        class Stubborn:
            pid = 999999999

            def wait(self, timeout=None):
                raise RUNNER.subprocess.TimeoutExpired("qemu", timeout)

        with unittest.mock.patch.object(RUNNER.os, "getpgid",
                                        lambda pid: pid), \
                unittest.mock.patch.object(RUNNER.os, "killpg",
                                           lambda pid, sig: None):
            with self.assertRaises(RUNNER.EnvError):
                RUNNER.terminate_group(Stubborn())


class TransportFailureTest(unittest.TestCase):
    def run_transport(self, status, serial_bytes):
        """Run one stubbed end-to-end pass and return (error, manifest)."""
        with tempfile.TemporaryDirectory() as directory:
            image = os.path.join(directory, "Image")
            with open(image, "wb") as handle:
                handle.write(b"\0" * 64)
            config = os.path.join(directory, "config")
            with open(config, "wb") as handle:
                handle.write(b"config")
            serial = os.path.join(directory, "serial.log")
            if serial_bytes is not None:
                with open(serial, "wb") as handle:
                    handle.write(serial_bytes)
            stderr = os.path.join(directory, "qemu-stderr.log")
            with open(stderr, "wb") as handle:
                handle.write(b"qemu failed\n")
            args = RUNNER.argparse.Namespace(
                image=image, config=config,
                qemu=os.path.abspath(os.sys.executable), cc="cc",
                workdir=directory, keep=True, timeout=120.0)
            scratch = {}

            def build_guest(workdir, command, env):
                fixture = os.path.join(workdir, "fixture")
                init = os.path.join(workdir, "init")
                for path in (fixture, init):
                    with open(path, "wb") as handle:
                        handle.write(b"stub")
                return fixture, init, "stub-cc 1", "stub-cc -o fixture"

            def sha256_file(path):
                return (RUNNER.CONFIG_SHA256 if path == config else "0" * 64)

            with unittest.mock.patch.multiple(
                    RUNNER, sha256_file=sha256_file,
                    first_line=lambda command, env: "QEMU emulator version "
                                                   + RUNNER.QEMU_VERSION,
                    build_guest=build_guest,
                    check_elf=lambda name, data: None,
                    check_arm64_image=lambda header: None,
                    run_qemu=lambda *a, **k: (["qemu"], status, serial, stderr)):
                with self.assertRaises((RUNNER.CheckError,
                                        RUNNER.EnvError)) as caught:
                    RUNNER.run(args, scratch)
            manifest = os.path.join(scratch["workdir"], "manifest.txt")
            with open(manifest) as handle:
                text = handle.read()
        return caught.exception, text

    def test_nonzero_qemu_writes_a_failure_manifest(self):
        error, text = self.run_transport(7, good_log().encode())
        self.assertIsInstance(error, RUNNER.CheckError)
        self.assertIn("transport failure", str(error))
        self.assertIn("result=fail", text)
        self.assertIn("qemu_exit=7", text)
        self.assertIn("qemu_stderr_sha256=", text)

    def test_nonzero_qemu_without_a_serial_log(self):
        # QEMU can fail before it creates the serial file; that is still a
        # transport failure with a manifest, not an unreadable-serial error.
        error, text = self.run_transport(7, None)
        self.assertIsInstance(error, RUNNER.CheckError)
        self.assertIn("transport failure", str(error))
        self.assertIn("result=fail", text)
        self.assertIn("qemu_exit=7", text)
        self.assertIn("serial_sha256=<missing>", text)

    def test_clean_exit_without_a_serial_log_is_an_environment_error(self):
        error, text = self.run_transport(0, None)
        self.assertIsInstance(error, RUNNER.EnvError)
        self.assertIn("unreadable", str(error))
        self.assertIn("result=fail", text)
        self.assertIn("qemu_exit=0", text)
        self.assertIn("serial_sha256=<missing>", text)


class PackTest(unittest.TestCase):
    def test_initramfs_is_aligned_deterministic_and_holds_both_files(self):
        first = RUNNER.pack_newc(b"fixture-bytes", b"init-bytes")
        second = RUNNER.pack_newc(b"fixture-bytes", b"init-bytes")
        self.assertEqual(first, second)
        self.assertEqual(len(first) % 4, 0)
        self.assertIn(b"fixture-bytes", first)
        self.assertIn(b"init-bytes", first)
        self.assertIn(b"TRAILER!!!", first)


if __name__ == "__main__":
    unittest.main()
