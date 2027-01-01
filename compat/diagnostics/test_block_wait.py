# SPDX-License-Identifier: MIT
"""Replay the block wait comparison and control captures offline."""
import hashlib
from itertools import product
import json
from pathlib import Path
import re
import runpy
import unittest

HERE = Path(__file__).resolve().parent
ARCHIVE = HERE.parent / 'results/diagnostics-block-wait-20270101.json'
THREADS = runpy.run_path(str(HERE.parent / 'threads/record.py'))
BASE = THREADS['BASE']
CLONE3 = THREADS['CLONE3']
REVISIONS = {
    'wait0': 'e106a854282b0e958846475707193fb56320ed6c',
    'wait1': '368ce1416c23c1ed9a428d1ce2bbc79e77c27780',
}
NEW_KERNELS = {
    'aarch64': '6ff79733552b3b3c5638ef04a4b87d438b37d181d968f3bbeb21ecebc8e05099',
    'x86_64': '48f2481ad451d6615eca7cbb9dd48d8d297cf14f494127723391f112ec177d07',
}
SECTORS = (256 << 20) // 512
TIMEOUT = re.compile(rb'Keruba block timeout op=(read|write) sector=(\d+) bytes=(\d+) '
                     rb'elapsed_ns=(\d+) allowance_ns=(\d+)')


def expected_launch(arch, cpus, revision, mode):
    pins = CLONE3.inputs[arch]
    argv = BASE['command'](arch, '$QEMU', '$KERNEL', '/root.img', cpus, ('01',), pins['accel'])
    argv = THREADS['portable_argv'](list(map(str, argv)))
    rng = argv.index('rng-random,filename=/dev/urandom,id=rng0')
    argv[rng] = 'rng-random,filename=$RNG,id=rng0'
    if mode != 'control':
        index = argv.index('-blockdev')
        disk = json.loads(argv[index + 1])
        disk['file'] = {'driver': 'throttle', 'throttle-group': 'delay', 'file': disk['file']}
        argv[index + 1] = json.dumps(disk, separators=(',', ':'), sort_keys=True)
        argv[index:index] = ['-object', f'throttle-group,id=delay,x-bps-{mode}=1024']
    kernel = pins['keruba_sha256'] if revision == 'wait0' else NEW_KERNELS[arch]
    return {'arch': arch, 'cpus': cpus, 'kernel_sha256': kernel, 'disk_sha256': pins['disk_sha256'], 'argv': argv}


class BlockWaitArchiveTests(unittest.TestCase):
    def check_timeout(self, line, mode):
        match = TIMEOUT.fullmatch(line)
        self.assertIsNotNone(match, line)
        self.assertEqual(match[1], mode.encode('ascii'))
        sector, length, elapsed, allowance = map(int, match.groups()[1:])
        self.assertEqual(allowance, 2_000_000_000)
        self.assertGreaterEqual(elapsed, allowance)
        self.assertGreater(length, 0)
        self.assertLessEqual(length, 64 << 10)
        self.assertEqual(length % 512, 0)
        self.assertLessEqual(sector + length // 512, SECTORS)

    def check_serial(self, raw, arch, cpus, revision, mode):
        lines = [line for line in raw.splitlines() if line]
        if arch == 'aarch64':
            platform, level = rb'Keruba arm64 / FDT', b'EL0'
        else:
            platform, level = rb'Keruba x86_64 / PVH', b'CPL3'
        self.assertRegex(lines[0], rb'^' + platform + rb' 0x[0-9a-f]+$')
        self.assertEqual(lines[1:3], [
            b'Keruba root /dev/vda ext4 read_only=false, 65536 frames',
            f'Keruba vda sectors={SECTORS} read_only=false'.encode('ascii'),
        ])
        if mode == 'read':
            self.assertEqual(lines[3], b'Keruba boot refused ext4 errno 110')
            if revision == 'wait1':
                self.assertEqual(len(lines), 6)
                self.check_timeout(lines[4], mode)
                self.assertEqual(lines[5], b'Keruba disk shutdown errno 110')
            else:
                self.assertEqual(len(lines), 4)
            return

        self.assertRegex(lines[3], rb'^Keruba ' + level + rb' /sbin/init entry=0x[0-9a-f]+ sp=0x[0-9a-f]+$')
        case = [
            f'K-THREADS ready {arch} 01'.encode('ascii'),
            b'K-THREADS start 01',
            b'KERUBA-PTHREAD 01 BEGIN clone3-fork',
            b'KERUBA-PTHREAD 01 STEP 01 child had its own PID and TID, reported its parent PID and exited 71 after release',
            b'KERUBA-PTHREAD 01 PASS clone3-fork',
            b'K-THREADS end 01 0',
            b'K-THREADS done',
        ]
        if cpus == 4:
            case.insert(0, b'Keruba SMP online=4')
        if mode == 'write':
            case.append(b'mount: mounting /dev/vda on / failed: I/O error')
        self.assertEqual(lines[4:4 + len(case)], case)
        tail = lines[4 + len(case):]
        if mode == 'control':
            self.assertEqual(tail.pop(), b'Keruba power down')
        else:
            self.assertEqual(tail.pop(), b'Keruba disk shutdown errno 5, offline check required')
            if revision == 'wait1':
                self.check_timeout(tail.pop(), mode)
        BASE['ARM']['REF'].check_keruba_shutdown(tail, cpus, init_may_run=CLONE3.init_may_run)

    def test_block_wait_archive(self):
        data = json.loads(ARCHIVE.read_bytes())
        self.assertEqual(data['schema'], 'keruba-diagnostic-block-wait/1')
        self.assertEqual(data['revisions'], REVISIONS)
        boots = data['boots']
        profiles = product(THREADS['ARCHES'].items(), (1, 4),
                           (('wait0', 'read'), ('wait0', 'write'),
                            ('wait1', 'read'), ('wait1', 'write'), ('wait1', 'control')))
        expected = set()
        for (short, arch), cpus, (revision, mode) in profiles:
            name = f'{revision}-{short}{cpus}-{mode}'
            expected.add(name)
            with self.subTest(boot=name):
                row = boots[name]
                self.assertEqual(row['launch'], expected_launch(arch, cpus, revision, mode))
                for field in ('serial', 'stderr', 'status'):
                    payload = row[field].encode('ascii')
                    self.assertEqual(hashlib.sha256(payload).hexdigest(), row[f'{field}_sha256'])
                self.assertEqual(row['status'], '0\n')
                self.assertEqual(row['stderr'], '')
                self.check_serial(row['serial'].encode('ascii'), arch, cpus, revision, mode)
        self.assertEqual(set(boots), expected)


if __name__ == '__main__':
    unittest.main()
