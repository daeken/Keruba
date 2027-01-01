# SPDX-License-Identifier: MIT
"""Replay the first waitable CLONE_VM captures with the Python standard library."""

import hashlib
import json
from pathlib import Path
import re
import unittest


FIXTURE = Path(__file__).resolve().parents[1] / 'results/thread-vm-first-20270101'
ROLES = ('linux', 'before', 'keruba')
PROFILES = {
    'a1': ('aarch64', 1), 'a4': ('aarch64', 4),
    'x1': ('x86_64', 1), 'x4': ('x86_64', 4),
}
CASES = {
    '01': ('vm-identity',
           'live child reported its own PID and TID, its parent PID and a separate stack',
           'both processes observed writes in the shared VM and waitpid reaped status 71'),
    '02': ('vm-files',
           'child set FD_CLOEXEC, read a and closed its copy, parent kept the descriptor and read b at offset 1'),
    '03': ('vm-clear-tid',
           "CLONE_PARENT_SETTID published the separately waitable child's live TID",
           'child exit cleared the TID word and woke the requeued waiter'),
    '04': ('vm-private-futex',
           "child's FUTEX_WAKE_PRIVATE woke the parent's queued FUTEX_WAIT_PRIVATE"),
    '05': ('vm-exec',
           'replacement child mapped a zeroed page at the address where the parent retained the old page',
           'both processes kept independent writes at the same address and waitpid reaped the exec child'),
    '06': ('vm-altstack',
           'child reported SS_DISABLE and the parent retained its alternate stack registration'),
}
BANNER = re.compile(rb'(?m)^\[\s*[0-9]+\.[0-9]+\] Linux version 6\.12\.121 \(([^()\r\n]+)\)')
TIMED_OUT = 'FAIL line=278 value=-1 errno=110 syscall(SYS_futex, &words->gate, FUTEX_WAIT, 0, &timeout, NULL, 0)'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def expected_markers(case, role, profile):
    name, *steps = CASES[case]
    prefix = f'KERUBA-PTHREAD {case} '
    begin = f'{prefix}BEGIN {name}'
    if role == 'before':
        return 1, (begin, f'{prefix}FAIL line=55 value=-1 errno=22 child')
    observations = [f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps, 1)]
    if role == 'linux' and profile == 'x4' and case == '03':
        return 1, (begin, observations[0], f'{prefix}{TIMED_OUT}')
    return 0, (begin, *observations, f'{prefix}PASS {name}')


class WaitableVmFirstTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = json.loads((FIXTURE / 'manifest.json').read_text())

    def test_source_and_launch_provenance(self):
        record = self.manifest
        self.assertEqual(record['schema'], 'keruba-thread-vm-first/1')
        self.assertEqual(record['linux_release'], '6.12.121')
        self.assertEqual(record['ubuntu_base'], '26.04.1')
        self.assertEqual(record['keruba_revisions'], {
            'before': '4da7c1de675d98074fff2db0e313467c0666b16d',
            'keruba': '5858c7a2545a01a5eb9932ec45e2711ca4bb6462',
        })
        self.assertEqual(record['cases'], list(CASES))
        self.assertEqual(record['guest_source_sha256'],
                         'faeaeefd16fbc137112f79d583a781cf2167394ed0dd04eb494c9481d59acea4')
        self.assertEqual(digest((FIXTURE / 'pthread.c').read_bytes()), record['guest_source_sha256'])
        self.assertEqual(set(record['commands']), set(PROFILES))
        self.assertEqual(set(record['inputs']), {'aarch64', 'x86_64'})
        for profile, (arch, cpus) in PROFILES.items():
            with self.subTest(profile=profile):
                pins = record['inputs'][arch]
                qemu = 'qemu_executable_sha256' if arch == 'aarch64' else 'qemu_launcher_sha256'
                self.assertEqual(set(pins['kernel_sha256']), set(ROLES))
                self.assertEqual(len(set(pins['kernel_sha256'].values())), 3)
                for value in (pins['disk_sha256'], pins['pthread_sha256'], pins[qemu],
                              *pins['kernel_sha256'].values()):
                    self.assertRegex(value, r'^[0-9a-f]{64}$')
                argv = record['commands'][profile]
                self.assertEqual(argv[0], '$QEMU')
                self.assertEqual(argv[argv.index('-kernel') + 1], '$KERNEL')
                disk = json.loads(argv[argv.index('-blockdev') + 1])
                self.assertEqual(disk['file']['filename'], '$ROOT')
                self.assertEqual(argv[argv.index('-smp') + 1], str(cpus))
                self.assertTrue(argv[argv.index('-append') + 1].endswith(' keruba.pthread=' + ','.join(CASES)))
                if arch == 'aarch64':
                    machine = 'virt-10.0'
                    threads = 'single' if cpus == 1 else 'multi'
                    accel = f'tcg,thread={threads}'
                else:
                    machine, accel = 'pc-q35-9.2', 'kvm'
                self.assertEqual(argv[argv.index('-machine') + 1].split(',', 1)[0], machine)
                self.assertEqual(argv[argv.index('-accel') + 1], accel)
                self.assertNotRegex(' '.join(argv), r'/(?:home|Users|private/tmp)/')

    def observe(self, key):
        role, profile = key.split('-')
        arch, cpus = PROFILES[profile]
        row = self.manifest['boots'][key]
        raw = (FIXTURE / 'captures' / f'{key}.serial.bin').read_bytes()
        stderr = (FIXTURE / 'captures' / f'{key}.stderr.bin').read_bytes()
        self.assertEqual(row['qemu_status'], 0)
        self.assertEqual(stderr, b'')
        self.assertEqual(digest(stderr), row['stderr_sha256'])
        self.assertEqual(digest(raw), row['serial_retained_sha256'])
        self.assertRegex(row['serial_original_sha256'], r'^[0-9a-f]{64}$')
        self.assertEqual(row['serial_original_sha256'] == row['serial_retained_sha256'], role != 'linux')

        lines = raw.decode('utf-8').splitlines()
        ready = f'K-THREADS ready {arch} {",".join(CASES)}'
        boot = lines[:lines.index(ready)]
        shutdown = lines[lines.index('K-THREADS done') + 1:]
        if role == 'linux':
            self.assertEqual(BANNER.findall(raw), [b'build identity redacted'])
            cpu_line = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus == 4 else '')
            self.assertEqual(sum(line.endswith(cpu_line) for line in boot), 1)
            self.assertTrue(any(line.endswith('Run /sbin/init as init process') for line in boot))
            self.assertTrue(shutdown[-1].endswith('reboot: Power down'))
            self.assertTrue(any('EXT4-fs (vda): re-mounted ' in line and line.endswith(' ro.')
                                for line in shutdown))
        else:
            machine, mode = ('arm64 / FDT', 'EL0') if arch == 'aarch64' else ('x86_64 / PVH', 'CPL3')
            self.assertTrue(boot[0].startswith(f'Keruba {machine} '))
            self.assertTrue(any(line.startswith(f'Keruba {mode} /sbin/init entry=') for line in boot))
            online = [line for line in boot if line.startswith('Keruba SMP online=')]
            self.assertEqual(online, ['Keruba SMP online=4'] if cpus == 4 else [])
            self.assertEqual(shutdown[-1], 'Keruba power down')

        payload = [line for line in lines if line.startswith(('K-THREADS ', 'KERUBA-PTHREAD '))]
        expected = [ready]
        rows = {}
        offset = 1
        for case in CASES:
            status, markers = expected_markers(case, role, profile)
            expected.extend((f'K-THREADS start {case}', *markers, f'K-THREADS end {case} {status}'))
            end = offset + len(markers) + 1
            fields = payload[end].split()
            self.assertEqual(fields[:3], ['K-THREADS', 'end', case])
            rows[case] = (int(fields[3]), tuple(payload[offset + 1:end]))
            offset = end + 1
        self.assertEqual(payload, [*expected, 'K-THREADS done'])
        self.assertEqual(row['case_exits'], [status for status, _ in rows.values()])
        return rows

    def test_twelve_captures_and_paired_case_outcomes(self):
        keys = {f'{role}-{profile}' for role in ROLES for profile in PROFILES}
        self.assertEqual(set(self.manifest['boots']), keys)
        stream_names = {f'{key}.{stream}.bin' for key in keys for stream in ('serial', 'stderr')}
        self.assertEqual({path.name for path in (FIXTURE / 'captures').iterdir()}, stream_names)
        self.assertEqual(set(self.manifest['pairs']), set(PROFILES))
        for profile in PROFILES:
            with self.subTest(profile=profile):
                before = self.observe(f'before-{profile}')
                self.assertEqual([status for status, _ in before.values()], [1] * len(CASES))
                linux_key = f'linux-{profile}'
                reference = self.observe(linux_key)
                candidate = self.observe(f'keruba-{profile}')
                matched = [case for case in CASES
                           if reference[case][0] == 0 and candidate[case] == reference[case]]
                blocked = {case: linux_key for case in CASES if reference[case][0] != 0}
                missing = ['03'] if profile == 'x4' else []
                self.assertEqual(blocked, dict.fromkeys(missing, linux_key))
                self.assertEqual(matched, [case for case in CASES if case not in missing])
                self.assertEqual(self.manifest['pairs'][profile], {
                    'matched_cases': matched, 'blocked_cases': blocked,
                })


if __name__ == '__main__':
    unittest.main()
