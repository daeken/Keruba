# SPDX-License-Identifier: MIT
"""Check that the stopped disks differ only in their ext4 mount marker and checksum."""
from hashlib import sha256
from io import BytesIO
from pathlib import Path
import runpy
import unittest

D = runpy.run_path(str(Path(__file__).with_name('mount_delta.py')))
M = D['M']


def block(flags):
    data = bytearray(4096)
    data[1080:1082] = b'\x53\xef'
    data[1120:1124] = flags.to_bytes(4, 'little')
    data[1125] = 4
    data[1397] = 1
    data[2044:2048] = D['checksum'](data)
    return bytes(data)


class MountDelta(unittest.TestCase):
    def test_only_recovery_bit_and_valid_checksum_may_change(self):
        a = block(0x2c2) + bytes((1 << 20) + 11)
        b = block(0x2c6) + a[4096:]
        before, after = sha256(a).hexdigest(), sha256(b).hexdigest()

        def compare(left, right):
            return D['compare'](BytesIO(left), BytesIO(right), before, after, size=len(a))

        obs = compare(a, b)
        self.assertEqual(obs['bytes_compared'], len(a))
        self.assertEqual(obs['changed_offsets'], [1120, 2044, 2045, 2046, 2047])
        self.assertEqual((obs['flags_before'], obs['flags_after']), (0x2c2, 0x2c6))
        bad = bytearray(b)
        bad[2047] ^= 1
        for left, right, message in [
            (a, a, 'first-block'), (b, b, 'already needs recovery'), (a, bad, 'bad superblock'),
            (a, block(0x2c7) + a[4096:], 'first-block'), (a, b[:-1], 'truncated'),
            (a, b + b'x', 'large disk'), (a, b[:-1] + b'x', 'difference in bytes'),
            (a[:-1] + b'x', b[:-1] + b'x', 'hash differs'), (a[:2048], b, 'incomplete'),
        ]:
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message):
                compare(left, right)

    def test_original_image_pairs(self):
        path = M['RESULTS'] / 'changed-bytes.json'
        self.assertEqual(M['sha'](path), 'd5dc615f1be1020eebd2ce9e589ff0c54f93e12edfba45f34b5c5dca9fc6a5d4')
        records = M['read'](path)
        self.assertEqual(records['schema'], 'keruba-mount-deltas/1')
        runs = records['runs']
        self.assertEqual(set(runs), set(M['cases']()))
        self.assertEqual(runs['x86_64-5bdd9ab'], runs['x86_64-203fcd0'])
        for key, row in M['cases']().items():
            with self.subTest(key=key):
                stats = runs[key]
                for field in ('disk_before_sha256', 'disk_after_sha256'):
                    self.assertEqual(row[field], stats[field])
                self.assertEqual(stats['bytes_compared'], 2 << 30)
                self.assertEqual(stats['changed_offsets'], [1120, 2044, 2045, 2046, 2047])
                self.assertEqual(stats['flags_before'], 0x2c2)
                self.assertEqual(stats['flags_after'], 0x2c6)
                a, b = (bytes.fromhex(stats[k]) for k in ('before_hex', 'after_hex'))
                self.assertEqual((a[0], b[0]), (0xc2, 0xc6))
                self.assertEqual(len(a), len(b))
                self.assertEqual(sum(x != y for x, y in zip(a, b)), 5)
