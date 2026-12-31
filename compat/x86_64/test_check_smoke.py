# SPDX-License-Identifier: MIT
"""Host regressions for the native boot and serial oracles."""

from pathlib import Path
import struct
import tempfile
from types import SimpleNamespace
import unittest

import check_smoke as smoke


def boot(size):
    return (b"Keruba x86_64 / PVH 0x21e0\n"
            + f"Keruba initrd 0x5ff00000..0x{0x5ff00000 + size:x}, 16384 frames\n".encode())


CPL3 = b"Keruba CPL3 /init entry=0x400078 sp=0x3feffea0\n"
AUDIT = b"Keruba MMU A=0 B=1 reissued=0 stale=denied zero=4096\n"
RETIRE = b"Keruba MMU drained=130 frame=0 old=2 new=3 zero=4096\n"
AFTER = b"Keruba power down\n"
FIXTURE = b"KERUBA M3\0\r\n"
EXIT = b"Keruba init wait status 10752\n"
SMP = (b"Keruba SMP outstanding_at_stop=1\nKeruba SMP cpu=0 runs=2 timer=1\n"
       b"Keruba SMP cpu=1 runs=3 timer=2\nKeruba SMP parked=1 migrations=1 overlap_ns=2\n")
LINUX_BOOT = (b"[    0.000000] Linux version 6.12.121 (builder@keruba) #1 SMP\r\n"
              b"[    0.012345] smp: Brought up 1 node, 2 CPUs\r\n")
LINUX_OFF = b"[    0.999999] reboot: Power down\r\n"


class SerialOracles(unittest.TestCase):
    def rejects(self, check, original, *changes):
        for before, after in changes:
            altered = original.replace(before, after)
            self.assertNotEqual(original, altered, before)
            with self.subTest(before=before), self.assertRaises(smoke.SmokeError):
                check(altered)

    def test_exit_requires_native_entry_exact_bytes_and_power_down(self):
        def check(raw):
            return smoke.check_keruba(raw, 512, 0x400078, FIXTURE, cpus=1, status=42)

        raw = boot(512) + CPL3 + FIXTURE + EXIT + AFTER
        self.assertEqual(check(raw)["entry"], 0x400078)
        self.rejects(check, raw,
                     (b"/ PVH", b"/ FDT"), (b"0x21e0", b"0x1021e0"),
                     (b"CPL3", b"EL0"), (b"0x400078", b"0x400079"),
                     (b"sp=0x3feffea0", b"sp=0x3feffea1"), (b"5ff00200", b"5ff00201"),
                     (b"16384 frames", b"16383 frames"), (b"\0", b"!"),
                     (b"\r\n", b"\n"), (b"10752", b"42"), (AFTER, AFTER + b"later\n"))

    def test_ordinary_exit_checks_memory_and_idle_smp_workers(self):
        def check(raw):
            return smoke.check_keruba(raw, 512, 0x400078, FIXTURE, cpus=2,
                                      status=42, audit=True, retired=130)

        raw = (boot(512) + AUDIT + CPL3 + b"Keruba SMP online=2\n" + FIXTURE + EXIT
               + SMP.replace(b"at_stop=1", b"at_stop=0") + RETIRE + AFTER)
        self.assertEqual(check(raw)["retired"], 130)
        self.rejects(check, raw,
                     (b"B=1", b"B=0"), (b"reissued=0", b"reissued=1"),
                     (b"drained=130", b"drained=131"), (b"new=3", b"new=2"),
                     (b"online=2", b"online=3"), (b"at_stop=0", b"at_stop=1"))

    def test_paired_smp_checks_shutdown_with_live_workers(self):
        def check(raw):
            return smoke.check_keruba(raw, 512, 0x400078, smoke.SMP_OUTPUT, cpus=2,
                                      status=None, audit=True, live_workers=True)

        raw = (boot(512) + AUDIT + CPL3 + b"Keruba SMP online=2\n"
               + smoke.SMP_OUTPUT + SMP + RETIRE + AFTER)
        self.assertEqual(check(raw)["outstanding_at_stop"], 1)
        identified = raw.replace(b"timer=2", b"timer=2 drained_tid=19")
        self.assertEqual(check(identified)["per_cpu"][1]["drained_tid"], 19)
        self.rejects(check, identified,
                     (b"at_stop=1", b"at_stop=0"), (b"drained_tid=19", b"drained_tid=0"),
                     (b"drained_tid=19", b"drained_tid=2147483648"),
                     (b"timer=1", b"timer=1 drained_tid=1"))
        self.rejects(check, raw,
                     (b"at_stop=1", b"at_stop=2"), (b"cpu=1", b"cpu=0"),
                     (b"timer=2", b"timer=0"), (b"timer=2", b"timer=4"),
                     (b"migrations=1", b"migrations=0"), (b"overlap_ns=2", b"overlap_ns=0"),
                     (b"smp-status=0", b"smp-status=1"), (b"parked=1", b"parked=0"))

    def test_linux_requires_exact_guest_payload_and_clean_power_down(self):
        def check(raw):
            return smoke.check_linux_smp(raw, 2)

        raw = LINUX_BOOT + smoke.SMP_OUTPUT + LINUX_OFF
        self.assertEqual(check(raw)["online"], 2)
        self.rejects(check, raw,
                     (b"6.12.121", b"6.12.122"), (b"2 CPUs", b"3 CPUs"),
                     (b"smp-context-ok\r\n", b"smp-context-ok\n"),
                     (b"smp-lifetime-status=0", b"smp-lifetime-status=1"),
                     (LINUX_OFF, b"[    0.999998] Kernel panic - not syncing\r\n" + LINUX_OFF),
                     (LINUX_OFF, LINUX_OFF + LINUX_OFF), (LINUX_OFF, LINUX_OFF + b"extra\r\n"))

    def test_refusal_distinguishes_pre_and_post_initrd(self):
        line = b"Keruba boot refused initrd or rdinit\n"
        raw = b"Keruba x86_64 / PVH 0x21e0\n" + line
        smoke.check_refusal(raw, None, b"initrd or rdinit", early=True)
        with self.assertRaises(smoke.SmokeError):
            smoke.check_refusal(boot(512) + line, None, b"initrd or rdinit", early=True)
        line = b"Keruba boot refused /init errno 8\n"
        smoke.check_refusal(boot(512) + line, 512, b"/init errno 8")
        with self.assertRaises(smoke.SmokeError):
            smoke.check_refusal(boot(512) + line + CPL3, 512, b"/init errno 8")


