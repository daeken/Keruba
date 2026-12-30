#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the reviewer against an existing successful --network run, read-only."""
import argparse
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import re
import runpy
import unittest
from unittest.mock import patch

REVIEW = runpy.run_path(str(Path(__file__).with_name("review-linux-check.py")))
ERRORS = (ValueError, REVIEW["SMOKE"]["SmokeError"], REVIEW["SSH"]["RunError"])


class ReviewTests(unittest.TestCase):
    run_dir = None
    standalone = None

    @classmethod
    def setUpClass(cls):
        if cls.run_dir is None:
            raise unittest.SkipTest("supply a completed --network directory to this script")
        cls.original = REVIEW["review"](cls.run_dir)
        if cls.standalone is not None:
            cls.probes = REVIEW["standalone_smp"](cls.standalone, cls.original)

    @classmethod
    def tearDownClass(cls):
        if REVIEW["review"](cls.run_dir) != cls.original:
            raise AssertionError("the original observations changed during the tests")
        if cls.standalone is not None and REVIEW["standalone_smp"](cls.standalone, cls.original) != cls.probes:
            raise AssertionError("the standalone observations changed during the tests")

    @contextmanager
    def reject(self, reason, changes):
        # Only intercept reads of the named evidence. Never edit the run on disk.
        read = Path.read_bytes
        files = {}
        for path, data in changes.items():
            files[path] = data if isinstance(data, bytes) else json.dumps(data).encode()
            self.assertNotEqual(read(path), files[path])

        def observed(path):
            return files[path] if path in files else read(path)

        with patch.object(Path, "read_bytes", observed), self.assertRaisesRegex(ERRORS, reason):
            yield

    def test_incomplete_report(self):
        path = self.run_dir / "manifest.json"
        root = REVIEW["read"](path)
        with self.reject("need successful --network", {path: {**root, "result": "failure"}}):
            REVIEW["review"](self.run_dir)
        root["checks"].pop()
        with self.reject("incomplete run", {path: root}):
            REVIEW["review"](self.run_dir)

    def test_guest_results(self):
        folder = self.run_dir / "guest"
        path = folder / "results.json"
        digest = self.original["kernels"]["image.Image"]
        record = REVIEW["read"](path)
        del record["cases"]["vm"]
        with self.reject("different guest cases", {path: record}):
            REVIEW["guest_probes"](folder, digest, False)
        for case, old, new, reason in (
            ("exec-rollback", b"drained=298", b"drained=297", "memory audit"),
            ("file-io", b"file-io-ok", b"file-io-no", "serial mismatch"),
            ("wrong-ram", b"boot layout", b"boot sector", "unexpected refusal"),
        ):
            with self.subTest(case=case):
                serial = folder / case / "serial.bin"
                changed = serial.read_bytes().replace(old, new)
                record = REVIEW["read"](path)
                record["cases"][case]["serial_sha256"] = hashlib.sha256(changed).hexdigest()
                with self.reject(reason, {path: record, serial: changed}):
                    REVIEW["guest_probes"](folder, digest, False)

    def test_smp_evidence(self):
        if "smp" not in self.original:
            self.skipTest("supply --network --smp evidence")
        multi = self.run_dir / "network-guest-4cpu"
        path = multi / "results.json"
        digest = self.original["kernels"]["network.Image"]
        wrong_count = REVIEW["read"](path)
        wrong_count["cpus"] = 1
        with self.reject("guest profile", {path: wrong_count}):
            REVIEW["guest_probes"](multi, digest, True, 4)
        serial = multi / "preempt/serial.bin"
        wrong_park = serial.read_bytes().replace(b"parked=3", b"parked=2")
        altered = REVIEW["read"](path)
        altered["cases"]["preempt"]["serial_sha256"] = hashlib.sha256(wrong_park).hexdigest()
        with self.reject("SMP shutdown mismatch", {path: altered, serial: wrong_park}):
            REVIEW["guest_probes"](multi, digest, True, 4)
        profile = self.run_dir / "paired-4cpu/manifest.json"
        mismatched = REVIEW["read"](profile)
        mismatched["cpus"] = 2
        with self.reject("wrong BusyBox CPU count", {profile: mismatched}):
            REVIEW["busybox"](self.run_dir, self.original, 4)
        self.check_smp_probes(self.run_dir / "smp", REVIEW["smp_boots"],
                              self.run_dir, self.original, self.original["corpus"])

    def test_standalone_smp(self):
        if self.standalone is None:
            self.skipTest("supply a separate linux_smp.py run")
        self.assertEqual(self.probes["schema"], "keruba-arm64-smp-probes/1")
        self.assertNotIn("interactive_cpus", self.probes)
        self.assertEqual(len(self.probes["boots"]), 12)
        self.assertEqual(len(self.probes["probes"]), 6)
        self.assertEqual(self.probes["kernels"], self.original["kernels"])
        self.assertEqual(self.probes["network_manifest_sha256"], self.original["manifests_sha256"]["manifest.json"])
        check = REVIEW["standalone_smp"]
        for name in ("image.Image", "network.Image"):
            changed = {**self.original, "kernels": {**self.original["kernels"], name: "0" * 64}}
            with self.assertRaisesRegex(ValueError, "wrong SMP kernel"):
                check(self.standalone, changed)
        self.check_smp_probes(self.standalone, check, self.standalone, self.original)

    def check_smp_probes(self, folder, check, *args):
        path = folder / "results.json"
        data = REVIEW["read"](path)
        del data["cases"]["linux-network-3"]
        with self.reject("incomplete SMP boot set", {path: data}):
            check(*args)
        data = REVIEW["read"](path)
        argv = data["cases"]["keruba-2"]["command"]
        argv[argv.index("-smp") + 1] = "1"
        with self.reject("wrong SMP boot command", {path: data}):
            check(*args)
        for pattern, replacement in (
            (rb"timer=\d+", b"timer=0"), (rb"migrations=\d+", b"migrations=0"),
            (rb"overlap_ns=\d+", b"overlap_ns=0"), (rb"parked=3", b"parked=2"),
            (rb"smp-lifetime-status=0", b"smp-lifetime-status=1"),
            (rb"smp-context-status=0", b"smp-context-status=17"),
            (rb"smp-job-control-status=0", b"smp-job-control-status=1"),
            (rb"smp-times-status=0", b"smp-times-status=1"),
            (rb"new=\d+", b"new=1"),
        ):
            with self.subTest(pattern=pattern):
                serial = folder / "keruba-network-4/serial.bin"
                changed = re.sub(pattern, replacement, serial.read_bytes(), count=1)
                data = REVIEW["read"](path)
                data["cases"]["keruba-network-4"]["serial_sha256"] = hashlib.sha256(changed).hexdigest()
                with self.reject("SMP transcript", {path: data, serial: changed}):
                    check(*args)

    def test_serial_transcripts(self):
        for kind, old, new, reason in (
            ("busybox-init", b"init\x00\x00", b"/init\x00", "identity"),
            ("busybox-init", b"/bin/busybox\r\n", b"/init\r\n", "identity"),
            ("shell-metadata", b"renamed-alias-over-fifteen (deleted)", b"other", "metadata transcript differs"),
        ):
            with self.subTest(kind=kind, output=old):
                path = self.run_dir / kind / "manifest.json"
                serial = path.parent / "keruba-2/serial.bin"
                changed = serial.read_bytes().replace(old, new)
                record = REVIEW["read"](path)
                record["boots"][-1]["serial_sha256"] = hashlib.sha256(changed).hexdigest()
                with self.reject(reason, {path: record, serial: changed}):
                    REVIEW["shell_boots"](self.run_dir, self.original["corpus"], kind)

    def test_metadata_inputs(self):
        path = self.run_dir / "shell-metadata/manifest.json"
        record = REVIEW["read"](path)
        record["boots"].pop()
        with self.reject("incomplete shell-metadata boots", {path: record}):
            REVIEW["shell_boots"](self.run_dir, self.original["corpus"], "shell-metadata")
        for name in ("commands.ash", "expected.bin"):
            with self.subTest(name=name), self.reject("BusyBox PID 1 inputs", {path.parent / name: b"other"}):
                REVIEW["shell_boots"](self.run_dir, self.original["corpus"], "shell-metadata")

    def test_ssh_inputs_and_launch(self):
        path = self.run_dir / "ssh/manifest.json"
        root = REVIEW["read"](self.run_dir / "manifest.json")
        for reason in ("SSH binaries", "SSH QEMU command", "SSH client command", "SSH boot evidence"):
            with self.subTest(reason=reason):
                pair = REVIEW["read"](path)
                if reason == "SSH binaries":
                    pair["binaries"]["dropbear"]["sha256"] = "0" * 64
                elif reason == "SSH QEMU command":
                    # All four commands agree with each other but use the wrong RAM size.
                    for boot in pair["boots"]:
                        args = boot["qemu_argv"]
                        args[args.index("-m") + 1] = "256M"
                elif reason == "SSH client command":
                    pair["boots"][0]["ssh_argv"][-1] = "true"
                else:
                    del pair["boots"][0]["evidence_sha256"]["ssh-pty-transcript.bin"]
                with self.reject(reason, {path: pair}):
                    REVIEW["dropbear"](self.run_dir, root, self.original["corpus"])

    def test_concurrent_cpu_profile_and_terminal(self):
        pair = REVIEW["read"](self.run_dir / "ssh/manifest.json")
        for n in ((1, 4) if "smp" in self.original else (1,)):
            folder = self.run_dir / ("concurrent-smp-keruba" if n == 4 else "concurrent-keruba")
            path = folder / "manifest.json"
            check = REVIEW["concurrent"]
            with self.subTest(cpus=n):
                data = REVIEW["read"](path)
                command = data["qemu_argv"]
                command[command.index("-smp") + 1] = "2"
                with self.reject("SSH QEMU command", {path: data}):
                    check(self.run_dir, pair, n)
                transcript = folder / "ssh-pty-transcript.bin"
                changed = transcript.read_bytes().replace(b"\r\n4\r\n", b"\r\n3\r\n") if n == 4 else b""
                data = REVIEW["read"](path)
                data["evidence_sha256"][transcript.name] = hashlib.sha256(changed).hexdigest()
                with self.reject("concurrent PTY transcript", {path: data, transcript: changed}):
                    check(self.run_dir, pair, n)

    def test_ssh_terminal_bytes(self):
        path = self.run_dir / "ssh/manifest.json"
        root = REVIEW["read"](self.run_dir / "manifest.json")
        for old, new in ((b"/dev/pts/0", b"/dev/pts/1"), (b"/sbin/dropbear", b"/bin/busybox")):
            with self.subTest(output=old):
                pair = REVIEW["read"](path)
                changes = {path: pair}
                for boot in pair["boots"]:
                    transcript = path.parent / boot["boot"] / "ssh-pty-transcript.bin"
                    data = transcript.read_bytes().replace(old, new, 1)
                    changes[transcript] = data
                    boot["evidence_sha256"][transcript.name] = hashlib.sha256(data).hexdigest()
                with self.reject("PTY output", changes):
                    REVIEW["dropbear"](self.run_dir, root, self.original["corpus"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path, help="original --network evidence, with or without --stress")
    parser.add_argument("--standalone-smp", type=Path, metavar="DIR",
                        help="also challenge a separate two-profile linux_smp.py run")
    args = parser.parse_args()
    ReviewTests.run_dir = args.run.resolve()
    if args.standalone_smp:
        ReviewTests.standalone = args.standalone_smp.resolve()
    unittest.main(argv=[__file__])
