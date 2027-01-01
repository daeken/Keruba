# SPDX-License-Identifier: MIT
"""Replay the plans without access to a VM, RAID device or local roots."""
from datetime import datetime
import gzip
import hashlib
import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

M = runpy.run_path(str(Path(__file__).with_name('mount_repeat.py')))
WORK, CHECK, ROOT = M['WORK'], M['CHECK'], M['RESULTS']


def plan(row, task):
    script, argument = task
    platform = CHECK['ARM'] if row['arch'] == 'aarch64' else WORK['AMD']['NATIVE']
    command = list(row['argv'])
    index = command.index('-append') + 1
    command[index] = command[index].removesuffix(' systemd.mask=fwupd-refresh.timer')
    usual = CHECK['drive'](True, platform=platform)
    requests = usual[:-2] + WORK['timer_request'](command) + script['drive'](argument) + usual[-2:]
    return command, b''.join(data for _, data in requests)


class MountRepeat(unittest.TestCase):
    def test_all_four_starting_points_and_corresponding_workloads(self):
        table = M['cases']()
        self.assertEqual(set(table), {'aarch64-5858c7a', 'x86_64-5bdd9ab', 'aarch64-9facf89', 'x86_64-203fcd0'})
        for name, row in table.items():
            with self.subTest(name=name):
                task = M['workload'](row)
                command, data = plan(row, task)
                self.assertEqual(command, row['argv'])
                M['check_plan'](row, command, row['disk_before_sha256'], data)
                if row['suite'] == 'thread-compression':
                    archive = ROOT.parent / 'thread-compression-20270101'
                    first = json.loads(gzip.decompress((archive / 'weighted-x86_64-1.json.gz').read_bytes()))
                    report = first['report']
                    raw = first['consoles']['measured'].encode()
                    reference = M['read'](archive / 'references.json')[row['arch']]
                    boot = report['boots'][-1]
                    image = 'measured'
                else:
                    archive = ROOT / 'repeat'
                    report = M['read'](archive / (name + '.json'))['report']
                    raw = (archive / (name + '.serial.bin')).read_bytes()
                    reference = M['read'](archive / 'warning-baselines.json')[row['arch']]
                    boot, = report['boots']
                    image = 'keruba'
                self.assertEqual(boot['before'], row['disk_before_sha256'])
                self.assertEqual(report['qemu_sha256'], row['qemu_sha256'])
                self.assertEqual(report['kernels'][image], row['kernel_sha256'])
                self.assertEqual(M['sha'](task[0]['GUEST']), report['guest_sha256'])
                candidate = {k: boot[k] for k in ('observations', 'warnings', 'system', 'cpus')}
                M['observe'](task, row, raw, reference, candidate)
                self.assertEqual(candidate, {k: boot[k] for k in candidate})

    def test_interrupted_external_boot_diagnostics(self):
        path = ROOT / 'interrupted.json'
        self.assertEqual(M['sha'](path), 'be3866be9c7657b03c202bfb28637bb092b20755aeb9c513375ca04137d5dff8')
        archive = M['read'](path)
        self.assertEqual(archive['schema'], 'keruba-interrupted-server/1')
        self.assertEqual(archive['storage'], 'external')
        self.assertEqual(set(archive['runs']), {'g8b-a', 'g9-a', 'g11-a'})
        launches = {row['launch_sha256'] for row in M['cases']().values()}
        for name, run in archive['runs'].items():
            with self.subTest(name=name):
                files = run['evidence']
                self.assertNotIn(files['launch.json']['sha256'], launches)
                self.assertEqual(files['qemu-stderr.bin']['mtime_utc'][:19], '2027-01-01T03:00:01')
                self.assertEqual(run['status'], 0)
                self.assertIn('terminating on signal 15', run['stderr'])
                self.assertEqual(run['architecture'], 'aarch64')
                self.assertEqual(run['argv'][0], '$QEMU')
                block = json.loads(run['argv'][run['argv'].index('-blockdev') + 1])
                self.assertEqual(block['file']['filename'], '$ROOT')
                lines = run['serial_io_lines']
                self.assertTrue(any('Input/output error' in line for line in lines))
                if run['system'] == 'linux':
                    self.assertIn('during close: Device not configured', run['stderr'])
                    errors = [line for line in lines if 'I/O error, dev vda, sector ' in line]
                    self.assertEqual(len(errors), 23)
                    self.assertEqual(sum(':(READ)' in line for line in errors), 11)
                    self.assertEqual(sum(':(WRITE)' in line for line in errors), 12)
                # Isolate the QEMU status check with an empty console plan.
                # It must reject before reading the serial log or disk.
                with TemporaryDirectory() as tmp:
                    case = Path(tmp)
                    CHECK['write_json'](case / 'launch.json', {'argv': run['argv'], 'before': run['before']})
                    CHECK['write_json'](case / 'status.json', run['status'])
                    (case / 'stdin.bin').write_bytes(b'')
                    (case / 'qemu-stderr.bin').write_text(run['stderr'])
                    with self.assertRaisesRegex(ValueError, 'QEMU failed'):
                        CHECK['inspect_case'](case, run['argv'], run['before'], run['system'], run['cpus'], True, [])

    def test_original_disk_samples_cover_each_retained_console(self):
        path = ROOT / 'host-samples.json'
        self.assertEqual(M['sha'](path), 'c277890d729f53dcf57de34a3d3dc20fc8329de18fb066bb9e8951b6536ac9b6')
        history = M['read'](path)
        self.assertEqual(history['schema'], 'keruba-mount-host-samples/1')
        self.assertEqual((history['filesystem'], history['storage']), ('ext4', 'raid10'))
        table = M['cases']()
        self.assertEqual(set(history['runs']), set(table))
        for name, row in table.items():
            with self.subTest(name=name):
                sample = history['runs'][name]
                for key in ['launch_sha256', 'serial_sha256']:
                    self.assertEqual(sample[key], row[key])
                start, launch, console, end = (datetime.fromisoformat(sample[field]) for field in (
                    'sample_start_utc', 'launch_mtime_utc', 'serial_mtime_utc', 'sample_end_utc'))
                self.assertLessEqual(start, launch)
                self.assertLess(launch, console)
                self.assertLessEqual(console, end)
                self.assertTrue(595 <= (end - start).total_seconds() <= 605)
                self.assertTrue(97 <= sample['util_pct'] <= 100)

    def test_successes_near_the_failures_do_not_identify_a_single_cause(self):
        raw = gzip.decompress((ROOT / 'nearby-boots.json.gz').read_bytes())
        self.assertEqual(hashlib.sha256(raw).hexdigest(), '93ac585c018aa611af8b9c6004c4c6ee1f4f80a72ef5b0b2a3e42610f482ab70')
        nearby = json.loads(raw)
        self.assertEqual(nearby['schema'], 'keruba-mount-neighbors/1')
        self.assertEqual(set(nearby['runs']), {'compression', 'wal-writer', 'python', 'pool', 'service'})
        history = M['read'](ROOT / 'host-samples.json')['runs']
        table = M['cases']()
        for job, boot in nearby['runs'].items():
            with self.subTest(job=job):
                name = boot['comparison']
                failed = table[name]
                self.assertEqual(boot['argv'], M['portable'](failed['argv']))
                self.assertEqual((boot['filesystem'], boot['storage']), ('ext4', 'raid10'))
                self.assertEqual(boot['qemu_sha256'], failed['qemu_sha256'])
                for key, differs in [('kernel_sha256', 'compression'), ('disk_before_sha256', 'wal-writer')]:
                    self.assertEqual(boot[key] != failed[key], job == differs)
                self.assertEqual(boot['planned_input_sha256'] == failed['planned_input_sha256'],
                                 job == 'compression')
                self.assertEqual(boot['qemu_status'], 0)
                console = boot['serial'].encode()
                self.assertEqual(hashlib.sha256(console).hexdigest(), boot['serial_sha256'])
                platform = CHECK['ARM'] if failed['arch'] == 'aarch64' else WORK['AMD']['NATIVE']
                seen = CHECK['check_serial'](console, 'keruba', failed['cpus'], True, platform=platform)
                self.assertIn('pid1=systemd', seen['observations'])
                self.assertEqual(console.splitlines()[-1], b'Keruba power down')
                samples = boot['host_samples']
                self.assertLessEqual(samples[0]['start'], boot['launch_mtime_utc'])
                self.assertGreaterEqual(samples[-1]['end'], boot['serial_mtime_utc'])
                self.assertLess(boot['serial_mtime_utc'], history[name]['launch_mtime_utc'])
                if job in ('compression', 'wal-writer'):
                    original = history[name]
                    self.assertEqual(samples, [dict(start=original['sample_start_utc'],
                                                    end=original['sample_end_utc'],
                                                    util_pct=original['util_pct'])])

    def test_changed_launch_disk_or_console_is_rejected(self):
        row = M['cases']()['aarch64-5858c7a']
        argv, data = plan(row, M['workload'](row))
        before = row['disk_before_sha256']
        changed = list(argv)
        changed[changed.index('-smp') + 1] = '1'
        for arguments in [(changed, before, data), (argv, '0' * 64, data), (argv, before, data[:-1])]:
            with self.assertRaises(ValueError):
                M['check_plan'](row, *arguments)

    def test_aggregate_observation_is_bound_to_both_counter_samples(self):
        stats = M['measurement']('ext4', 'raid10', '2027-01-01T00:00:22+00:00',
                                 [100, 4, 6, 1], [100000100, 7, 7, 32])
        self.assertEqual(M['review_counters'](stats), stats)
        for changed in (dict(writes=2), dict(start=[1, 4, 6, 1]), dict(end=[100000100, 7, 7]),
                        dict(end=[100000100, 7, 7, 21.0]), dict(started_utc='2027-01-01')):
            with self.assertRaises(ValueError):
                M['review_counters']({**stats, **changed})

    def test_device_interval_rejects_reversed_time_and_reset_counters(self):
        start = (100, 4, 6, 1)
        end = (100000100, 7, 7, 32)
        self.assertEqual(M['interval'](start, end), dict(elapsed_ns=100000000, reads=3, writes=1, io_ms=31))
        for bad in [start, (99, 7, 7, 32), (10000100, 3, 7, 32), (10000100, 7, 7, 0)]:
            with self.assertRaises(ValueError):
                M['interval'](start, bad)
