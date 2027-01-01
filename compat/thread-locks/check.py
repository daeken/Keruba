#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check POSIX lock ownership in saved serial or native output."""

from pathlib import Path
import runpy

CASES = {
    '01': ('locks-shared',
           'observer saw the parent PID, then the shared child unlocked the byte',
           'observer saw the child PID, then the parent unlocked the byte'),
    '02': ('locks-exit',
           'observer saw the owner PID and a conflict after its shared child exited',
           'observer acquired the byte after the last user of the owner table exited'),
    '03': ('locks-close',
           'shared child closed an alias and released the lock while the original descriptor stayed open'),
    '04': ('locks-unshare',
           'after unshare the child saw the parent PID and a conflict, then unlocked and closed its copy',
           'observer still saw the parent lock and the parent kept its descriptor'),
    '05': ('locks-pthread',
           'private pthread saw a conflict with the leader PID and its alias close left the leader lock held',
           'leader and observer saw the private pthread lock with the process PID after the leader closed its alias',
           'observer acquired the byte after the private pthread closed its descriptor'),
    '06': ('locks-ranges',
           'joining the two write locks kept the leftmost holder PID after the child exited',
           'a read lock split the write range and both outside pieces kept the child PID'),
}

markers = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'threads/markers.py'))
payload, main = markers['checker'](__doc__, CASES, 'byte-range lock')


if __name__ == '__main__':
    raise SystemExit(main())
