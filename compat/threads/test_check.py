# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
from unittest.mock import Mock
import unittest

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
WORK = CHECK['WORK']
RESULT = HERE.parent / 'results/threads-20261231'


def console(cpus=4):
    return [
        'CLOUD-CHECK shared=33163072 7f454c46 True',
        'THREAD-CHECK append=42 joined',
        f'THREAD-CHECK batches=8 workers=32 live=5 tls=ok affinity={cpus}',
        'THREAD-CHECK timeout=ok remaining=1',
        'THREAD-CHECK rusage=ok',
        'THREAD-CHECK exit=0',
        'CLOUD-CHECK END',
    ]


class ServerThreadTests(unittest.TestCase):
    def test_python_compares_console_warnings_for_the_same_kernel_and_cpu_count(self):
        vm = Mock(cpus=4, serial=b'')
        vm.reference = {'boots': [
            {'system': 'linux', 'cpus': 4, 'warnings': ['Linux only']},
            {'system': 'keruba', 'cpus': 4, 'warnings': ['old']},
            {'system': 'keruba', 'cpus': 1, 'warnings': ['new']},
        ]}
        linux = {'system': 'linux', 'warnings': []}
        keruba = {'system': 'keruba', 'warnings': ['old', 'old']}
        vm.boot.side_effect = [(linux, console()), (keruba, console())]
        CHECK['run'](vm)
        self.assertEqual(linux['warning_changes']['removed'], ['Linux only'])
        self.assertEqual(keruba['warning_changes']['repeated'], {'old': 1})
        vm.finish.assert_called_once_with('threads', CHECK['GUEST'])
        for new in ('new', 'Linux only'):
            with self.subTest(new=new):
                vm.finish.reset_mock()
                vm.boot.side_effect = [(linux, console()), ({'system': 'keruba', 'warnings': [new]}, console())]
                with self.assertRaisesRegex(ValueError, 'unreviewed system warnings'):
                    CHECK['run'](vm)
                vm.finish.assert_not_called()

    def test_send_text_is_literal_and_matches_the_entire_guest(self):
        for text in [CHECK['GUEST'].read_text(), "\n'hi!'\n\n$HOME ' $(false)\n\n"]:
            with tempfile.TemporaryDirectory() as folder:
                target = Path(folder) / "a path with ' quotes"
                steps = WORK['send_text'](text, str(target))
                for prompt, command in steps:
                    self.assertEqual(prompt, WORK['PROMPT'])
                    self.assertLess(len(command), 512)
                subprocess.run(['/bin/sh', '-e'], input=b''.join(c for _, c in steps), check=True)
                self.assertEqual(target.read_bytes(), text.encode())

    def test_reject_unrepresentable_input(self):
        for text in ('', '\tfoo\n', 'a\0b\n', 'foo\r\n', 'no newline', 'a' * 512 + '\n'):
            with self.assertRaises(ValueError):
                WORK['send_text'](text, '/run/test.py')

    def test_requires_success_in_order_within_the_console(self):
        lines = console()
        self.assertEqual(CHECK['observations'](lines, 4)[-1], 'exit=0')
        for bad in (lines[:-1], lines[:1] + lines[2:], lines[:-2] + ['THREAD-CHECK exit=1'] + lines[-1:],
                    lines + lines[1:2], lines[:2] + lines[1:], console(1),
                    [lines[1], lines[0]] + lines[2:], lines + ['Traceback (most recent call last):']):
            with self.assertRaises(ValueError):
                CHECK['observations'](bad, 4)

    def test_stored_summaries_have_paired_profiles_and_matching_native_kernel_hashes(self):
        native = json.loads((RESULT / 'native.json').read_bytes())
        summary = json.loads((RESULT / 'python.json').read_bytes())
        self.assertEqual(summary['keruba_revision'], native['keruba_revision'])
        self.assertEqual([(r['arch'], r['cpus']) for r in summary['runs']],
                         [(arch, n) for arch in ('aarch64', 'x86_64') for n in (1, 4)])
        for run in summary['runs']:
            profile = native['profiles'][run['arch']]
            self.assertEqual(run['kernels']['keruba'], profile['keruba_sha256'])
            self.assertEqual(run['kernels']['linux'], profile['linux_sha256'])
            self.assertEqual([b['system'] for b in run['boots']], ['linux', 'keruba'])
            for boot in run['boots']:
                n = run['cpus']
                self.assertEqual(boot['cpus'], n)
                self.assertEqual(boot['before'], run['disk_sha256'])
                self.assertNotEqual(boot['before'], boot['after'])
                self.assertEqual(boot['threads'], CHECK['observations'](console(n), n))
                self.assertIn('system=running', boot['observations'])


if __name__ == '__main__':
    unittest.main()
