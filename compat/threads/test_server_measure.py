# SPDX-License-Identifier: MIT
from contextlib import contextmanager
import gzip
import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
MEASURE = runpy.run_path(str(HERE / 'server_measure.py'))
DIAG, CHECK, WORK = (MEASURE[key] for key in ('DIAG', 'CHECK', 'WORK'))
FIXTURE = runpy.run_path(str(HERE.parent / 'ubuntu/test_journal_check.py'))
THREADS = runpy.run_path(str(HERE / 'test_check.py'))

SMP = [
    'Keruba SMP outstanding_at_stop=1', 'Keruba SMP cpu=0 runs=8 timer=0',
    'Keruba SMP cpu=1 runs=2 timer=1 drained_tid=9', 'Keruba SMP cpu=2 runs=0 timer=0',
    'Keruba SMP cpu=3 runs=1 timer=0', 'Keruba SMP parked=3 migrations=2 overlap_ns=10',
]


def snapshot(digest, *, last=2, arch='aarch64'):
    final = dict(sequence=1, tid=1, phase='dispatch', operation=142,
                 native=169 if arch == 'x86_64' else 142, call=3)
    counters = dict.fromkeys(DIAG['COUNTERS'].values(), 0)
    counters.update(events=1, calls=3, returned=2, serving=3, issued=3, collected=3, max_outstanding=2)
    return dict(
        schema='keruba-diagnostics/1', arch=arch, cpus=4, slots=32, kernel_sha256=digest,
        state='powered-off', pool_stage='drained', incomplete=[], counters=counters,
        pools={key: dict(initial=1, last=last, peak=4, capacity=32) for key in DIAG['LIFETIME_POOLS']},
        devices={key: dict(errors=0) for key in DIAG['DEVICES']},
        tickets=[dict(cpu=1, outstanding=0), dict(cpu=3, outstanding=0)], active=[final], history=[final],
    )


