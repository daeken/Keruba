# SPDX-License-Identifier: MIT
"""Check three Ubuntu Server mount refusals and the separate repeat boots."""
from hashlib import sha256
import json
from pathlib import Path
import runpy
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent / 'results/thread-mount-rejected-20270101'
REPEAT = ROOT / 'repeat'
THREADS = runpy.run_path(str(HERE / 'check.py'))
WAL = runpy.run_path(str(HERE / 'wal_exit.py'))
WORK = THREADS['WORK']
CHECK = WORK['CHECK']
QEMU = {
    'aarch64': '69fbb908c063d8bf20f3f1ccaeca33f1f47c822630e8dba255873625382e9e37',
    'x86_64': '88fb2f499f4851e7eb66fbac5f9e9e337202c3d108b482cae010c8d895f66b59',
}


def digest(data):
    return sha256(data).hexdigest()


def load(path):
    return json.loads(path.read_bytes())


class RepeatMountTests(unittest.TestCase):
    def test_original_rejections_and_fresh_disk_repeats(self):
        manifest = load(ROOT / 'mounts.json')
        self.assertEqual(manifest['schema'], 'keruba-thread-mount-refusals/1')
        self.assertEqual([r['name'] for r in manifest['runs']],
                         ['aarch64-5858c7a', 'x86_64-5bdd9ab', 'aarch64-9facf89'])
        for run in manifest['runs']:
            with self.subTest(name=run['name']):
                self.check_run(run)

    def check_run(self, original):
        name, arch, label = (original[k] for k in ('name', 'arch', 'phase'))
        self.assertEqual(name, arch + '-' + original['revision'][:7])
        self.assertEqual(original['cpus'], 4)
        refused = (ROOT / (name + '.serial.bin')).read_bytes()
        self.assertEqual(digest(refused), original['serial_sha256'])
        self.assertEqual(refused.splitlines()[-1], b'Keruba boot refused ext4 errno 110')
        self.assertNotIn(b'/sbin/init entry=', refused)
        self.assertNotIn(b'Keruba power down', refused)
        self.assertIsNone(original['qemu_status'])
        self.assertEqual(original['e2fsck_status'], 0)
        self.assertEqual(digest((ROOT / (name + '.e2fsck.txt')).read_bytes()), original['e2fsck_sha256'])

        repeat = load(REPEAT / (name + '.json'))
        self.assertEqual(repeat['launch'], {'argv': original['argv'], 'before': original['disk_before_sha256']})
        self.assertEqual(repeat['storage'], 'tmpfs')
        self.assertEqual(repeat['status'], 0)
        self.assertEqual(repeat['stderr_bytes'], 0)
        report = repeat['report']
        self.assertEqual(report['qemu_sha256'], QEMU[arch])
        self.assertEqual(report['kernels']['keruba'], original['kernel_sha256'])
        self.assertEqual((report['arch'], report['cpus'], report['workload']), (arch, 4, original['suite']))
        boot, = report['boots']
        self.assertEqual((boot['case'], boot['system'], boot['cpus']), (label, 'keruba', 4))
        self.assertEqual(boot['before'], original['disk_before_sha256'])
        self.assertNotEqual(boot['before'], boot['after'])
        self.assertEqual(repeat['checked_disk_sha256'], [boot['after'], boot['after']])
        self.assertEqual(repeat['e2fsck_status'], 0)
        self.assertEqual(repeat['e2fsck'].splitlines()[-1], boot['e2fsck'])
        self.assertNotIn('skipping journal recovery', repeat['e2fsck'].lower())

        python = report['workload'] == 'python'
        task, key, argument = (THREADS, 'threads', 4) if python else (WAL, 'wal_exit', label == 'linux-to-keruba')
        self.assertEqual(digest(task['GUEST'].read_bytes()), report['guest_sha256'])
        platform = CHECK['ARM'] if arch == 'aarch64' else WORK['AMD']['NATIVE']
        standard = CHECK['drive'](True, platform=platform)
        argv = list(original['argv'])
        idx = argv.index('-append') + 1
        argv[idx] = argv[idx].removesuffix(' systemd.mask=fwupd-refresh.timer')
        requests = standard[:-2] + WORK['timer_request'](argv) + task['drive'](argument) + standard[-2:]
        self.assertEqual(argv, original['argv'])
        planned = digest(b''.join(data for _, data in requests))
        self.assertEqual(planned, original['planned_input_sha256'])
        self.assertEqual(planned, repeat['planned_input_sha256'])

        raw = (REPEAT / (name + '.serial.bin')).read_bytes()
        self.assertEqual(digest(raw), boot['serial_sha256'])
        observed = CHECK['check_serial'](raw, 'keruba', 4, True, platform=platform)
        self.assertEqual(observed, {field: boot[field] for field in ('observations', 'warnings')})
        lines = CHECK['serial_lines'](raw)
        self.assertEqual(WORK['timer_observation'](lines), boot['masked_timer'])
        self.assertEqual(task['observations'](lines, argument), boot[key])
        baseline = load(REPEAT / 'warning-baselines.json')[arch]
        differences = task['SERVICE']['warnings'](boot, baseline, 4, guest=task['GUEST'],
                                                 target=task['TARGET'], raw=raw)
        self.assertEqual(differences, boot['warning_changes'])
        self.assertEqual(differences['new'], [])


if __name__ == '__main__':
    unittest.main()
