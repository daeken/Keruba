# SPDX-License-Identifier: MIT
"""Recompute the x86-64 smoke results from complete synthetic captures."""

from contextlib import redirect_stdout
from hashlib import sha256
import io
import json
from pathlib import Path
import runpy
import struct
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import review_smoke as reviewer

CHECK = reviewer.CHECK
PVH = b"Keruba x86_64 / PVH 0x21e0\n"


def pvh_kernel():
    data = bytearray(CHECK["fixture"]())
    header = CHECK["ELF_HEADER"].size
    program = CHECK["PROGRAM_HEADER"]
    second = header + program.size
    data[second:second] = bytes(program.size)
    entry = 0x400000 + second + program.size
    struct.pack_into("<Q", data, 24, entry)
    struct.pack_into("<H", data, 56, 2)
    struct.pack_into("<QQ", data, header + 32, len(data), len(data))
    note = struct.pack("<III4sI", 4, 4, 18, b"Xen\0", entry)
    program.pack_into(data, second, 4, 4, len(data), 0, 0, len(note), len(note), 4)
    return data + note


def synthetic_serial(case, cpus):
    options = case.check.keywords
    if case.linux:
        version = CHECK["ref"].LINUX_VERSION
        return (f"[    0.000000] Linux version {version} (builder@keruba) #1 SMP\r\n"
                f"[    0.111111] smp: Brought up 1 node, {cpus} CPUs\r\n".encode()
                + CHECK["SMP_OUTPUT"] + b"[    1.222222] reboot: Power down\r\n")
    raw = PVH
    if not options.get("early"):
        end = 0x5f000000 + len(case.archive)
        raw += f"Keruba initrd 0x5f000000..0x{end:x}, 16384 frames\n".encode()
    if "message" in options:
        return raw + b"Keruba boot refused " + options["message"] + b"\n"
    if options.get("audit"):
        raw += b"Keruba MMU A=0 B=1 reissued=0 stale=denied zero=4096\n"
    raw += f"Keruba CPL3 /init entry=0x{options['entry']:x} sp=0x3feffea0\n".encode()
    if cpus > 1:
        raw += f"Keruba SMP online={cpus}\n".encode()
    raw += options["output"]
    if options["status"] is not None:
        raw += f"Keruba init wait status {options['status'] << 8}\n".encode()
    if cpus > 1:
        live = int(options.get("live_workers", False))
        raw += f"Keruba SMP outstanding_at_stop={live}\n".encode()
        for cpu in range(cpus):
            raw += f"Keruba SMP cpu={cpu} runs=3 timer=1\n".encode()
        raw += f"Keruba SMP parked={cpus - 1} migrations={live} overlap_ns={live}\n".encode()
    if options.get("audit"):
        retired = options.get("retired") or 130
        raw += f"Keruba MMU drained={retired} frame=0 old=2 new=3 zero=4096\n".encode()
    return raw + b"Keruba power down\n"


