# SPDX-License-Identifier: MIT
from pathlib import Path
import runpy
import unittest

PACKAGES = runpy.run_path(str(Path(__file__).with_name('packages.py')))


def transcript(system, phase, cpus):
    if system == 'keruba':
        before = ['Keruba EL0 /sbin/init entry=0x400100']
        after = ['Keruba power down']
        if cpus == 4:
            before += ['Keruba SMP online=4']
            after[:0] = ['Keruba SMP outstanding_at_stop=0', 'Keruba SMP parked=3 migrations=1']
    else:
        count = f'{cpus} CPU' + ('s' if cpus > 1 else '')
        before = ['[    0.061] Run /sbin/init as init process',
                  f'[    0.040] smp: Brought up 1 node, {count}']
        after = ['[    1.122] EXT4-fs (vda): re-mounted 000 ro.', '[    1.124] reboot: Power down']
    return '\r\n'.join([*before, 'ubuntu# /bin/bash', 'UBUNTU-BEGIN', *PACKAGES['EXPECTED'][phase],
                        'UBUNTU-END', 'UBUNTU-STATUS:0', 'ubuntu# exit', *after]).encode()


class UbuntuPackages(unittest.TestCase):
    def test_cross_boot_returns_to_the_installing_kernel(self):
        self.assertEqual(PACKAGES['phases']('keruba'),
                         (('install', 'keruba'), ('purge', 'linux'), ('verify', 'keruba')))
        self.assertEqual(PACKAGES['phases']('linux'),
                         (('install', 'linux'), ('purge', 'keruba'), ('verify', 'linux')))

    def test_all_phase_transcripts_and_cpu_counts(self):
        check = PACKAGES['check_serial']
        for cpus in (1, 4):
            for origin in ('keruba', 'linux'):
                for phase, system in PACKAGES['phases'](origin):
                    with self.subTest(cpus=cpus, origin=origin, phase=phase):
                        check(transcript(system, phase, cpus), system, cpus, phase)
        with self.assertRaisesRegex(ValueError, 'Linux boot CPU count differs'):
            check(transcript('linux', 'verify', 1), 'linux', 4, 'verify')

    def test_rejects_changed_files_audit_and_incomplete_removal(self):
        check = PACKAGES['check_serial']
        raw = transcript('linux', 'purge', 1)
        for old, new in ((b'payload=installed on Ubuntu', b'payload=wrong'),
                         (b'audit=clean\r\n', b''),
                         (b'package=absent', b'package=still present')):
            with self.subTest(old=old), self.assertRaisesRegex(ValueError, 'wrong package observations'):
                check(raw.replace(old, new, 1), 'linux', 1, 'purge')
        with self.assertRaisesRegex(ValueError, 'wrong package observations'):
            check(transcript('linux', 'install', 1), 'linux', 1, 'verify')


if __name__ == '__main__':
    unittest.main()
