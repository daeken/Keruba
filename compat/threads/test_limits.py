# SPDX-License-Identifier: MIT
"""Replay the same glibc workload before, between and after the two fixes."""
from hashlib import sha256
import json
import unittest

from compat.threads import record


class ProcessLimitsTests(unittest.TestCase):
    def test_before_and_after_stack_changes(self):
        suite = record.LIMITS
        data = json.loads((suite.result / 'initial.json').read_bytes())
        self.assertEqual(data['schema'], 'keruba-pthread-limits-initial/1')
        early = '5e3a5b3-x86_64'
        kernels = {
            early: record.AFFINITY.inputs['x86_64']['keruba_sha256'],
            '0740458-aarch64': '69356423f611141ac87531ab45917722b035c55af91fcd5f4745696b5571d888',
            '0740458-x86_64': '905510ef105f52cc3e2c23a57617f14ecc3ba01692b945e0f6646d9987ffa62c',
        }
        self.assertEqual(kernels.keys(), data['boots'].keys())
        for key, boot in data['boots'].items():
            with self.subTest(key=key):
                arch = boot['arch']
                self.assertEqual(key, boot['keruba_revision'][:7] + '-' + arch)
                self.assertEqual((boot['system'], boot['cpus'], boot['status']), ('keruba', 4, 0))
                self.assertEqual(boot['kernel_sha256'], kernels[key])
                self.assertEqual(boot['disk_sha256'], suite.inputs[arch]['disk_sha256'])
                qemu = 'qemu_executable_sha256' if arch == 'aarch64' else 'qemu_launcher_sha256'
                self.assertEqual(boot['qemu_sha256'], suite.inputs[arch][qemu])
                self.assertEqual(boot['cases'], list(suite.cases))
                logs = suite.result / 'initial'
                serial = (logs / f'{key}.serial.bin').read_bytes()
                self.assertEqual(sha256(serial).hexdigest(), boot['serial_sha256'])
                self.assertEqual((logs / f'{key}.stderr.bin').read_bytes(), b'')
                self.assertEqual(sha256(b'').hexdigest(), boot['stderr_sha256'])
                exits = [1] * 6 if key == early else [0] * 4 + [1, 1]
                self.assertEqual(boot['exits'], exits)
                self.assertEqual(record.BASE['observe'](serial, 'keruba', arch, boot['cases']),
                                 [(case, rc, rc == 0) for case, rc in zip(suite.cases, exits, strict=True)])
                if key == early:
                    self.assertIn(b'value=95 getrlimit(RLIMIT_DATA', serial)
                    self.assertIn(b'value=1 setrlimit(RLIMIT_STACK', serial)
                else:
                    self.assertIn(b'value=3 prlimit(getpid(), RLIMIT_NOFILE', serial)
                    self.assertIn(b'value=3 prlimit(id, resource, NULL', serial)
                with self.assertRaisesRegex(ValueError, 'pthread case failed'):
                    record.check_boot(serial, b'', 0, arch, 4, 'keruba', suite=suite)

    def test_limits_baseline(self):
        suite = record.LIMITS
        self.assertEqual(record.review(suite.result, suite=suite), 8)
