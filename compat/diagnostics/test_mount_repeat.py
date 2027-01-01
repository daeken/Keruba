# SPDX-License-Identifier: MIT
"""Replay the plans without access to a VM, RAID device or local roots."""
from datetime import datetime
import gzip
import hashlib
import json
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

M = runpy.run_path(str(Path(__file__).with_name('mount_repeat.py')))
WORK, CHECK, ROOT = M['WORK'], M['CHECK'], M['RESULTS']
ARCHIVES = {
    'aarch64-5858c7a': '3c404fd1a5e1f586242e9ab0d6a6155a161d4019fc42541f46a765759f0222c5',
    'aarch64-9facf89': 'dac6c3df64b28e5eb596522dffee6350207f8e2ba8b6be052b25a14b02bc1e0f',
    'x86_64-203fcd0': '4a486efe2d87d8ef1da1937691f8fee6560684794b9366f4fe5ca99150c9555e',
    'x86_64-5bdd9ab': '8a8aeab29b0311d494b1107ed8dbefa12fbe08f80eb75cc53a4dc9d84d3514e9',
}
TIMINGS = {
    'aarch64-5858c7a': '4d007adc09460a14b2602f2a7f39e0ae4373562338965bfec23c1e488a13f8ac',
    'aarch64-9facf89': 'f7e06b9c72b2a88aeb6f1e6aa7e4b5f8c74369225ef032a75708b9b1cea86597',
    'x86_64-203fcd0': '5ba227d6f3c68631f652daf9d7c57d027f9d92fb10ad52c37838385772647ac1',
    'x86_64-5bdd9ab': 'ada96abec4a6266fd2324a9d6dcad10ea61985576d9d73a04369c7641e31e242',
}
COPIES = {
    '4-sync0': '8c06e85194c2b9898cb32e13ff8f77f3cf6f09bb6ff8acfe0e06a634523bc567',
    '4-wait0': '7124f59519628647cfdfed6eeabc233e72b54d12901e78c310e56f5f64a5558d',
    '4-wait1': '4067a419cd68911311b463da022d33104c991975f32d9aa86452b16d1988ddcf',
    '4-sync1': '3d38a57e9d09222ec92aa8ea4e93be80848b3c0df159b4835471e5603449fc99',
    '2-sync0': 'd225703eb794dae91029792851f141945710c5e2454f450cf4322d5a9280b842',
    '2-wait0': '1016a80be14ccafd882c329d704aab3edb6daa1820d8cc54d2ccfbd7b600a37b',
    '3-sync0': 'bd85ef494595f8d499c13ef581ba9269c934dc3ebf6ab7946ba5ca86b2a9ae8d',
    '3-wait0': '67dcf55db64d30c688740373e88826e67c9a20505338696debf9fff0ebc4b0a2',
    '1-sync0': '127ce54076e31419196e071117929a45627a530f786c2ee3a444451c66c25846',
    '1-wait0': '0793bcdc100768eeb09f9a03dce69eed38e4f329e49efb28285ee425dc82857f',
}
FIRST_FLUSH = {
    '4-direct': '6da66068709d222f963d6e9805d6e68c2509b814873e7c899b31e506e87fa2ad',
    '4-sync': '0236ca2865b130c1225b04687afea64de727cc0781e9cdc7bf3f0a6cf3181dd1',
    '2-sync': 'f8b3ef87dc85a541304a41f31b0e2c9dbc210b16cabfc3d677f325851d9f9b53',
    '2-direct': '64d869a3b825a7da30bb65fa3a5c1c8fea26a52aa9dfe397dc30a353a1718b05',
    '3-direct': '9e150fab907bfe208a42a78f9160ab4abc303843de476dd7f6dd4a13d2977f75',
    '3-sync': '5277004d6cafff7e0a65fd8e8a173ba2e5dea7159ff65bfdd694d0fef397fc85',
    '1-sync': 'c0f915a81ff3765209ad8b1989913f0d52ffe0bc78d22e25a00d0c43d06f6579',
    '1-direct': '08b28f91f76adf614984eb04911499f38a87df800bad1462baf60dfb90d1ad7f',
}
DELAYED = {
    '1-control': 'fe8ced636c64fe2002764999ef25e484b553c8dc3fecddcf2971791272009cc9',
    '1-flush': '46a1d7b2b1f327b9ca7fcc182d21adac901ee7bad11e5e627ba2a6b8405061b3',
    '1-short': 'fb59d89871c35b2ccc2cfee067f9f2692224050c701c591c906b0bc706dd53a6',
    '1-write': 'c3333aabecf96915ec720d2f6a9480fa351cf4a10f3e3de3f1dd39083aeca434',
    '2-control': 'aba6937129b5b1c41789473d12bef0179cfddb29e7936bf3364ff3fd723269d8',
    '2-flush': '91b778d715e74ecb208e2eba95dd45f23c52684c7cbebfbcd243d98f3ab93d94',
    '2-short': '1a43e4af43d2f40e942f231f6f3d5aa6d2f8f1b0b2cc19e05cd7cbae9ee3e002',
    '2-write': '56803b1a25d37d2c1db6bd60f2ba9eee92e7239302c590d2420795c4c930997d',
    '3-control': 'e1202fd7850d7242121211757dc8a0588cf77f79aca8b5db8ebc307bf526d5bf',
    '3-flush': '2c14845d88dc99b4fcc2c2c07dbf7125e59127a20e1ea5337b8fe9f95da43e91',
    '3-short': 'ea228cc1f63bd70b9372e8891d2d1ea825a2c165b6039c79032ebb4c4a350867',
    '3-write': '19a748c0ec601960ae6dea15e7de73dbdee81279c7a8d904e07233bed43f743f',
    '4-control': 'b49d6cd838c0ce39177433e5f5866b7351338a8c3c5f8f651370be433d30cfa9',
    '4-flush': '52b9fc304ce06e1ec1ace1c1c75bc090b7cdd96dfb652efaf36bcad776facbfe',
    '4-short': 'c412b445b1ba67a4330ff5434cbf5373a433db912a92578e289d971722b43749',
    '4-write': '73a0da4642528804f2822440f4915e14094c5c53807aa3bbcb08b389f445e218',
}
WORKLOADS = {'1': 'aarch64-5858c7a', '2': 'x86_64-5bdd9ab', '3': 'aarch64-9facf89', '4': 'x86_64-203fcd0'}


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

    def test_repeats_on_the_original_host_storage(self):
        table = M['cases']()
        for group, hashes in [('raid', ARCHIVES), ('latency', TIMINGS)]:
            folder = ROOT / group
            self.assertEqual({f.name for f in folder.iterdir()}, {name + '.json.gz' for name in table})
            for name, row in table.items():
                with self.subTest(name=name, group=group):
                    data = gzip.decompress((folder / (name + '.json.gz')).read_bytes())
                    self.assertEqual(hashlib.sha256(data).hexdigest(), hashes[name])
                    self.check_repeat(name, row, json.loads(data), group)

    def test_prepared_copies_same_launch_with_sync_or_pause(self):
        table = M['cases']()
        folder = ROOT / 'copy'
        self.assertEqual({p.name for p in folder.iterdir()}, {f'{key}.json.gz' for key in COPIES})
        names = WORKLOADS
        labels = ['under 1 ms', '1–10 ms', '10–100 ms', '100 ms–1 s', '1–2 s',
                  '2–5 s', '5–15 s', '15–30 s', '30 s or more']
        previous, sync = None, {}
        docs = (ROOT / 'README.md').read_text()
        for key, digest in COPIES.items():
            with self.subTest(key=key):
                data = gzip.decompress((folder / f'{key}.json.gz').read_bytes())
                self.assertEqual(hashlib.sha256(data).hexdigest(), digest)
                repeat = json.loads(data)
                case, step = key.split('-')
                name = names[case]
                row = table[name]
                self.check_repeat(name, row, repeat, 'copy')
                report = repeat['report']
                obs, host = report['copy'], report['host_io']
                if step.startswith('sync'):
                    request = {'mode': 'sync'}
                    if step == 'sync0':
                        sync[case] = (obs['elapsed_ns'] + 999_999) // 1_000_000
                else:
                    request = {'mode': 'wait', 'requested_ms': sync[case]}
                self.assertEqual(obs, M['review_copy'](obs, request, row['disk_before_sha256'], host))
                if previous:
                    self.assertGreater(obs['start'], previous)
                previous = host['end'][0]
                stats = report['block_latency']['flush']
                bins = stats['bins']
                slowest = labels[max(i for i, count in enumerate(bins) if count)]
                self.assertIn(f"(copy/{key}.json.gz) | {obs['elapsed_ns'] / 1e6:,.1f} ms | "
                              f"{stats['operations']:,} | {sum(bins[4:])} | {slowest} |", docs)
        self.assertEqual(set(sync), set(names))

    def test_first_flush_in_each_original_workload_with_and_without_copy_sync(self):
        table = M['cases']()
        folder = ROOT / 'first-flush'
        keys = {n + '-' + mode for n in WORKLOADS for mode in ('direct', 'sync')}
        self.assertEqual(set(FIRST_FLUSH), keys)
        self.assertEqual({p.name for p in folder.iterdir()}, {f'{key}.json.gz' for key in keys})
        docs = (ROOT / 'README.md').read_text()
        prior_end = 0
        later_count = 0
        for key, digest in FIRST_FLUSH.items():
            with self.subTest(key=key):
                data = gzip.decompress((folder / f'{key}.json.gz').read_bytes())
                self.assertEqual(hashlib.sha256(data).hexdigest(), digest)
                repeat = json.loads(data)
                case, mode = key.split('-')
                name = WORKLOADS[case]
                row = table[name]
                self.check_repeat(name, row, repeat, 'first-flush')
                report = repeat['report']
                host = report['host_io']
                if mode == 'sync':
                    obs = report['copy']
                    self.assertEqual(obs, M['review_copy'](obs, {'mode': 'sync'}, row['disk_before_sha256'], host))
                    self.assertGreater(obs['start'], prior_end)
                else:
                    self.assertNotIn('copy', report)
                self.assertGreater(host['start'][0], prior_end)
                prior_end = host['end'][0]

                stats = report['block_latency']
                sample = stats['first_flush']
                self.assertLessEqual(sample['after_ns'], host['elapsed_ns'])
                writes, flush = sample['write']['operations'], sample['flush']
                # These eight captures isolate exactly one completed flush.
                # The monitor can also return a batch on a different launch.
                self.assertEqual((writes, flush['operations']), (1, 1))
                self.assertEqual(sum(flush['bins'][4:]), int(mode == 'direct'))
                later_count += stats['flush']['operations'] - flush['operations']
                later = sum(stats['flush']['bins'][4:]) - sum(flush['bins'][4:])
                self.assertEqual(later, 0)
                self.assertIn(f"(first-flush/{key}.json.gz) | {writes:,} | {flush['operations']} | "
                              f"{flush['total_ns'] / 1e6:,.3f} ms | {later} |", docs)

        self.assertIn(f'All {later_count:,} later', docs)

    def check_repeat(self, name, row, repeat, group):
        if group in ('latency', 'copy', 'first-flush'):
            self.assertEqual(repeat['schema'], 'keruba-mount-latency/1')
            fields = repeat['latency']
            expected = (11, 1, 4) if row['arch'] == 'aarch64' else (9, 2, 1)
            self.assertEqual(tuple(fields['version'][k] for k in ('major', 'minor', 'micro')), expected)
            summary = M['LATENCY']['review'](fields, repeat['launch_sha256'],
                                             first_flush=group == 'first-flush')
            self.assertEqual(summary, repeat['report']['block_latency'])
            base = M['LATENCY']['original'](repeat['launch']['argv'])
        else:
            self.assertEqual(repeat['schema'], 'keruba-mount-host-repeat/1')
            self.assertNotIn('block_latency', repeat['report'])
            base = repeat['launch']['argv']
        self.assertEqual(repeat['source'], name)
        self.assertEqual(repeat['original_launch_sha256'], row['launch_sha256'])
        task = M['workload'](row)
        command, data = plan(row, task)
        self.assertEqual(base, M['portable'](command))
        M['check_plan'](row, base, repeat['launch']['before'], data)
        self.assertEqual(repeat['planned_input_sha256'], row['planned_input_sha256'])
        self.assertEqual(repeat['qemu_status'], 0)
        self.assertEqual(repeat['qemu_stderr_sha256'], hashlib.sha256(b'').hexdigest())
        report = repeat['report']
        self.assertEqual(report['qemu_sha256'], row['qemu_sha256'])
        self.assertEqual(report['kernels']['keruba'], row['kernel_sha256'])
        self.assertEqual(report['guest_sha256'], M['sha'](task[0]['GUEST']))
        arch, cpus = row['arch'], row['cpus']
        self.assertEqual((report['arch'], report['cpus'], report['workload']), (arch, cpus, row['suite']))
        measured = M['review_counters'](report['host_io'])
        self.assertEqual((measured['filesystem'], measured['storage']), ('ext4', 'raid10'))
        self.assertGreater(measured['writes'], 0)
        elapsed = measured['elapsed_ns'] / 1_000_000_000
        busy = measured['io_ms'] / (10 * elapsed)
        summary = f"| {measured['started_utc'][11:19]} | {elapsed:.2f} s | {busy:.2f}% |"
        if group == 'raid':
            self.assertIn(f"(raid/{name}.json.gz) " + summary, (ROOT / 'README.md').read_text())
        elif group == 'latency':
            labels = ['under 1 ms', '1–10 ms', '10–100 ms', '100 ms–1 s', '1–2 s',
                      '2–5 s', '5–15 s', '15–30 s', '30 s or more']
            message = f"(latency/{name}.json.gz) |"
            for op in ('read', 'write', 'flush'):
                values = report['block_latency'][op]
                last = max(i for i, n in enumerate(values['bins']) if n)
                self.assertEqual(values['bins'][4:], [0, 1, 0, 0, 0] if op == 'flush' else [0] * 5)
                if op != 'flush':
                    self.assertEqual(values['bins'][3], 0)
                message += f" {values['operations']:,} | {labels[last]} |"
            self.assertIn(message, (ROOT / 'README.md').read_text())
        after = repeat['original_after_repeat']
        self.assertEqual(after['original_disk_sha256'], row['disk_after_sha256'])
        self.assertGreater(datetime.fromisoformat(after['rehash_utc']),
                           datetime.fromisoformat(measured['started_utc']))

        self.check_workload(row, task, repeat)

    def check_workload(self, row, task, repeat):
        arch, cpus, report = row['arch'], row['cpus'], repeat['report']
        platform = CHECK['ARM'] if arch == 'aarch64' else WORK['AMD']['NATIVE']
        label = row.get('phase') or row['step']
        raw = repeat['serial'].encode()
        result = CHECK['check_serial'](raw, 'keruba', cpus, True, platform=platform)
        result.update(case=label, system='keruba', cpus=cpus, before=row['disk_before_sha256'],
                      after=repeat['checked_disk_sha256'], serial_sha256=hashlib.sha256(raw).hexdigest(),
                      masked_timer=WORK['timer_observation'](CHECK['serial_lines'](raw)),
                      e2fsck=repeat['e2fsck'].splitlines()[-1])
        self.assertNotEqual(result['before'], result['after'])
        self.assertRegex(result['after'], r'^[0-9a-f]{64}$')
        check = repeat['e2fsck']
        self.assertEqual([line[:6] for line in check.splitlines() if line.startswith('Pass ')],
                         [f'Pass {n}' for n in range(1, 6)])
        self.assertNotRegex(check.lower(), 'skipp|recover|warn|error')
        reference = (ROOT.parent / 'thread-compression-20270101/references.json'
                     if row['suite'] == 'thread-compression' else ROOT / 'repeat/warning-baselines.json')
        M['observe'](task, row, raw, M['read'](reference)[arch], result)
        self.assertEqual(report['boots'], [result])

    def test_one_reply_delay_per_private_disk(self):
        harness = runpy.run_path(str(Path(__file__).with_name('mount_delay.py')))
        cases = M['cases']()
        records = ROOT / 'delay'
        self.assertEqual(set(DELAYED), {n + '-' + mode for n in WORKLOADS for mode in harness['DELAYS']})
        recheck = ROOT / 'delay/original-disks.json'
        self.assertEqual(M['sha'](recheck), 'aaba82a25c1ce6b6b699a973d09b1696279dce25ec9d0de99b0877a8d9dbfbed')
        kept = M['read'](recheck)
        self.assertEqual(set(kept), set(cases))
        for name, row in cases.items():
            self.assertEqual(kept[name]['original_disk_sha256'], row['disk_after_sha256'])
            self.assertIsNotNone(datetime.fromisoformat(kept[name]['rehash_utc']).tzinfo)
        self.assertEqual({path.name for path in records.glob('*.json.gz')},
                         {key + '.json.gz' for key in DELAYED})
        changes = M['read'](ROOT / 'changed-bytes.json')['runs']
        for key, sha256 in DELAYED.items():
            with self.subTest(boot=key):
                raw = gzip.decompress((records / (key + '.json.gz')).read_bytes())
                self.assertEqual(hashlib.sha256(raw).hexdigest(), sha256)
                index, mode = key.split('-')
                name = WORKLOADS[index]
                row = cases[name]
                record = json.loads(raw)
                self.check_delay(harness, record, name, row, mode)
                report = record['report']
                if mode in harness['LATE']:
                    serial = record['serial'].encode()
                    self.assertEqual(report['boots'], [])
                    self.assertNotIn('e2fsck', record)
                    self.assertEqual(record['assigned_input_sha256'], hashlib.sha256(b'').hexdigest())
                    self.assertEqual(report['refused'], {
                        'serial_sha256': hashlib.sha256(serial).hexdigest(),
                        'timeout': harness['timeout_result'](name, row, mode, serial),
                        'delta': changes[name],
                    })
                else:
                    self.assertNotIn('refused', report)
                    self.assertEqual(record['assigned_input_sha256'], row['planned_input_sha256'])
                    self.check_workload(row, M['workload'](row), record)

    def check_delay(self, harness, record, name, row, mode):
        self.assertEqual(record['schema'], 'keruba-mount-delay-record/1')
        self.assertEqual(record['runner'], 'f6d3318fce7fc81b0a96262f9b82bc1731f5e76f')
        self.assertEqual(record['source'], name)
        self.assertEqual(record['original_launch_sha256'], row['launch_sha256'])
        self.assertEqual(record['qemu_status'], 0)
        for log in ('qemu_stderr_sha256', 'backend_log_sha256'):
            self.assertEqual(record[log], hashlib.sha256(b'').hexdigest())
        task = M['workload'](row)
        command, data = plan(row, task)
        M['check_plan'](row, command, record['launch']['before'], data)
        expected = harness['diagnostic_command'](M['portable'](command))
        self.assertEqual(record['launch']['argv'], expected)
        self.assertEqual(record['guest_sha256'], M['sha'](task[0]['GUEST']))
        self.assertEqual(record['planned_input_sha256'], row['planned_input_sha256'])

        report = record['report']
        self.assertEqual(report['schema'], 'keruba-mount-delay/1')
        self.assertEqual(report['fixture'], name)
        self.assertRegex(report['launch_sha256'], r'^[0-9a-f]{64}$')
        control = json.loads(gzip.decompress((ROOT / 'raid' / (name + '.json.gz')).read_bytes()))
        for k in ('arch', 'cpus', 'disk_sha256', 'kernels', 'qemu_sha256'):
            self.assertEqual(report[k], control['report'][k])
        self.assertEqual(report['backend'], {
            'plugin_sha256': M['sha'](harness['PLUGIN']), 'version': 'nbdkit 1.42.2', 'mode': mode,
        })
        selected = harness['trace_result'](report['requests'], mode)
        duration = (selected['reply_ns'] - selected['done_ns']) / 1e6
        expected = 'EXPECTED MOUNT REFUSAL' if mode in harness['LATE'] else 'WORKLOAD PASSED'
        self.assertEqual(record['checked_log'].splitlines()[-1],
                         f'{name} {mode} {expected} after {duration:.2f} ms reply delay')

    def test_changed_launch_disk_or_console_is_rejected(self):
        row = M['cases']()['aarch64-5858c7a']
        argv, data = plan(row, M['workload'](row))
        before = row['disk_before_sha256']
        changed = list(argv)
        changed[changed.index('-smp') + 1] = '1'
        for arguments in [(changed, before, data), (argv, '0' * 64, data), (argv, before, data[:-1])]:
            with self.assertRaises(ValueError):
                M['check_plan'](row, *arguments)

    def test_sync_or_wait_uses_only_a_private_copy(self):
        request = SimpleNamespace(sync_copy=False, wait_copy_ms=None)
        self.assertIsNone(M['preparation'](request))
        for invalid in (-1, 0, 60001):
            request.wait_copy_ms = invalid
            with self.assertRaisesRegex(ValueError, 'copy wait'):
                M['preparation'](request)
        with TemporaryDirectory() as tmp:
            disk = Path(tmp) / 'root.img'
            disk.write_bytes(b'copy contents')
            before = M['sha'](disk)
            for sync in (True, False):
                request.sync_copy = sync
                request.wait_copy_ms = None if sync else 2
                plan = M['preparation'](request)
                with patch('os.fsync') as flush, patch('time.sleep') as delay, \
                        patch('time.monotonic_ns', side_effect=[100, 2000100]):
                    result = M['prepare_copy'](disk, before, plan)
                self.assertEqual(flush.call_count, int(sync))
                self.assertEqual(delay.call_count, int(not sync))
                if not sync:
                    delay.assert_called_once_with(0.002)
                self.assertEqual(M['sha'](disk), before)
                after = dict(started_utc=result['started_utc'], start=[2000200, 0, 0, 0])
                self.assertEqual(M['review_copy'](result, plan, before, after), result)
                for changed in [dict(end=3000100), dict(elapsed_ns=True), dict(request={}),
                                dict(disk_sha256='other'), dict(end=2000201, elapsed_ns=2000101)]:
                    with self.assertRaises(ValueError):
                        M['review_copy']({**result, **changed}, plan, before, after)
                if not sync:
                    with self.assertRaisesRegex(ValueError, 'short preboot wait'):
                        M['review_copy'](dict(result, end=2000099, elapsed_ns=1999999), plan, before, after)

    def test_only_explicit_sync_flushes_the_disk_in_a_diagnostic(self):
        _, row = next(iter(M['cases']().items()))
        command, data = plan(row, M['workload'](row))
        for prep in (None, dict(mode='sync'), dict(mode='wait', requested_ms=1)):
            with self.subTest(prep=prep), TemporaryDirectory() as tmp:
                case = Path(tmp)
                disk = case / 'root.img'
                disk.write_bytes(b'copy')
                stats = iter(([1, 0, 0, 0], [2, 0, 0, 0]))
                record = M['Recorder'](row, 'backing', False, prep)
                with (patch.dict(M['Recorder'].launch.__globals__,
                                 device_for=lambda *_: (None, 'ext4', 'raid10'),
                                 counters=lambda _: next(stats)),
                      patch('os.fsync') as flushed,
                      patch.dict(CHECK['SMOKE'], boot=lambda *args, **kwargs: (b'', b'', 0))):
                    record.launch(case, command, 30, [(b'', data)], row['disk_before_sha256'])
                self.assertTrue((case / 'launch.json').exists())
                self.assertEqual(flushed.call_count, int(prep == {'mode': 'sync'}))

    def test_sync_failure_stops_before_launch(self):
        name, row = next(iter(M['cases']().items()))
        command, data = plan(row, M['workload'](row))
        record = M['Recorder'](row, 'backing', True, {'mode': 'sync'})
        with TemporaryDirectory() as tmp:
            case = Path(tmp)
            disk = case / 'root.img'
            disk.write_bytes(b'copy contents')
            with patch.dict(M['prepare_copy'].__globals__, device_for=lambda *_: (None, 'ext4', 'raid10')), \
                    patch('os.fsync', side_effect=OSError('copy could not be synced')), \
                    patch.dict(CHECK, launch_case=lambda *_: self.fail('unexpected VM launch')):
                with self.assertRaisesRegex(OSError, 'copy could not be synced'):
                    record.launch(case, command, 30, [(b'', data)], row['disk_before_sha256'])
            self.assertEqual(list(case.iterdir()), [disk])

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
