# SPDX-License-Identifier: MIT
"""Offline checks for the paired signal and timer transcripts."""

import unittest
import check_context as context


class ContextTests(unittest.TestCase):
    def test_linux_requires_every_marker_status_and_online_cpu(self):
        raw = (b"[ 0.00] Linux version 6.12.121 (builder) #1 SMP\r\n"
               b"[ 0.01] smp: Brought up 1 node, 3 CPUs\r\n"
               b"[ 0.02] Run /init as init process\r\n"
               + context.EXPECTED + b"[ 0.95] reboot: Power down\r\n")
        context.check_output(raw, "linux", 3, 0, 0)
        for before, after in ((b"signal-context=0", b"signal-context=1"), (b"3 CPUs", b"4 CPUs"),
                              (b"6.12.121", b"6.12.122"), (b"preempt-ok\r\n", b""),
                              (b"CONTEXT_BEGIN", b"CONTEXT_BEGINCONTEXT_BEGIN"),
                              (b"Power down", b"")):
            with self.subTest(before=before), self.assertRaises(ValueError):
                context.check_output(raw.replace(before, after), "linux", 3, 0, 0)

    def test_keruba_requires_matching_archive_and_entry(self):
        raw = (b"Keruba x86_64 / PVH 0x1580\n"
               b"Keruba initrd 0x48000000..0x48140000, 16384 frames\n"
               b"Keruba CPL3 /init entry=0x4388c6 sp=0x3feffea0\n"
               + context.EXPECTED + b"Keruba power down\n")
        context.check_output(raw, "keruba", 1, 0x140000, 0x4388c6)
        for data, size, pc in ((raw, 0x140001, 0x4388c6), (raw, 0x140000, 0x4388c7),
                               (raw.replace(b"signal=0", b"signal=3"), 0x140000, 0x4388c6),
                               (raw.replace(b"preempt=0", b"preempt=1"), 0x140000, 0x4388c6)):
            with self.assertRaises(context.SMOKE["SmokeError"]):
                context.check_output(data, "keruba", 1, size, pc)


if __name__ == "__main__":
    unittest.main()