class Fixtures(unittest.TestCase):
    def test_fixture_admits_one_x86_load_and_rejects_invalid_elf(self):
        data = smoke.fixture()
        self.assertEqual(smoke.elf_info(data, "fixture"), smoke.Elf(0x400078, 1, False))
        for fmt, offset, value in (("<H", 18, 183), ("<I", 68, 7), ("<Q", 24, 0)):
            bad = bytearray(data)
            struct.pack_into(fmt, bad, offset, value)
            with self.subTest(offset=offset), self.assertRaises(smoke.SmokeError):
                smoke.elf_info(bad, "fixture")

    def test_pvh_note_must_point_to_the_loaded_entry(self):
        phoff = smoke.ELF_HEADER.size
        new_header = phoff + smoke.PROGRAM_HEADER.size
        data = bytearray(smoke.fixture())
        data[new_header:new_header] = bytes(smoke.PROGRAM_HEADER.size)
        entry = 0x400078 + smoke.PROGRAM_HEADER.size
        struct.pack_into("<Q", data, 24, entry)
        struct.pack_into("<H", data, 56, 2)
        struct.pack_into("<QQ", data, phoff + 32, len(data), len(data))
        note = struct.pack("<III4sI", 4, 4, 18, b"Xen\0", entry)
        smoke.PROGRAM_HEADER.pack_into(data, new_header, 4, 4, len(data), 0, 0,
                                       len(note), len(note), 4)
        data.extend(note)
        self.assertEqual(smoke.elf_info(data, "PVH fixture"), smoke.Elf(entry, 1, True))
        data[-1] ^= 1
        with self.assertRaises(smoke.SmokeError):
            smoke.elf_info(data, "PVH fixture")

    def test_prebuilt_mode_admits_nested_probes_without_toolchain(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            args = SimpleNamespace(built=path / "built", busybox=True, cpus=4,
                                   clang="/missing/clang", ld="/missing/ld")
            data = smoke.fixture()
            for group, names in (("smoke", smoke.runpy.run_path(str(smoke.HERE / "smoke/build.py"))["PROGRAMS"]),
                                 ("smp", smoke.smp.PROBES)):
                directory = args.built / group
                directory.mkdir(parents=True)
                for name in names:
                    (directory / f"{name}.elf").write_bytes(data)
            probes, tools = smoke.prepare_probes(args, path / "output")
            self.assertEqual(len(probes), 18)
            self.assertEqual(tools, {"built": str(args.built.resolve())})
            self.assertEqual(len(list((path / "output").glob("*.elf"))), 24)
            cases = smoke.probe_cases(probes, 4)
            self.assertEqual(len(cases), 28)
            self.assertEqual(next(case for case in cases if case.name == "tty-input").drive,
                             smoke.TTY_DRIVE)

    def test_qemu_pair_differs_only_by_kernel(self):
        args = SimpleNamespace(cpus=4, accel="tcg", network=True)
        options = ("keruba.audit=memory", "loglevel=7", "printk.time=1")
        linux = smoke.guest_command("qemu", "linux", "smp.cpio", args, options)
        keruba = smoke.guest_command("qemu", "keruba", "smp.cpio", args, options)
        self.assertEqual([(one, two) for one, two in zip(linux, keruba) if one != two],
                         [("linux", "keruba")])
        self.assertIn("panic=-1", keruba[-1])
        self.assertIn("loglevel=7", keruba[-1])


if __name__ == "__main__":
    unittest.main()
