#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare the original and stopped Server disks without mounting or changing either."""

import argparse
import hashlib
import json
from pathlib import Path
import runpy

M = runpy.run_path(str(Path(__file__).with_name('mount_repeat.py')))
require = M['require']
SUPER = 1024
RECOVER = 0x04
CHECKSUM = SUPER + 0x3fc
FLAGS = SUPER + 0x60
SIZE = 2 << 30


def checksum(block):
    """ext4 superblock CRC32C, including the UUID but excluding the stored checksum."""
    crc = 0xffffffff
    for byte in block[SUPER:CHECKSUM]:
        crc ^= byte
        for _ in range(8):
            crc = (crc >> 1) ^ (0x82f63b78 if crc & 1 else 0)
    return crc.to_bytes(4, 'little')


def compare(first, stopped, before_sha256, after_sha256, *, size=SIZE):
    before, after = hashlib.sha256(), hashlib.sha256()
    a, b = first.read(4096), stopped.read(4096)
    require(len(a) == len(b) == 4096, 'incomplete first block')
    for block in (a, b):
        require(block[SUPER + 0x38:SUPER + 0x3a] == b'\x53\xef'
                and block[SUPER + 0x175] == 1 and block[SUPER + 0x65] & 4,
                'expected an ext4 superblock with metadata checksums')
        require(checksum(block) == block[CHECKSUM:CHECKSUM + 4], 'bad superblock checksum')
    require(not a[FLAGS] & RECOVER, 'starting superblock already needs recovery')
    expected = bytearray(a)
    expected[FLAGS] |= RECOVER
    expected[CHECKSUM:CHECKSUM + 4] = checksum(expected)
    require(expected == b, 'unexpected first-block change')
    changed = [i for i in range(4096) if a[i] != b[i]]
    before.update(a)
    after.update(b)
    consumed = len(a)
    while consumed < size:
        count = min(size - consumed, 1 << 20)
        left, right = first.read(count), stopped.read(count)
        require(len(left) == len(right) == count, 'truncated disk')
        require(left == right, f'difference in bytes {consumed} to {consumed + count - 1}')
        before.update(left)
        after.update(right)
        consumed += count
    require(not first.read(1) and not stopped.read(1), 'unexpectedly large disk')
    require(before.hexdigest() == before_sha256 and after.hexdigest() == after_sha256,
            'disk hash differs from recorded run')
    return dict(bytes_compared=consumed, disk_before_sha256=before_sha256, disk_after_sha256=after_sha256,
                changed_offsets=changed, before_hex=bytes(a[i] for i in changed).hex(),
                after_hex=bytes(b[i] for i in changed).hex(),
                flags_before=int.from_bytes(a[FLAGS:FLAGS + 4], 'little'),
                flags_after=int.from_bytes(b[FLAGS:FLAGS + 4], 'little'))


def main():
    cases = M['cases']()
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('case', choices=cases)
    parser.add_argument('initial', type=Path)
    parser.add_argument('stopped', type=Path)
    args = parser.parse_args()
    row = cases[args.case]
    require(args.initial.is_file() and args.stopped.is_file()
            and not args.initial.samefile(args.stopped), 'expected distinct image files')
    with args.initial.open('rb') as first, args.stopped.open('rb') as stopped:
        result = compare(first, stopped, row['disk_before_sha256'], row['disk_after_sha256'])
    print(json.dumps(dict(schema='keruba-mount-delta/1', case=args.case, **result),
                     sort_keys=True, indent=2))


if __name__ == '__main__':
    main()
