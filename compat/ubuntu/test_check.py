# SPDX-License-Identifier: MIT
from pathlib import Path
import runpy
import unittest

CHECK = runpy.run_path(str(Path(__file__).with_name('check.py')))


def transcript(system='keruba', phase='write'):
    before = ['Keruba EL0 /sbin/init entry=0x400100', 'Keruba SMP online=4']
    after = ['Keruba SMP outstanding_at_stop=0', 'Keruba SMP parked=3 migrations=1', 'Keruba power down']
    if system == 'linux':
        before = ['[    0.123] Run /sbin/init as init process']
        after = ['[    1.123] EXT4-fs (vda): re-mounted abc123 ro.', '[    1.234] reboot: Power down']
    uname = 'Linux 6.12.121-keruba aarch64' if system == 'keruba' else 'Linux 6.12.121 aarch64'
    observation = [uname, *CHECK['RELEASE'],
                   'bash=5.3.9(1)-release', 'dash=42', 'bash\t5.3-2ubuntu1', 'dash\t0.5.12-12ubuntu3',
                   'libc6:arm64\t2.43-2ubuntu2.3', CHECK['RELEASE'][0], 'apt 3.2.0 (arm64)',
                   'UBUNTU-PIPELINE', 'mounts=proc:tmpfs']
    if phase == 'write':
        observation += ['cg-self=0::/demo/sub', 'cg-child=0::/demo/sub', 'cg-back=0::/']
    observation += ['ubuntu-durable', 'ubuntu-volatile' if phase == 'write' else 'ubuntu-volatile-cleared']
    return '\r\n'.join([*before, 'ubuntu# echo UBUNTU-BEGIN', 'UBUNTU-BEGIN', *observation,
                        'UBUNTU-END', 'UBUNTU-STATUS:0', 'ubuntu# exit', *after]).encode()


class UbuntuCheck(unittest.TestCase):
    def test_transcript_checks_native_programs_and_mounts(self):
        validate = CHECK['check_serial']
        raw = transcript()
        validate(raw, 'keruba', 4, 'write')
        validate(transcript('linux', 'reboot'), 'linux', 1, 'reboot')
        with self.assertRaisesRegex(ValueError, 'observations differ'):
            validate(raw.replace(b'dash=42', b'dash=43'), 'keruba', 4, 'write')
        with self.assertRaisesRegex(ValueError, 'observations differ'):
            validate(raw, 'keruba', 4, 'reboot')
        with self.assertRaisesRegex(ValueError, 'observations differ'):
            validate(raw.replace(b'cg-child=0::/demo/sub', b'cg-child=0::/'), 'keruba', 4, 'write')

    def test_keruba_release_distinguishes_the_two_linux_identities(self):
        raw = transcript()
        for wrong in (b'Linux 6.12.121 aarch64', b'Keruba aarch64', b'Linux 0.1.0 aarch64'):
            with self.assertRaisesRegex(ValueError, 'observations differ'):
                CHECK['check_serial'](raw.replace(b'Linux 6.12.121-keruba aarch64', wrong), 'keruba', 4, 'write')
        old = raw.replace(b'Linux 6.12.121-keruba aarch64', b'Keruba aarch64')
        CHECK['check_serial'](old, 'keruba', 4, 'write', legacy=True)
        self.assertIn(b'/proc/sys/kernel/osrelease', CHECK['drive']('write')[0][1])
        self.assertIn(b'/usr/bin/uname -sm\n', CHECK['drive']('write', legacy=True)[0][1])

    def test_busy_workers_are_collected_before_parking(self):
        raw = transcript(phase='reboot')
        stop = b'Keruba SMP outstanding_at_stop=0'
        for n in (0, 1, 2, 3):
            CHECK['check_serial'](raw.replace(stop, stop[:-1] + str(n).encode()), 'keruba', 4, 'reboot')
        for bad in (b'', stop[:-1] + b'4', stop + b'\r\n' + stop, b'Keruba SMP parked=3 migrations=1'):
            with self.assertRaisesRegex(ValueError, 'incomplete Keruba SMP shutdown'):
                CHECK['check_serial'](raw.replace(stop, bad), 'keruba', 4, 'reboot')

    def test_warning_incomplete_smp_or_ambiguous_status_fails(self):
        validate = CHECK['check_serial']
        raw = transcript()
        with self.assertRaisesRegex(ValueError, 'unexpected guest diagnostic'):
            validate(b'bash: no job control in this shell\r\n' + raw, 'keruba', 4, 'write')
        with self.assertRaisesRegex(ValueError, 'incomplete Keruba SMP shutdown'):
            validate(raw.replace(b'parked=3', b'parked=2'), 'keruba', 4, 'write')
        with self.assertRaisesRegex(ValueError, 'ambiguous shell status'):
            validate(raw.replace(b'UBUNTU-STATUS:0', b'UBUNTU-STATUS:1\r\nUBUNTU-STATUS:0'),
                     'keruba', 4, 'write')


if __name__ == '__main__':
    unittest.main()