class ServerMeasurementTests(unittest.TestCase):
    def test_measurements_allow_different_live_counts_and_reject_inconsistent_evidence(self):
        stop = MEASURE['shutdown']([*SMP, 'Keruba power down'], 4)
        diff = MEASURE['differences']
        measure = MEASURE['measurements']
        for arch in ('aarch64', 'x86_64'):
            control, threaded = [measure(snapshot('image', last=last, arch=arch), arch, 4, 'image', stop)
                                 for last in (2, 3)]
            self.assertEqual(diff(control, threaded)['private_frames'], {'initial': 0, 'last': 1, 'peak': 0})
        for key, value in [('kernel_sha256', 'other'), ('slots', 16), ('state', 'shutdown-error'),
                           ('pool_stage', 'before-drain'), ('incomplete', [1]), ('history', []),
                           ('active', []), ('active', snapshot('image')['active'] * 2), ('tickets', [])]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                measure(snapshot('image') | {key: value}, 'aarch64', 4, 'image', stop)
        for section, field, change in [('counters', 'collected', 2), ('counters', 'device_timeouts', 1),
                                        ('counters', 'limit_errors', 1), ('counters', 'fd_limit_errors', 1),
                                        ('pools', 'tasks', dict(initial=1, last=5, peak=4, capacity=32)),
                                        ('devices', 'flush', dict(errors=1))]:
            report = snapshot('image')
            report[section][field] = change
            with self.subTest(section=section, field=field), self.assertRaises(ValueError):
                measure(report, 'aarch64', 4, 'image', stop)
        with self.assertRaisesRegex(ValueError, 'capacity changed'):
            changed = snapshot('image')
            changed['pools']['open_files']['capacity'] += 1
            diff(snapshot('image'), changed)

    def test_single_cpu_measurement_requires_no_worker_ticket(self):
        stop = MEASURE['shutdown'](['Keruba power down'], 1)
        report = snapshot('image')
        report.update(cpus=1, tickets=[])
        report['counters'].update(issued=0, collected=0, max_outstanding=0)
        self.assertEqual(MEASURE['measurements'](report, 'aarch64', 1, 'image', stop)['tickets'], [])
        report['tickets'] = [dict(cpu=1, outstanding=1)]
        with self.assertRaisesRegex(ValueError, 'inconsistent diagnostic worker return'):
            MEASURE['measurements'](report, 'aarch64', 1, 'image', stop)

    def test_check_control_and_collect_identified_shutdown_workers(self):
        control = THREADS['console']()[:1] + ['THREAD-CONTROL native=1', 'THREAD-CONTROL exit=0', 'CLOUD-CHECK END']
        self.assertEqual(MEASURE['control_observations'](control), ['native=1', 'exit=0'])
        for bad in (control[:2] + control[-1:], control[:2] + ['THREAD-CHECK exit=0'] + control[2:],
                    control[:-1] + control[-2:], control[:1] + control[-1:] + control[1:-1]):
            with self.assertRaises(ValueError):
                MEASURE['control_observations'](bad)
        worker = MEASURE['shutdown']([*SMP, 'Keruba power down'], 4)
        self.assertEqual(worker['per_cpu'][1], {'runs': 2, 'timer': 1, 'drained_tid': 9})
        with self.assertRaisesRegex(ValueError, 'missing shutdown worker'):
            without_tid = [line.replace(' drained_tid=9', '') for line in SMP]
            MEASURE['shutdown']([*without_tid, 'Keruba power down'], 4)

    def test_record_then_review_checks_the_launch_sidecar_and_serial_input(self):
        sha = MEASURE['sha']
        cases = []

        def boot(argv, timeout, case, drive):
            label = case.name
            cases.append(label)
            system = 'linux' if label == 'linux' else 'keruba'
            raw = FIXTURE['CLOUD_SAMPLE'](system, 4, True)
            if system == 'keruba':
                old = b'Keruba SMP outstanding_at_stop=0\r\nKeruba SMP parked=3 migrations=1'
                raw = raw.replace(old, '\r\n'.join(SMP).encode())
            lines = ['THREAD-FIXTURE masked inactive']
            if label == 'diagnostic-control':
                lines += ['THREAD-CONTROL native=1', 'THREAD-CONTROL exit=0']
                self.assertIn(b'runpy.run_path', drive[-3][1])
            else:
                lines += THREADS['console']()[1:-1]
                self.assertIn(b'/usr/bin/python3 -I -S /run/keruba-threads.py 4', drive[-3][1])
            raw = raw.replace(b'CLOUD-CHECK END', '\r\n'.join([*lines, 'CLOUD-CHECK END']).encode())
            self.assertIn('systemd.mask=fwupd-refresh.timer', argv[argv.index('-append') + 1])
            (case / 'serial.bin').write_bytes(raw)
            (case / 'qemu-stderr.bin').write_bytes(b'')
            (case / 'root.img').write_bytes(label.encode())
            return raw, b'', 0

        @contextmanager
        def recording(argv, case):
            self.assertTrue((case / 'root.img').is_file())
            image = Path(argv[argv.index('-kernel') + 1])
            memory = case / 'private-ram-test' / 'memory'
            yield DIAG['annotate'](argv, memory)
            self.assertEqual(cases[-1], case.name)
            last = 2 if case.name.endswith('control') else 3
            CHECK['write_json'](case / 'diagnostics.json', snapshot(sha(image), last=last))

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve() / 'cloud'
            root.mkdir()
            out = root.parent / 'comparison'
            diagnostic = root.parent / 'server-diag.Image'
            diagnostic.write_bytes(b'diagnostic')
            CHECK['write_json'](DIAG['sidecar'](diagnostic), dict(
                schema='keruba-diagnostics-layout/1', arch='aarch64',
                size=DIAG['LENGTH'], offset=4096, kernel_sha256=sha(diagnostic),
            ))
            with (FIXTURE['cloud_fixture'](root) as baseline,
                  patch.dict(CHECK['CLOUD'], DISK_SHA=sha(root / 'pristine.img'),
                             check=Mock(return_value='offline filesystem passed\n')),
                  patch.object(CHECK['REF'], 'LINUX_IMAGE_SHA', sha(root / 'linux.Image')),
                  patch.dict(CHECK['SMOKE'], boot=boot),
                  patch.dict(WORK['HANDOFF']['CHECK']['SMOKE'], boot=boot),
                  patch.dict(DIAG, recording=recording)):
                def run(review):
                    vm = WORK['Server'](root, out, None, 4, review, 60, mask_fwupd_timer=True)
                    MEASURE['run'](vm, None if review else diagnostic)

                run(False)
                report = MEASURE['read'](out / 'result.json')
                self.assertEqual(cases, ['linux', 'keruba', 'diagnostic-control', 'diagnostic-threads'])
                self.assertEqual(report['pool_deltas']['tasks']['last'], 1)
                self.assertEqual(report['kernels']['linux'], baseline['kernels']['linux'])
                run(True)
                self.assertEqual(len(cases), 4)
                for name, error in [('launch.json', 'wrong QEMU command'), ('stdin.bin', 'wrong serial input'),
                                    ('diagnostics.json', 'changed observations'),
                                    ('../diagnostic.Image.diagnostics.json', 'changed observations')]:
                    path = out / 'diagnostic-threads' / name
                    original = path.read_bytes()
                    if name == 'launch.json':
                        changed = MEASURE['read'](path)
                        changed['argv'][changed['argv'].index('-smp') + 1] = '1'
                        CHECK['write_json'](path, changed)
                    else:
                        path.write_bytes(original + b' ')
                    with self.subTest(name=name), self.assertRaisesRegex(ValueError, error):
                        run(True)
                    path.write_bytes(original)
                stale = out / 'diagnostic-threads/private-ram-remnant'
                stale.mkdir()
                with self.assertRaisesRegex(ValueError, 'retained diagnostic memory backing'):
                    run(True)
                self.assertEqual(len(cases), 4)


