#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare small inline user xattrs across Linux and Keruba using raw syscalls."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import phases


def checks(phase):
    file_mode = (640, 600, 644, 644)[phase]
    dir_mode = (750, 700, 755, 755)[phase]
    return f'''printf 'xattr-data\\n' | cmp - /mnt/xf
printf 'xattr-data\\n' | cmp - /mnt/xh
[ "$(stat -c %i /mnt/xf)" = "$(stat -c %i /mnt/xh)" ]
[ "$(stat -c %h /mnt/xf)" = 2 ]
[ "$(stat -c %a /mnt/xf)" = {file_mode} ]
[ "$(stat -c %a /mnt/xd)" = {dir_mode} ]
'''


if __name__ == '__main__':
    sys.exit(phases.main(__doc__, 'xattr', 'xattr_guest.c', modern_only=True, checks=checks))
