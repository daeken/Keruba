# SPDX-License-Identifier: MIT
"""A direct-root workload that spans real ext4 block groups."""
import json
import struct

# Five copies require over 1,600 4 KiB blocks, larger than a compact
# group. The wide variant checks allocation near the end of a 512 MiB
# volume. Linux compares every byte before making its own changes.
_CAT = 'cat' + ' /bin/busybox' * 5
STAGES = [
    [
        'mkdir /root/a /root/b /root/c',
        _CAT + ' > /root/c/data',
        'ln /root/c/data /root/a/link',
        'sync /root/c/data', 'sync',
        '[ "$(stat -c %h /root/c/data)" = 2 ]',
    ],
    [
        _CAT + ' | cmp - /root/a/link',
        '[ "$(stat -c %i /root/c/data)" = "$(stat -c %i /root/a/link)" ]',
        'mv /root/a/link /root/b/moved',
        "printf 'Linux write\\n' > /root/a/result", 'sync',
    ],
    [
        "printf 'Linux write\\n' | cmp - /root/a/result",
        '[ "$(stat -c %i /root/c/data)" = "$(stat -c %i /root/b/moved)" ]',
        '[ ! -e /root/a/link ]',
        _CAT + ' | cmp - /root/b/moved',
        'rm -r /root/a /root/b /root/c', 'sync',
    ],
    [
        '[ ! -e /root/a ]', '[ ! -e /root/b ]', '[ ! -e /root/c ]',
        "stat -f -c '%i %l %t %s %S %b %f %a %c %d' /", 'df -k /', 'df -ki /',
    ],
]


def counts(image, report):
    with image.open('rb') as source:
        source.seek(1024)
        sb = source.read(1024)
        source.seek(4096)
        table = source.read(4 * 64)
    blocks, per_group = struct.unpack_from('<I', sb, 4)[0], struct.unpack_from('<I', sb, 32)[0]
    if per_group not in (1024, 32768) or blocks != 4 * per_group or len(table) != 256:
        raise RuntimeError('expected four complete block groups')
    groups = [struct.unpack_from('<4H', table, n * 64 + 12) for n in range(4)]
    summary = [dict(free_blocks=b, free_inodes=i, directories=d, flags=f) for b, i, d, f in groups]
    report.write_text(json.dumps(summary, indent=2) + '\n')
    if tuple(sum(row[k] for row in groups) for k in (0, 1)) != struct.unpack_from('<2I', sb, 12):
        raise RuntimeError('descriptor sums disagree with the superblock')
    return [row[:3] for row in groups]


def check(before, current, index, linux_only, size, group_blocks):
    if index == 0:
        used = [a[0] - b[0] for a, b in zip(before, current)]
        required = (size * 5 + 4095) // 4096
        if sum(used) < required + 3 or (required > group_blocks and sum(n > 0 for n in used) < 2):
            raise RuntimeError('the data file did not allocate across groups')
        if not linux_only:
            if group_blocks == 32768 and used[3] < required + 1:
                raise RuntimeError('large disk did not place the payload above block 98,303')
            consumed = [a[1] - b[1] for a, b in zip(before, current)]
            if consumed != [0, 1, 1, 2]:
                raise RuntimeError(f'unexpected directory and file placement: {consumed}')
    elif index >= 2 and current != before:
        raise RuntimeError('unlink did not restore every group’s original free counts')
