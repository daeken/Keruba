# SPDX-License-Identifier: MIT
"""Offline checks of the guest source transport and the console verdict."""
import json
from pathlib import Path
import runpy
import shlex
import unittest

ABI = runpy.run_path(str(Path(__file__).with_name('abi_check.py')))


class SyscallCheck(unittest.TestCase):
    def test_both_consoles_receive_the_original_program(self):
        for platform in (ABI['CHECK']['ARM'], ABI['AMD']['NATIVE']):
            with self.subTest(platform=platform.machine):
                steps = ABI['drive'](platform)
                usual = ABI['CHECK']['drive'](True, platform=platform)
                self.assertEqual(steps[:len(usual) - 2] + steps[-2:], usual)
                lines = []
                for prompt, command in steps[len(usual) - 2:-3]:
                    self.assertEqual(prompt, ABI['CHECK']['CONSOLE']['PROMPT'])
                    self.assertLess(len(command), 512)
                    self.assertEqual(command.count(b'\n'), 1)
                    fields = shlex.split(command.decode())
                    self.assertEqual(fields[:2], ['printf', '%s\\n'])
                    self.assertEqual(fields[-2:], ['>>' if lines else '>', '/run/keruba-abi.py'])
                    lines.extend(fields[2:-2])
                self.assertEqual('\n'.join(lines) + '\n', ABI['GUEST'].read_text(encoding='utf-8'))
                self.assertEqual(steps[-3][1],
                                 b"/usr/bin/python3 -I -S /run/keruba-abi.py && echo 'ABI-CHECK exit=0'\n")

    def test_saved_runs_used_the_same_kernels_as_the_ltp_rerun(self):
        records = ABI['HERE'].parent / 'results'
        report = json.loads((records / 'ubuntu-syscalls-2026-12-31.json').read_bytes())
        ltp = json.loads((records / 'ltp-20260930/after/manifest.json').read_bytes())
        self.assertEqual(report['schema'], 'keruba-ubuntu-syscalls/1')
        for arch in ('aarch64', 'x86_64'):
            kernels = ltp['platforms'][arch]['kernels']
            self.assertEqual(report['revision'], kernels['keruba']['revision'])
            runs = report['architectures'][arch]
            self.assertEqual(set(runs), {'1', '4'})
            for count, run in runs.items():
                with self.subTest(arch=arch, cpus=count):
                    self.assertEqual(run['arch'], arch)
                    self.assertEqual(run['cpus'], int(count))
                    self.assertEqual(run['guest_sha256'], ABI['sha'](ABI['GUEST']))
                    self.assertEqual(run['qemu_sha256'], kernels['linux']['qemu_sha256'])
                    self.assertEqual(run['kernels'], {s: k['kernel_sha256'] for s, k in kernels.items()})
                    self.assertEqual([b['system'] for b in run['boots']], ['linux', 'keruba'])
                    self.assertEqual(len({b['before'] for b in run['boots']}), 1)
                    for boot in run['boots']:
                        self.assertEqual(boot['cpus'], run['cpus'])
                        self.assertEqual(boot['abi'], ABI['EXPECTED'])
                        self.assertIn('pid1=systemd', boot['observations'])
                        self.assertIn('system=running', boot['observations'])
                        self.assertNotEqual(boot['before'], boot['after'])
                        self.assertRegex(boot['serial_sha256'], r'^[a-f0-9]{64}$')
                        self.assertIn(' blocks', boot['e2fsck'])

    def test_missing_duplicate_reordered_or_echoed_lines_cannot_pass(self):
        begin, *out, end = ['CLOUD-CHECK BEGIN', *ABI['EXPECTED'], 'CLOUD-CHECK END']

        def check(lines):
            return ABI['check_probe'](('\r\n'.join(lines) + '\r\n').encode())

        self.assertEqual(check([begin, *out, end]), out)
        for lines in ([begin, *out[:-1], end], [begin, out[0], *out, end],
                      [begin, *out[::-1], end], [begin, end, *out],
                      [begin, *out[:-1], "ubuntu# echo 'ABI-CHECK exit=0'", end]):
            with self.subTest(lines=lines), self.assertRaises(ValueError):
                check(lines)


if __name__ == '__main__':
    unittest.main()
