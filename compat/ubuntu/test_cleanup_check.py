# SPDX-License-Identifier: MIT
from unittest.mock import patch
import unittest

from compat.ubuntu import cleanup_check as check, cleanup_guest as guest


def transcript():
    markers = ('class=idle', 'start=1 exited=0 result=success', 'start=2 exited=0 result=success',
               'exit=0', 'system=running')
    return ['CLOUD-CHECK shared=ok', *('KERUBA-CLEANUP ' + m for m in markers), 'CLOUD-CHECK END']


class CleanupTests(unittest.TestCase):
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