class ArchivedServerMeasurements(unittest.TestCase):
    def test_sixteen_boots_and_all_eight_diagnostic_traces(self):
        root = HERE.parent / 'results/thread-server-resources-51754dc'
        fixtures = runpy.run_path(str(HERE / 'record.py'))['FAILED']
        self.assertEqual(fixtures.revision, '51754dc60e8e36f0e542c4be591cbb2b1af41aff')
        images = {
            'aarch64': ('bf90b5a46574159561ffefa7ec93211c7f68e2d517d5df95eda98190695255af', 923),
            'x86_64': ('d25c5e78815bd0f67eff9db4f67e5fa77772666ab028fc6029478331b8336501', 1857),
        }
        checked = set()
        for arch, (diagnostic, frames) in images.items():
            pins = fixtures.inputs[arch]
            expected = dict(tasks=1, processes=1, spaces=1, fd_tables=1, waiting=0, open_files=2,
                            pipes=0, current_fds=4, shared_pages=0, private_frames=frames)
            for cpus in (1, 4):
                with self.subTest(arch=arch, cpus=cpus):
                    path = root / f'{arch}-{cpus}.json'
                    checked.add(path)
                    report = MEASURE['read'](path)
                    self.assertEqual((report['arch'], report['cpus'], report['schema']),
                                     (arch, cpus, MEASURE['SCHEMA']))
                    self.assertEqual(report['kernels'], dict(linux=pins['linux_sha256'],
                                     keruba=pins['keruba_sha256'], diagnostic=diagnostic))
                    self.assertEqual(report['diagnostic_input']['layout']['kernel_sha256'], diagnostic)
                    self.assertEqual(report['qemu_sha256'], pins.get('qemu_executable_sha256')
                                     or pins['qemu_launcher_sha256'])
                    self.assertEqual(report['guest_sha256'],
                                     '45fd9244c778323bf427c21c8e200773505d6b918aeb677677886c589e1831a9')
                    boots = report['boots']
                    self.assertEqual([b['case'] for b in boots],
                                     ['linux', 'keruba', 'diagnostic-control', 'diagnostic-threads'])
                    self.assertEqual([b['system'] for b in boots], ['linux'] + ['keruba'] * 3)
                    samples = []
                    for b in boots:
                        self.assertEqual(b['cpus'], cpus)
                        self.assertEqual(b['before'], report['disk_sha256'])
                        self.assertNotEqual(b['after'], b['before'])
                        self.assertIn('/65536 files', b['e2fsck'])
                        self.assertEqual(b['masked_timer'], 'fwupd-refresh.timer')
                        self.assertEqual(b['warning_changes']['new'], [])
                        if b['case'] == 'diagnostic-control':
                            self.assertEqual(b['control'], ['native=1', 'exit=0'])
                            self.assertNotIn('threads', b)
                        else:
                            self.assertEqual(b['threads'], [
                                'append=42 joined', f'batches=8 workers=32 live=5 tls=ok affinity={cpus}',
                                'timeout=ok remaining=1', 'rusage=ok', 'exit=0',
                            ])
                        if b['system'] == 'keruba':
                            self.assertEqual(b['shutdown']['parked'], cpus - 1)
                        if not b['case'].startswith('diagnostic-'):
                            self.assertNotIn('resources', b)
                            continue
                        trace = root / f"{path.stem}-{b['case']}.json.gz"
                        checked.add(trace)
                        raw = gzip.decompress(trace.read_bytes())
                        self.assertEqual(hashlib.sha256(raw).hexdigest(), b['diagnostics_sha256'])
                        sample = MEASURE['measurements'](json.loads(raw), arch, cpus, diagnostic, b['shutdown'])
                        self.assertEqual(sample, b['resources'])
                        self.assertEqual({k: v['last'] for k, v in sample['pools'].items()}, expected)
                        samples.append(sample)
                    self.assertEqual(MEASURE['differences'](*samples), report['pool_deltas'])
        self.assertEqual(set(root.glob('*.json*')), checked)


if __name__ == '__main__':
    unittest.main()
