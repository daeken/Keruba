# SPDX-License-Identifier: MIT
"""Host-only replay tests using captures from the existing BusyBox runner."""

from argparse import Namespace
from contextlib import redirect_stdout
from copy import deepcopy
from hashlib import sha256
from io import StringIO
import json
from pathlib import Path
import stat
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import review_busybox as reviewer
from test_check_busybox import ENTRY, OBSERVED, TIMINGS, keruba_raw, linux_raw, serial_evidence

CHECK = reviewer.CHECK
REF = reviewer.REF


class ReviewTests(unittest.TestCase):
    def setUp(self):
        directory = TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        linux = self.root / "linux"
        linux.write_bytes(b"pinned Linux")
        keruba = self.root / "keruba"
        keruba.write_bytes(b"Keruba")
        qemu = self.root / "qemu-system-x86_64"
        qemu.write_bytes(b"capture host QEMU")
        qemu.chmod(0o755)
        archive = self.root / "source.cpio"
        busybox = b"pinned BusyBox"
        init = bytearray(64)
        init[:7] = b"\x7fELF\x02\x01\x01"
        init[16:20] = b"\x02\x00\x3e\x00"
        init[24:32] = ENTRY.to_bytes(8, "little")
        E = REF["Entry"]
        archive.write_bytes(REF["pack_newc"]([
            E("init", stat.S_IFREG | 0o755, bytes(init)),
            E("bin/busybox", stat.S_IFREG | 0o755, busybox),
            E("dev/ttyS0", stat.S_IFCHR | 0o600, major=4, minor=64),
        ]))

        def tool_record(path, args):
            self.assertEqual(args, ["--version"])
            return {"path": path, "version": "QEMU emulator version 9.2.1", "sha256": REF["digest"](path)}

        def drive(command, boot):
            self.assertEqual(command[command.index("-smp") + 1], "4")
            serial_evidence(boot)
            raw = (linux_raw(4) if boot.name.startswith("linux-")
                   else keruba_raw(4, archive_size=archive.stat().st_size))
            (boot / "serial.log").write_bytes(raw)
            return raw, 0

        pins = patch.dict(reviewer.PROFILE, LINUX_SHA=REF["digest"](linux),
                          BUSYBOX_SHA=sha256(busybox).hexdigest())
        pins.start()
        self.addCleanup(pins.stop)
        self.out = self.root / "original"
        args = Namespace(out=self.out, qemu=str(qemu), linux=linux, kernel=keruba,
                         archive=archive, cpus=4, accel="kvm", network=True)
        with patch.dict(REF, tool_record=tool_record, drive_qemu=drive):
            CHECK["run"](args)
        qemu.unlink()

    def manifest(self):
        return json.loads((self.out / "manifest.json").read_bytes())

    def replace_manifest(self, manifest):
        REF["record_json"](self.out / "manifest.json", manifest)

    def replace_log(self, run, name, data):
        path = self.out / run / name
        path.write_bytes(data)
        manifest = self.manifest()
        boot = next(record for record in manifest["observations"] if record["run"] == run)
        boot["logs"][name] = REF["digest"](path)
        self.replace_manifest(manifest)

    def test_replays_after_relocation_with_no_qemu_and_no_writes(self):
        destination = self.root / "moved"
        self.out.rename(destination)
        self.out = destination

        def contents():
            return {p.relative_to(self.out): (REF["digest"](p), p.stat().st_mtime_ns)
                    for p in self.out.rglob("*") if p.is_file()}

        before = contents()
        with patch("subprocess.Popen", side_effect=AssertionError("offline review started a process")):
            record = reviewer.review(self.out)
            output = StringIO()
            with redirect_stdout(output):
                self.assertEqual(reviewer.main([str(self.out)]), 0)
        self.assertEqual(contents(), before)
        self.assertEqual(json.loads(output.getvalue()), record)
        self.assertEqual(record["schema"], "keruba-m4-x86-review/1")
        self.assertEqual((record["cpus"], record["accel"], record["network"]), (4, "kvm", True))
        self.assertEqual(record["boots_per_kernel"], 2)
        self.assertEqual(record["matched_cases"], OBSERVED["cases"])
        self.assertEqual(record["interactive"], OBSERVED["interactive"])
        self.assertNotIn(str(self.root), json.dumps(record))

    def test_rejects_changed_snapshot_or_log_before_replay(self):
        archive = self.out / "initramfs.cpio"
        data = archive.read_bytes()
        archive.write_bytes(data + b"extra")
        with self.assertRaisesRegex(CHECK["RunError"], "initramfs.cpio sha256"):
            reviewer.review(self.out)
        archive.write_bytes(data)
        serial = self.out / "keruba-2" / "serial.log"
        serial.write_bytes(serial.read_bytes() + b"extra")
        with self.assertRaisesRegex(ValueError, "serial.log digest differs"):
            reviewer.review(self.out)

    def test_rejects_changed_run_order_and_launch_profile(self):
        original = self.manifest()
        mutation = deepcopy(original)
        mutation["observations"][2], mutation["observations"][3] = (
            mutation["observations"][3], mutation["observations"][2]
        )
        self.replace_manifest(mutation)
        with self.assertRaisesRegex(ValueError, "boot record"):
            reviewer.review(self.out)
        mutation = deepcopy(original)
        argv = mutation["qemu_argv"]["keruba"]
        argv[argv.index("-smp") + 1] = "2"
        self.replace_manifest(mutation)
        with self.assertRaisesRegex(ValueError, "launch profile"):
            reviewer.review(self.out)
        mutation = deepcopy(original)
        for argv in mutation["qemu_argv"].values():
            argv[argv.index("-machine") + 1] = "pc-q35-9.2"
        self.replace_manifest(mutation)
        with self.assertRaisesRegex(ValueError, "launch profile"):
            reviewer.review(self.out)
        mutation = deepcopy(original)
        mutation["network"] = False
        self.replace_manifest(mutation)
        with self.assertRaisesRegex(ValueError, "launch profile"):
            reviewer.review(self.out)

    def test_rejects_rehashed_command_timing_and_input_changes(self):
        timings = deepcopy(TIMINGS)
        timings[2]["sent_ns"] -= 1
        self.replace_log("linux-2", "serial-timing.json", json.dumps(timings).encode())
        with self.assertRaisesRegex(CHECK["RunError"], "before the required pause"):
            reviewer.review(self.out)
        self.replace_log("linux-2", "serial-timing.json", json.dumps(TIMINGS).encode())
        altered = [*CHECK["STDIN_HEX"][:-1], "00"]
        self.replace_log("linux-2", "serial-input.json", json.dumps(altered).encode())
        with self.assertRaisesRegex(ValueError, "interactive input differs"):
            reviewer.review(self.out)

    def test_rejects_rehashed_saved_result_and_observed_cpu_count(self):
        result = deepcopy(OBSERVED)
        result["interactive"]["status"] = ["exit", 0]
        self.replace_log("linux-1", "result.json", json.dumps(result).encode())
        with self.assertRaisesRegex(ValueError, "saved observation differs"):
            reviewer.review(self.out)
        self.replace_log("linux-1", "result.json", json.dumps(OBSERVED).encode())
        self.replace_log("linux-1", "serial.log", linux_raw(3))
        with self.assertRaisesRegex(CHECK["RunError"], "Linux marker"):
            reviewer.review(self.out)

    def test_rejects_matching_report_for_changed_guest_bytes_effects_or_interactive(self):
        for mutation in ("stdout", "effect", "interactive"):
            result = deepcopy(OBSERVED)
            if mutation == "stdout":
                result["cases"]["m3-write-exit"]["stdout_hex"] = "00"
            elif mutation == "effect":
                result["cases"]["busybox-files"]["effects"]["/tmp/m4/sub/payload"]["mode"] ^= 1
            else:
                result["interactive"]["status"] = ["exit", 0]
            size = (self.out / "initramfs.cpio").stat().st_size
            self.replace_log("keruba-2", "serial.log", keruba_raw(4, result, archive_size=size))
            self.replace_log("keruba-2", "result.json", json.dumps(result).encode())
            with self.subTest(mutation=mutation), self.assertRaises(CHECK["RunError"]):
                reviewer.review(self.out)


if __name__ == "__main__":
    unittest.main()
