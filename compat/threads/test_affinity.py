# SPDX-License-Identifier: MIT
"""Retain the x86 scheduling failure independently of later passing runs."""
from hashlib import sha256
import json
import re
import unittest

from compat.threads import record


class BeforeTimerChange(unittest.TestCase):
    def test_alarm_despite_repeated_timer_interrupts_on_both_cpus(self):
        base = record.HERE.parent / 'results/thread-stall-20270101'
        manifest = json.loads((base / 'manifest.json').read_bytes())
        self.assertEqual(manifest['schema'], 'keruba-thread-affinity-stall/1')
        self.assertEqual(manifest['boots'].keys(), {'3ec4cdc', '43a679c'})
        for name, boot in manifest['boots'].items():
            with self.subTest(name=name):
                serial = (base / f'{name}.serial.bin').read_bytes()
                self.assertEqual(sha256(serial).hexdigest(), boot['serial_sha256'])
                self.assertTrue(boot['revision'].startswith(name))
                self.assertEqual((boot['qemu_exit'], boot['stderr_bytes']), (0, 0))
                self.assertEqual((boot['arch'], boot['cpus'], boot['system']), ('x86_64', 4, 'keruba'))
                self.assertEqual(boot['cases'], ['04'] if name == '43a679c' else
                                 ['01', '02', '03', '04', '05', '06'])
                outcomes = record.BASE['observe'](serial, 'keruba', 'x86_64', boot['cases'])
                self.assertEqual(outcomes, [('04', 142, False) if case == '04' else (case, 0, True)
                                            for case in boot['cases']])
                self.assertIn(b'04 BEGIN affinity-busy', serial)
                self.assertIn(b'K-AFFINITY 04 online=4', serial)
                self.assertIn(b'Alarm clock', serial)
                self.assertNotIn(b'04 PASS', serial)
                counters = re.findall(rb'^Keruba SMP cpu=(\d+) runs=\d+ timer=(\d+)', serial, re.M)
                self.assertEqual([int(cpu) for cpu, _ in counters], list(range(4)))
                self.assertTrue(all(int(n) > 21000 for _, n in counters[:2]))
                self.assertEqual([int(n) for _, n in counters[2:]], [0, 0])
