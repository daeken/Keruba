# SPDX-License-Identifier: MIT
"""Check the external volume observations without requiring the retained disks."""

from collections import Counter
from datetime import datetime
import gzip
import hashlib
import json
from pathlib import Path
import re
import runpy
import unittest

ROOT = Path(__file__).resolve().parents[1] / 'results/thread-mount-rejected-20270101'
INDEX = '050af15efb3766ffc2bc08f33e457b2491c726fe5800020f89e79026ec54a5f4'
TRIALS = {
    'g11-a.json.gz': 'afae514ab874243ebfb1da74aff390ec1d70027d0270030c51f6e218ac0350c2',
    'g8b-a-retry.json.gz': '87d88aa3d6f452108755bc26f94594b5ce2fccca1e01e75b7b5ad9b7539b598b',
    'g8b-a.json.gz': '2863a1234b4c7235b5334270ba22f046726ecf5bc707a78cf60cfa36f9ce0d28',
    'g9-a.json.gz': '80ee73283ade436b40e036c8238518eeff80021f22b12ef6f936b2fbd280b6cc',
    'service-current-offline.json.gz': '30cd8cc7f63fa4c201e6b2f45e7da90c844c655cb04d3c4c1a10f9e303868e6f',
    'service-current.json.gz': 'bc27f6a28eb43a547a2ba5637b99f007b000a32d60ca7570bd5ab60b8a18b7bb',
    'service-linux-offline.json.gz': 'b94bc674581a71c692d2a4138c1d5db08e91e4eaefcb7bbe2e26a9c1bbc5fb7f',
    'service-linux.json.gz': '6a0c8e979687ac66d99427e89262a76181ffd1680e9594e2fc805d89e46a40a2',
    'warnings.json.gz': '2a118d5078423703e512877f8075e1096c5b69272d7efee4193e194789619691',
}


