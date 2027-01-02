# SPDX-License-Identifier: MIT
"""Check the four-CPU Xavier ext4 boot's shutdown records."""

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / 'scripts'))
from xavier_root import verify_shutdown

STOP = [
    b'Keruba SMP online=4',
    b'Keruba SMP outstanding_at_stop=1',
    b'Keruba SMP cpu=0 runs=4769 timer=18',
    b'Keruba SMP cpu=1 runs=493 timer=3 drained_tid=68',
    b'Keruba SMP cpu=2 runs=167 timer=2',
    b'Keruba SMP cpu=3 runs=132 timer=3',
    b'Keruba SMP parked=3 migrations=432 overlap_ns=1619008',
    b'Keruba MMU drained=54063 frame=7748 old=17729 new=108717 zero=4096',
    b'Keruba power down',
]


class ShutdownTest(unittest.TestCase):
    def test_park_after_one_or_no_worker_returns(self):
        verify_shutdown(STOP)
        idle = STOP.copy()
        idle[1] = b'Keruba SMP outstanding_at_stop=0'
        idle[3] = idle[3].split(b' drained_tid=')[0]
        verify_shutdown(idle)

    def test_workers_and_park_must_be_accounted_for(self):
        for index, before, after in [
                (1, b'stop=1', b'stop=0'), (1, b'stop=1', b'stop=2'),
                (3, b' drained_tid=68', b''), (3, b'cpu=1', b'cpu=2'),
                (6, b'parked=3', b'parked=2'), (7, b'drained=', b'incomplete=')]:
            with self.subTest(index=index, after=after):
                lines = STOP.copy()
                lines[index] = lines[index].replace(before, after)
                with self.assertRaises(ValueError):
                    verify_shutdown(lines)
        for i in range(1, len(STOP)):
            with self.assertRaises(ValueError):
                verify_shutdown(STOP[:i] + STOP[i + 1:])


if __name__ == '__main__':
    unittest.main()