class SmokeEvidence(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name).resolve()
        busybox = CHECK["fixture"]() + b"synthetic BusyBox"
        linux = b"synthetic Linux bzImage"
        self.busybox_digest = sha256(busybox).hexdigest()
        self.linux_digest = sha256(linux).hexdigest()
        pins = patch.multiple(reviewer.PROFILE, BUSYBOX_SHA=self.busybox_digest, LINUX_SHA=self.linux_digest)
        pins.start()
        self.addCleanup(pins.stop)

        real_run_path = runpy.run_path

        def run_with_pin(path, *args, **kwargs):
            module = real_run_path(path, *args, **kwargs)
            if Path(path).name == "linux_shell.py":
                module["archive_entries"].__globals__["X86"]["BUSYBOX_SHA"] = self.busybox_digest
            return module

        shell = patch.object(runpy, "run_path", side_effect=run_with_pin)
        shell.start()
        self.addCleanup(shell.stop)
        self.built = self.work / "built"
        self.built.mkdir()
        self.probes = {name: CHECK["fixture"]() for name in
                       runpy.run_path(str(reviewer.HERE / "smoke/build.py"))["PROGRAMS"]}
        for name, data in self.probes.items():
            (self.built / f"{name}.elf").write_bytes(data)
        for name in CHECK["smp"].PROBES:
            (self.built / f"{name}.elf").write_bytes(CHECK["fixture"]())
        self.busybox = self.built / "busybox"
        self.busybox.write_bytes(busybox)
        self.linux = self.work / "linux"
        self.linux.write_bytes(linux)
        self.kernel = self.work / "kernel"
        self.kernel.write_bytes(pvh_kernel())
        self.qemu = self.work / "qemu"
        self.qemu.write_bytes(b"synthetic QEMU executable")

    def capture(self, *, cpus=1, accel="kvm", network=False):
        out = self.work / f"original capture {cpus}"
        out.mkdir()
        args = SimpleNamespace(qemu=str(self.qemu), kernel=self.kernel,
                               linux=self.linux if cpus > 1 else None, busybox=self.busybox,
                               built=self.built, cpus=cpus, accel=accel, network=network, timeout=60)
        cases = CHECK["probe_cases"](self.probes, cpus)
        cases.extend(CHECK["busybox_cases"](self.built, self.busybox, cpus=cpus, linux=cpus > 1))
        by_name = {case.name: case for case in cases}

        def boot(command, timeout, target, drive):
            raw = synthetic_serial(by_name[target.name], cpus)
            (target / "serial.bin").write_bytes(raw)
            (target / "qemu-stderr.bin").write_bytes(b"")
            return raw, b"", 0

        smoke = CHECK["smoke"]
        with (patch.object(smoke, "boot", side_effect=boot),
              patch.object(smoke, "executable", return_value=str(self.qemu)),
              patch.dict(CHECK["run_suite"].__globals__, tool_version=lambda *_: "QEMU emulator version 9.2.1"),
              redirect_stdout(io.StringIO())):
            CHECK["run_suite"](args, out)
        return out

    def change_results(self, out, change):
        path = out / "results.json"
        data = json.loads(path.read_bytes())
        change(data)
        path.write_text(json.dumps(data))

    def change_serial(self, out, case, before, after):
        path = out / case / "serial.bin"
        original = path.read_bytes()
        raw = original.replace(before, after)
        self.assertNotEqual(raw, original)
        path.write_bytes(raw)
        self.change_results(out, lambda data: data["cases"][case].update(
            serial_bytes=len(raw), serial_sha256=sha256(raw).hexdigest()))

    def test_suite_relocates_and_needs_no_qemu(self):
        original = self.capture(cpus=4, accel="tcg", network=True)
        result = reviewer.review(original)
        folder = original.rename(self.work / "relocated capture")
        self.qemu.unlink()
        self.assertEqual(reviewer.review(folder), result)
        self.assertEqual((result["cpus"], result["accel"], result["network"]), (4, "tcg", True))
        self.assertEqual(result["counts"], {"cases": 31, "keruba": 30, "linux": 1})
        self.assertEqual(result["kernels"]["linux.bzImage"], self.linux_digest)
        linux = result["cases"]["smp-linux"]
        keruba = result["cases"]["smp-keruba"]
        self.assertEqual(linux["archive_sha256"], keruba["archive_sha256"])
        self.assertEqual(linux["observed"]["serial_payload_hex"], keruba["observed"]["serial_payload_hex"])
        self.assertEqual(len(keruba["observed"]["per_cpu"]), 4)
        self.assertEqual(keruba["observed"]["parked"], 3)

    def test_single_cpu_still_requires_busybox_interrupt_and_refusals(self):
        out = self.capture()
        result = reviewer.review(out)
        self.assertEqual(result["counts"], {"cases": 29, "keruba": 29, "linux": 0})
        self.assertEqual(set(result["kernels"]), {"keruba.elf"})
        self.assertEqual(result["cases"]["interrupt"]["observed"]["online"], 1)
        self.assertEqual(result["cases"]["missing-initrd"]["observed"], {"refusal": "initrd or rdinit"})
        self.change_results(out, lambda data: data["cases"].pop("interrupt"))
        with self.assertRaisesRegex(ValueError, "incomplete or unexpected smoke cases"):
            reviewer.review(out)

    def test_busybox_interrupt_requires_exact_uname_identity(self):
        out = self.capture()
        identity = b"Linux 6.12.121-keruba Keruba Linux personality x86_64\r\n"
        interrupt = reviewer.review(out)["cases"]["interrupt"]["observed"]
        payload = bytes.fromhex(interrupt["serial_payload_hex"])
        self.assertIn(b"uname -srvm;", payload)
        self.assertIn(identity, payload)
        serial = out / "interrupt" / "serial.bin"
        original = serial.read_bytes()
        for wrong in (identity.replace(b"Linux ", b"Keruba ", 1),
                      identity.replace(b"-keruba", b""),
                      identity.replace(b"Linux personality", b"Linux"),
                      identity.replace(b"x86_64", b"aarch64"), b""):
            with self.subTest(wrong=wrong):
                serial.write_bytes(original)
                self.change_serial(out, "interrupt", identity, wrong)
                with self.assertRaisesRegex(ValueError, "interrupt:"):
                    reviewer.review(out)

    def test_other_cpu_counts_require_the_pinned_linux_pair(self):
        for cpus in (2, 3):
            with self.subTest(cpus=cpus):
                out = self.capture(cpus=cpus)
                self.assertEqual(reviewer.review(out)["cases"]["smp-linux"]["observed"]["online"], cpus)
                self.change_results(out, lambda data: data["kernels"].pop("linux.bzImage"))
                with self.assertRaisesRegex(ValueError, "pinned Linux kernel"):
                    reviewer.review(out)

    def test_rejects_rehashed_serial_with_wrong_boot_or_refusal(self):
        for cpus, case, before, after in (
            (1, "fixture", b"CPL3", b"EL0"),
            (2, "wrong-elf", b"errno 8", b"errno 2"),
            (3, "smp-linux", b"3 CPUs", b"4 CPUs"),
            (4, "smp-keruba", b"overlap_ns=1", b"overlap_ns=0"),
        ):
            with self.subTest(case=case):
                out = self.capture(cpus=cpus)
                self.change_serial(out, case, before, after)
                with self.assertRaisesRegex(ValueError, f"{case}:"):
                    reviewer.review(out)

    def test_recomputed_observation_overrides_saved_result(self):
        out = self.capture()
        self.change_results(out, lambda data: data["cases"]["memory-reuse"]["observed"].update(retired=131))
        with self.assertRaisesRegex(ValueError, "saved observation differs"):
            reviewer.review(out)

    def test_command_and_input_have_to_match_the_case(self):
        out = self.capture(cpus=4)
        path = out / "results.json"
        before = path.read_bytes()
        self.change_results(out, lambda data: data["cases"]["smp-linux"]["command"].append("-s"))
        with self.assertRaisesRegex(ValueError, "smp-linux: command differs"):
            reviewer.review(out)
        path.write_bytes(before)
        self.change_results(out, lambda data: data["cases"]["interrupt"].update(serial_input_hex=["04"]))
        with self.assertRaisesRegex(ValueError, "interrupt: recorded serial input differs"):
            reviewer.review(out)

    def test_rejects_unpinned_busybox_and_corrupt_archive(self):
        out = self.capture()
        busybox = out / "probes/busybox"
        busybox.write_bytes(b"wrong BusyBox")
        with self.assertRaisesRegex(ValueError, "pinned x86-64 BusyBox snapshot"):
            reviewer.review(out)
        busybox.write_bytes(self.busybox.read_bytes())
        record = json.loads((out / "results.json").read_bytes())["cases"]["fixture"]
        (out / "archives" / f"{record['archive_sha256']}.cpio").write_bytes(b"wrong archive")
        with self.assertRaisesRegex(ValueError, "fixture: archive differs"):
            reviewer.review(out)


if __name__ == "__main__":
    unittest.main()