class InterruptedDisks(unittest.TestCase):
    def setUp(self):
        data = (ROOT / 'interrupted-disks.json').read_bytes()
        self.assertEqual(hashlib.sha256(data).hexdigest(), INDEX)
        archive = json.loads(data)
        self.assertEqual(archive['schema'], 'keruba-ext4-interrupted-copies/1')
        launches = (ROOT / 'interrupted.json').read_bytes()
        self.assertEqual(archive['interrupted_sha256'], hashlib.sha256(launches).hexdigest())
        self.runs = json.loads(launches)['runs']
        self.images = archive['images']

    def test_observed_images_match_the_retained_launch_records(self):
        self.assertEqual(set(self.images), {'base', 'g8b-a', 'g9-a', 'g11-a', 'g11-a-repair'})
        starting = self.images['base']['external_sha256']
        self.assertEqual({run['before'] for run in self.runs.values()}, {starting})
        self.assertEqual(len({r['external_sha256'] for r in self.images.values()}), 4)
        for key, image in self.images.items():
            with self.subTest(key=key):
                self.assertEqual(image['size_bytes'], 2 << 30)
                self.assertLess(datetime.fromisoformat(image['read_utc']),
                                datetime.fromisoformat(image['finished_utc']))
                self.assertEqual(image['input_sha256'], starting)
                self.assertEqual(image['external_recheck_sha256'], image['external_sha256'])
                self.assertRegex(image['external_sha256'], r'^[0-9a-f]{64}$')
                if key == 'base':
                    self.assertNotIn('journal_only', image)
                    self.assertFalse(any('needs_recovery' in s for s in image['flags']))
                    continue
                run = self.runs[key.removesuffix('-repair')]
                self.assertEqual(image['launch_sha256'], run['evidence']['launch.json']['sha256'])
                self.assertNotEqual(image['external_sha256'], starting)
                self.assertTrue(any('needs_recovery' in s for s in image['flags']))
                self.assertIn('skipping journal recovery', image['readonly']['output'])
                self.assertEqual(image['journal_only']['command'], 'e2fsck -p -E journal_only')
                self.assertEqual(image['journal_only']['exit'], 0)
                self.assertFalse(any('needs_recovery' in s for s in image['after_flags']))
                self.assertNotEqual(image['external_sha256'], image['after_journal_sha256'])

    def test_journal_recovery_and_separate_repair(self):
        first = self.images['g11-a']
        second = self.images['g11-a-repair']
        for key in ('external_sha256', 'flags', 'readonly', 'after_check', 'after_flags'):
            self.assertEqual(first[key], second[key])
        for check in ('readonly', 'after_check'):
            report = first[check]
            self.assertEqual(report['exit'], 0)
            self.assertEqual(report['output'].count('Fix? no'), 2)
            self.assertIn('Free blocks count wrong (210638, counted=208583)', report['output'])
            self.assertIn('Free inodes count wrong (10907, counted=10889)', report['output'])
        self.assertNotIn('repair', first)
        self.assertEqual(second['repair']['command'], 'e2fsck -fp')
        self.assertEqual(second['repair']['exit'], 1)
        self.assertNotEqual(second['after_repair_sha256'], second['after_journal_sha256'])
        self.assertFalse(any('needs_recovery' in s for s in second['repaired_flags']))
        for check in (self.images['base']['readonly'], self.images['g8b-a']['after_check'],
                      self.images['g9-a']['after_check'], second['verify']):
            self.assertEqual((check['command'], check['exit']), ('e2fsck -fn', 0))
            self.assertEqual(len(check['output'].splitlines()), 7)
            self.assertEqual(re.findall(r'^Pass (\d):', check['output'], re.M), list('12345'))
            self.assertNotRegex(check['output'].lower(), 'warning|wrong|fix\\?|skipping')
        stats = {line.split(':')[0]: int(line.split(':')[1]) for line in second['counts']}
        files = stats['Inode count'] - stats['Free inodes']
        blocks = stats['Block count'] - stats['Free blocks']
        self.assertIn(f'{files}/65536 files', second['verify']['output'])
        self.assertIn(f'{blocks}/524288 blocks', second['verify']['output'])

    def test_host_volume_disappeared_during_three_boots(self):
        raw = (ROOT / 'host-removal.json').read_bytes()
        self.assertEqual(hashlib.sha256(raw).hexdigest(),
                         '990bc90f99a8fd06a5e1de476d24337d2342adc2277abb0dcb49a2e4f90e162b')
        host = json.loads(raw)
        self.assertEqual(host['schema'], 'keruba-external-removal/1')
        self.assertEqual(host['interrupted_sha256'],
                         hashlib.sha256((ROOT / 'interrupted.json').read_bytes()).hexdigest())
        self.assertEqual(host['transport'], 'USB')
        path, volume = host['path_event'], host['volume_event']
        self.assertIn('Disk disappeared at $VOLUME', path['message'])
        self.assertEqual(volume['event'], 'addDisappearedDisk')
        self.assertIs(volume['mounted'], True)
        self.assertIs(volume['apfs_uuid_match'], True)
        start = datetime.fromisoformat(path['time_utc'])
        later = datetime.fromisoformat(volume['time_utc'])
        self.assertLess(start, later)
        self.assertLess((later - start).total_seconds(), 1)
        self.assertEqual(set(host['links']), set(self.runs))
        for key, boot in self.runs.items():
            with self.subTest(key=key):
                files = boot['evidence']
                self.assertEqual(host['links'][key], files['launch.json']['sha256'])
                self.assertLess(datetime.fromisoformat(files['stdin.bin']['mtime_utc']), start)
                self.assertGreater(datetime.fromisoformat(files['serial.bin']['mtime_utc']), later)
        linux = self.runs['g11-a']
        before = datetime.fromisoformat(linux['evidence']['launch.json']['mtime_utc'])
        self.assertAlmostEqual((start - before).total_seconds(), 211.093, places=3)
        self.assertTrue(linux['serial_io_lines'][0].startswith('[  210.391101] I/O error, dev vda'))

    def test_external_launch_records_and_power_down_markers(self):
        raw = gzip.decompress((ROOT / 'external-launches.json.gz').read_bytes())
        self.assertEqual(hashlib.sha256(raw).hexdigest(),
                         'fb660e19fb384b32ebbecad0e98702bec892c30cacb17d5a636b03aec344be3b')
        archive = json.loads(raw)
        self.assertEqual(archive['schema'], 'keruba-external-launches/1')
        first, last = (datetime.fromisoformat(archive[k]) for k in ('start_utc', 'end_utc'))
        self.assertEqual((last - first).total_seconds(), 86400)
        event = json.loads((ROOT / 'host-removal.json').read_bytes())['path_event']
        lost = datetime.fromisoformat(event['time_utc'])
        counts, errors = Counter(), set()
        for rec in archive['runs']:
            start = datetime.fromisoformat(rec['launch_mtime_utc'])
            end = datetime.fromisoformat(rec['last_mtime_utc'])
            self.assertTrue(first <= start < end <= last)
            self.assertEqual(rec['qemu_status'], 0)
            counts[rec['access'], rec['end']] += 1
            self.assertEqual(rec['disk_error'], start < lost < end)
            if rec['disk_error']:
                errors.add((rec['launch_sha256'], rec['serial_sha256'], rec['stderr_sha256']))
            else:
                self.assertEqual(rec['stderr_sha256'], hashlib.sha256(b'').hexdigest())
        self.assertEqual(counts, {('rw', 'linux-power-down'): 281, ('rw', 'keruba-power-down'): 309,
                                  ('rw', 'interrupted'): 3, ('ro', 'linux-power-down'): 22,
                                  ('ro', 'keruba-power-down'): 23, ('ro', 'network-device-missing'): 2})
        self.assertEqual(errors, {
            tuple(boot['evidence'][f]['sha256'] for f in ('launch.json', 'serial.bin', 'qemu-stderr.bin'))
            for boot in self.runs.values()
        })

    def test_workloads_from_the_same_starting_bytes_on_the_internal_disk(self):
        m = runpy.run_path(str(Path(__file__).with_name('mount_repeat.py')))
        tools = ROOT.parents[1]
        rec = runpy.run_path(str(tools / 'threads/record.py'))
        check, work = m['CHECK'], m['WORK']
        pool = runpy.run_path(str(tools / 'threads/pool.py'))
        service = pool['SERVICE']
        kernels = {
            'g11-a': rec['INPUTS']['aarch64']['linux_sha256'],
            'g8b-a': rec['AFFINITY'].inputs['aarch64']['keruba_sha256'],
            'g9-a': '3a59d57666084a3d72e80d7d56992baf6c04f7835d237b943ee19ae515b78d53',
        }

        def read(name):
            raw = gzip.decompress((ROOT / 'internal' / name).read_bytes())
            self.assertEqual(hashlib.sha256(raw).hexdigest(), TRIALS[name])
            return json.loads(raw)

        reference = read('warnings.json.gz')
        fixtures = {name.removesuffix('.json.gz') for name in TRIALS if name != 'warnings.json.gz'}
        self.assertEqual(fixtures, {
            'g11-a', 'g8b-a', 'g9-a', 'g8b-a-retry', 'service-linux', 'service-current',
            'service-linux-offline', 'service-current-offline',
        })
        self.assertEqual(set(p.name for p in (ROOT / 'internal').glob('*.json.gz')), set(TRIALS))
        failed = {case for case in fixtures if read(case + '.json.gz')['outcome'] == 'rejected'}
        self.assertEqual(failed, {'g8b-a', 'service-current'})
        for case in sorted(fixtures):
            with self.subTest(case=case):
                control = case.startswith('service-')
                family = case.removesuffix('-offline')
                service_ref = 'g9-a' if family != case else 'g8b-a'
                key = service_ref if control else case.removesuffix('-retry')
                original = self.runs[key]
                run = read(case + '.json.gz')
                if control:
                    self.assertEqual(run['schema'], 'keruba-ssd-service/1')
                    self.assertEqual((run['reference'], run['run']), (key, case))
                else:
                    self.assertEqual(run['schema'], 'keruba-external-repeat/1')
                    self.assertEqual(run['run'], key)
                self.assertEqual(run['host_storage'], 'internal')
                self.assertEqual(run['original_sha256'], original['evidence']['launch.json']['sha256'])
                self.assertLess(datetime.fromisoformat(run['span']['start']),
                                datetime.fromisoformat(run['span']['stop']))
                expected_kernel = kernels['g11-a'] if family == 'service-linux' else kernels[key]
                if family == 'service-current':
                    build = run['build']
                    self.assertEqual(build['git_commit'], 'b216ca653d723b669ceb95b967569652843e1aa5')
                    expected_kernel = '24f6f45b958cd912eb0a003d1a780b1e4e419de245ebca2a18c41ba341bac89b'
                    self.assertEqual(build['kernel_sha256'], expected_kernel)
                    provenance = runpy.run_path(str(tools.parent / 'scripts/linux_build_provenance.py'))
                    provenance['validate'](build, 'aarch64', expected_kernel)
                self.assertEqual(run['kernel_sha256'], expected_kernel)
                self.assertEqual(run['qemu_sha256'], rec['INPUTS']['aarch64']['qemu_executable_sha256'])
                self.assertEqual(run['qemu_status'], 0)
                self.assertEqual(run['stderr_sha256'], hashlib.sha256(b'').hexdigest())
                cpus = original['cpus']
                system = 'linux' if family == 'service-linux' else original['system']
                argv = check['SYSTEMD_CONSOLE']['command'](
                    '$QEMU', Path('kernel'), Path('disk'), cpus, cloud=True)
                prelude = work['timer_request'](argv) if key != 'g8b-a' else []
                command = m['portable'](list(map(str, argv)))
                self.assertEqual(command, original['argv'])
                self.assertEqual(run['launch'], dict(argv=command, before=original['before']))
                job = pool if key == 'g11-a' else service
                self.assertEqual(run['guest_sha256'], m['sha'](job['GUEST']))
                steps = job['drive'](False) if key == 'g11-a' else job['drive'](5, False)
                standard = check['drive'](True, platform=check['ARM'])
                script = b''.join(d for _, d in standard[:-2] + prelude + steps + standard[-2:])
                self.assertEqual(run['command_sha256'], original['evidence']['stdin.bin']['sha256'])
                self.assertEqual(hashlib.sha256(script).hexdigest(), run['command_sha256'])
                boot = run['record']
                raw = run['serial'].encode()
                if system == 'linux':
                    self.assertEqual([b[1] for b in rec['BANNER'].findall(raw)], [rec['REDACTION']])
                else:
                    self.assertEqual(hashlib.sha256(raw).hexdigest(), boot['serial_sha256'])
                fields = check['check_serial'](raw, system, cpus, True, platform=check['ARM'])
                lines = check['serial_lines'](raw)
                fields.update(system=system, case=system, before=original['before'], cpus=cpus)
                if prelude:
                    fields['masked_timer'] = work['timer_observation'](lines)
                self.assertNotRegex(run['serial'], r'Input/output error|I/O error, dev vda|disk shutdown errno')
                if run['outcome'] == 'rejected':
                    self.assertIs(job, service)
                    fields.update(self.check_rejected_service(service, case, lines))
                else:
                    self.assertEqual(run['outcome'], 'passed')
                    fields['measurements'] = (job['observations'](lines) if key == 'g11-a'
                                              else job['observations'](lines, 5))
                    fields['warning_changes'] = service['warnings'](
                        fields, reference, cpus, guest=job['GUEST'], target=job['TARGET'], raw=raw)
                if system == 'keruba':
                    journal = boot['guest_journal']
                    self.assertRegex(journal['sha256'], r'^[0-9a-f]{64}$')
                    self.assertIs(journal['journal_verified'], True)
                    self.assertEqual(journal['cleanup_unit_messages'], 0)
                    self.assertEqual([line.split(': ', 1)[1] for line in journal['passes']],
                                     [line for line in lines if line.startswith('KERUBA-SERVICE PASS ')])
                    self.assertRegex(journal['stopped'], r'systemd-journald\[\d+\]: Journal stopped$')
                    fields['guest_journal'] = journal
                    self.assertEqual((journal['acl_messages'], journal['sysfs_messages']), (4, 2))
                    times = [float(row[1:row.index(']')]) for row in [*journal['passes'], journal['stopped']]]
                    self.assertEqual(len(times), 6)
                    self.assertTrue(all(a < b for a, b in zip(times, times[1:])))
                self.assertRegex(boot['after'], r'^[0-9a-f]{64}$')
                self.assertNotEqual(boot['after'], original['before'])
                self.assertRegex(boot['e2fsck'], r'^cloudimg-rootfs: \d+/65536 files .* \d+/524288 blocks$')
                fields.update(after=boot['after'], e2fsck=boot['e2fsck'], serial_sha256=boot['serial_sha256'])
                self.assertEqual(fields, boot)

    def check_rejected_service(self, service, case, lines):
        reasons = {
            'g8b-a': (
                "systemd-tmpfiles-clean.service: Failed with result 'signal'.",
                'systemd-tmpfiles-clean.service: Main process exited, code=killed, status=15/TERM',
            ),
            'service-current': (
                'fwupd-refresh.service: Failed to connect stdout to the journal socket, '
                'ignoring: Operation not permitted',
                'fwupd-refresh.service: Main process exited, code=exited, status=237/KEYRING',
            ),
        }
        first, stopped = reasons[case]
        message = 'unit or generator failure: ' + first
        with self.assertRaises(ValueError) as exc:
            service['observations'](lines, 5)
        self.assertEqual(str(exc.exception), message)
        end = lines.index('CLOUD-CHECK END')
        self.assertLess(lines.index('KERUBA-SERVICE system=running'), end)
        self.assertGreater(lines.index(first), end)
        self.assertGreater(lines.index(stopped), end)
        if case == 'service-current':
            result = "fwupd-refresh.service: Failed with result 'exit-code'."
            self.assertGreater(lines.index(result), lines.index(stopped))
            change = 'fwupd-refresh.service: Failed to change GID for user keyring: Operation not permitted'
            setup = 'fwupd-refresh.service: Failed to set up kernel keyring: Operation not permitted'
            self.assertLess(lines.index(first), lines.index(change))
            self.assertLess(lines.index(change), lines.index(setup))
            self.assertLess(lines.index(setup), lines.index(stopped))
        # Keep the successful service observations separate from the
        # strict check of the complete console, which must reject the boot.
        return {'before_shutdown': service['observations'](lines[:end + 1], 5), 'rejection': message}
