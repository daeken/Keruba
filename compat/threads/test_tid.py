# SPDX-License-Identifier: MIT
"""Replay the clear-child-TID regression and its matched Linux baseline."""
import json
import runpy
import unittest

from compat.threads import record

CHECK = runpy.run_path(str(record.HERE.parent / 'thread-tid/check.py'))
REVISION = '48db0b510492c1ba071c47fc8567d68b8fe54dd5'
KERNELS = {
    'aarch64': '1130976397c4b87dc62e99564401c3908a7f26fc6ab01fd8cbcb3d53af892207',
    'x86_64': '6cd0b9ed3ecd4bf7ab6d8e69213944aa2a2c0de69a6c7b1c1958e7380fa3f63a',
}
FAILURES = {
    '01': 'line=82 value=0 errno=0 __atomic_load_n(&words->tid, __ATOMIC_ACQUIRE)',
    '05': 'line=234 value=-1 errno=110 syscall(SYS_futex, &words->release, FUTEX_WAIT, 0, &timeout, NULL, 0)',
}


class ClearChildTidTests(unittest.TestCase):
    def test_before_clear_child_tid_fixes(self):
        suite = record.TID
        report = json.loads((suite.result / 'initial.json').read_bytes())
        self.assertEqual(report['schema'], 'keruba-pthread-tid-initial/1')
        self.assertEqual(report['keruba_revision'], REVISION)
        self.assertEqual(report['cases'], dict(suite.cases))
        self.assertEqual(report['linux_case_payload_sha256'], suite.payload_sha)
        profiles = [(key, arch, cpus) for key, arch, cpus, system in record.profiles() if system == 'keruba']
        self.assertEqual(set(report['boots']), {key for key, _, _ in profiles})
        self.assertEqual(report['commands'], {key.split('-')[1]: record.command(arch, cpus, suite=suite)
                                             for key, arch, cpus in profiles})
        self.assertEqual(report['profiles'], {
            arch: {'kernel_sha256': kernel, 'disk_sha256': suite.inputs[arch]['disk_sha256'],
                   'pthread_sha256': suite.inputs[arch]['pthread_sha256']}
            for arch, kernel in KERNELS.items()
        })
        logs = suite.result / 'initial'
        self.assertEqual({path.name for path in logs.iterdir()},
                         {f'{key}.{kind}.bin' for key, _, _ in profiles for kind in ('serial', 'stderr')})
        exits = [int(case in FAILURES) for case in suite.cases]
        expected = [(case, rc, rc == 0) for case, rc in zip(suite.cases, exits, strict=True)]
        markers = []
        for case, (name, steps) in CHECK['CASES'].items():
            prefix = f'KERUBA-PTHREAD {case} '
            markers.append(f'{prefix}BEGIN {name}')
            if case in FAILURES:
                markers.append(f'{prefix}FAIL {FAILURES[case]}')
            else:
                markers.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1))
                markers.append(f'{prefix}PASS {name}')
        for key, arch, cpus in profiles:
            with self.subTest(boot=key):
                row = report['boots'][key]
                self.assertNotEqual(KERNELS[arch], suite.inputs[arch]['keruba_sha256'])
                qemu = 'qemu_executable_sha256' if arch == 'aarch64' else 'qemu_launcher_sha256'
                self.assertEqual(row['qemu_sha256'], suite.inputs[arch][qemu])
                raw = (logs / f'{key}.serial.bin').read_bytes()
                stderr = (logs / f'{key}.stderr.bin').read_bytes()
                status = row['qemu_status']
                self.assertIs(type(status), int)
                self.assertEqual((status, stderr), (0, b''))
                self.assertEqual(record.sha(raw), row['serial_sha256'])
                self.assertEqual(record.sha(stderr), row['stderr_sha256'])
                self.assertEqual(row['exits'], exits)
                self.assertEqual(record.BASE['observe'](raw, 'keruba', arch, suite.cases), expected)
                lines = raw.splitlines()
                self.assertEqual([line for line in lines if line.startswith(b'KERUBA-PTHREAD ')],
                                 [marker.encode() for marker in markers])
                self.assertEqual(lines[-1], b'Keruba power down')
                shutdown = lines[lines.index(b'K-THREADS done') + 1:-1]
                counters = record.BASE['ARM']['REF'].check_keruba_shutdown(shutdown, cpus)
                self.assertEqual(counters['parked'], row['parked_workers'])
                with self.assertRaisesRegex(ValueError, 'pthread case failed'):
                    record.check_boot(raw, stderr, status, arch, cpus, 'keruba', suite=suite)

    def test_clear_child_tid_baseline(self):
        suite = record.TID
        self.assertEqual(record.review(suite.result, suite=suite), 8)
