# SPDX-License-Identifier: MIT
from pathlib import Path
import runpy
import unittest

CHECK = runpy.run_path(str(Path(__file__).with_name('server_check.py')))


def transcript(system='linux', cpus=1, probe_failed=False):
    if system == 'linux':
        count = f'{cpus} CPU' + ('s' if cpus > 1 else '')
        before = [f"[    0.000000] Linux version {CHECK['REF'].LINUX_VERSION} (builder)",
                  f'[    0.040000] smp: Brought up 1 node, {count}',
                  '[    0.060000] Run /sbin/init as init process']
        readonly = [f"[    6.040000] EXT4-fs (vda): re-mounted {CHECK['SERVER']['UUID']} ro."]
        after = ['[    6.080000] reboot: Power down']
    else:
        before = ['Keruba EL0 /sbin/init entry=0x401000']
        readonly = ["Remounting '/' read-only with options ''.", 'All filesystems unmounted.']
        after = ['Keruba power down']
        if cpus > 1:
            before += [f'Keruba SMP online={cpus}']
            after[:0] = ['Keruba SMP outstanding_at_stop=0', f'Keruba SMP parked={cpus - 1} migrations=1']
    boot = [
        f"\x1bP+q6E616D65\x1b\\\x1b[0Ksystemd {CHECK['SYSTEMD_VERSION']} running in system mode (+PAM)",
        '[  OK  ] Started systemd-journald.service - Journal Service.',
        f"[    5.091000] keruba-ubuntu-probe[42]: {CHECK['PROBE']}",
        '[  OK  ] Finished keruba-ubuntu-probe.serv…Ubuntu userspace under systemd.',
    ]
    if probe_failed:
        boot += ["keruba-ubuntu-probe.service: Failed with result 'signal'."]
    off = ['[  OK  ] Reached target poweroff.target - System Power Off.',
           '\x1b]3008;end=abcd\x1b\\Syncing filesystems and block devices.',
           *readonly, 'Powering off.']
    return '\r\n'.join([*before, *boot, *off, *after, '']).encode()


class UbuntuServerCheck(unittest.TestCase):
    def test_stock_systemd_journal_and_clean_powerdown(self):
        check = CHECK['check_serial']
        for system in ('linux', 'keruba'):
            for cpus in (1, 4):
                with self.subTest(system=system, cpus=cpus):
                    check(transcript(system, cpus), system, cpus)

    def test_systemd_replaces_progress_indicator_and_remounts_root(self):
        raw = transcript('keruba').replace(b'[  OK  ]', b'\x1bM\r\x1b[K[  OK  ]')
        CHECK['check_serial'](raw, 'keruba', 1)
        with self.assertRaisesRegex(ValueError, 'incomplete Keruba root shutdown'):
            CHECK['check_serial'](raw.replace(b'All filesystems unmounted.', b''), 'keruba', 1)

    def test_requires_successful_service_completion_after_the_marker(self):
        check = CHECK['check_serial']
        with self.assertRaisesRegex(ValueError, 'probe service reported a failure'):
            check(transcript('linux', 4, probe_failed=True), 'linux', 4)
        raw = transcript('linux', 4)
        with self.assertRaisesRegex(ValueError, 'successful probe service completion'):
            check(raw.replace(b'Finished keruba-ubuntu-probe', b'Stopped keruba-ubuntu-probe'), 'linux', 4)
        lines = raw.splitlines(keepends=True)
        probe = next(index for index, line in enumerate(lines) if b'KERUBA-UBUNTU-SERVER:' in line)
        lines[probe], lines[probe + 1] = lines[probe + 1], lines[probe]
        with self.assertRaisesRegex(ValueError, 'out-of-order systemd observations'):
            check(b''.join(lines), 'linux', 4)

    def test_rejects_wrong_or_repeated_ubuntu_probe(self):
        check = CHECK['check_serial']
        raw = transcript()
        with self.assertRaisesRegex(ValueError, 'stock systemd startup'):
            check(raw.replace(CHECK['SYSTEMD_VERSION'].encode(), b'000'), 'linux', 1)
        with self.assertRaisesRegex(ValueError, 'exact Ubuntu Server probe'):
            check(raw.replace(b'glibc 2.43', b'glibc 2.42'), 'linux', 1)
        with self.assertRaisesRegex(ValueError, 'exact Ubuntu Server probe'):
            check(raw + CHECK['PROBE'].encode() + b'\r\n', 'linux', 1)

    def test_rejects_incomplete_journal_shutdown_and_cpu_mismatches(self):
        check = CHECK['check_serial']
        raw = transcript()
        for old, problem in ((b'Started systemd-journald', 'journal service start'),
                             (b'Reached target poweroff', 'systemd poweroff'),
                             (b'Syncing filesystems', 'did not sync'),
                             (b'Powering off.', 'systemd shutdown'),
                             (b' ro.', 'Linux root shutdown')):
            with self.subTest(problem=problem), self.assertRaisesRegex(ValueError, problem):
                check(raw.replace(old, b'broken'), 'linux', 1)
        with self.assertRaisesRegex(ValueError, 'Linux CPU count'):
            check(raw, 'linux', 4)
        with self.assertRaisesRegex(ValueError, 'Keruba SMP shutdown'):
            check(transcript('keruba', 4).replace(b'parked=3', b'parked=2'), 'keruba', 4)


if __name__ == '__main__':
    unittest.main()
