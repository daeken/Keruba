# SPDX-License-Identifier: MIT
import hashlib
import json
from pathlib import Path
from unittest.mock import patch
import unittest

from compat.threads import record as native
from compat.ubuntu import cleanup_check as check, cleanup_guest as guest


def transcript():
    markers = ('class=idle', 'start=1 exited=0 result=success', 'start=2 exited=0 result=success',
               'exit=0', 'system=running')
    return ['CLOUD-CHECK shared=ok', *('KERUBA-CLEANUP ' + m for m in markers), 'CLOUD-CHECK END']


class CleanupTests(unittest.TestCase):
    def test_paired_record_preserves_initial_failures_and_two_successful_starts(self):
        path = Path(__file__).resolve().parents[1] / 'results/ubuntu-cleanup-20261231.json'
        report = json.loads(path.read_bytes())
        self.assertEqual(report['schema'], 'keruba-ubuntu-cleanup/1')
        self.assertEqual(report['keruba_revision'], native.IOPRIO.revision)
        self.assertEqual([(r['arch'], r['cpus']) for r in report['runs']],
                         [(arch, n) for arch in ('aarch64', 'x86_64') for n in (1, 4)])
        failures = report['previous_failures']
        self.assertEqual([(f['arch'], f['cpus'], f['workload']) for f in failures],
                         [('aarch64', 4, 'service'), ('x86_64', 1, 'cleanup')])
        for failure, repeat in zip(failures, report['runs'][1:3], strict=True):
            self.assertEqual(failure['linux']['stdin_sha256'], failure['keruba']['stdin_sha256'])
            self.assertEqual(failure['keruba']['disk_sha256'], repeat['disk_sha256'])
            self.assertNotEqual(failure['keruba_sha256'], repeat['kernels']['keruba'])
            self.assertIn('status=211/IOPRIO', failure['keruba']['observations'][-1])
        self.assertIn('KERUBA-SERVICE reader=0', failures[0]['keruba']['observations'])
        self.assertIn('KERUBA-CLEANUP exit=1', failures[1]['keruba']['observations'])
        self.assertIn('KERUBA-CLEANUP exit=0', failures[1]['linux']['observations'])
        for run in report['runs']:
            self.assertEqual(run['workload'], 'cleanup')
            self.assertEqual(run['guest_sha256'], hashlib.sha256(check.GUEST.read_bytes()).hexdigest())
            pins = native.IOPRIO.inputs[run['arch']]
            self.assertEqual(run['kernels'], {s: pins[f'{s}_sha256'] for s in ('linux', 'keruba')})
            self.assertEqual([b['case'] for b in run['boots']], ['linux', 'keruba'])
            for boot in run['boots']:
                self.assertEqual(boot['case'], boot['system'])
                self.assertEqual(boot['cpus'], run['cpus'])
                self.assertEqual(boot['before'], run['disk_sha256'])
                self.assertNotEqual(boot['before'], boot['after'])
                self.assertEqual(boot['cleanup'], check.observations(transcript()))
                self.assertTrue(boot['e2fsck'])
                self.assertEqual(boot['warning_changes']['new'], [])

    def test_reject_unit_failure_even_if_commands_report_success(self):
        output = transcript()
        self.assertEqual(len(check.observations(output)), 5)
        for lines in (output + ['systemd-tmpfiles-clean.service: Failed at step IOPRIO'],
                      output[:2] + output[3:], output + [output[1]], output[:-2] + output[-1:]):
            with self.assertRaises(ValueError):
                check.observations(lines)

    def test_two_distinct_successful_starts_are_required(self):
        def report(time, status=0):
            return (f'Result=success\nExecMainCode=1\nExecMainStatus={status}\n'
                    f'ExecMainStartTimestampMonotonic={time}\n')

        with (patch.object(guest.Path, 'read_text', return_value='IOSchedulingClass=idle\n'),
              patch.object(guest, 'run') as run, patch('builtins.print')):
            run.side_effect = ['', report(1), '', report(2)]
            guest.main()
            for second in [report(1), report(2, 211), report(2).replace('success', 'exit-code')]:
                run.side_effect = ['', report(1), '', second]
                with self.assertRaises(RuntimeError):
                    guest.main()

    def test_no_cleanup_on_an_unexpected_guest_unit(self):
        with (patch.object(guest.Path, 'read_text', return_value='IOSchedulingClass=best-effort\n'),
              patch.object(guest, 'run') as run, self.assertRaises(RuntimeError)):
            guest.main()
        run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
