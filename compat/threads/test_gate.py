# SPDX-License-Identifier: MIT
from copy import deepcopy
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from compat.threads import gate


class GateTests(unittest.TestCase):
    def setUp(self):
        self.temp = TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.folder = Path(self.temp.name)
        self.suite = gate.SUITES['procfs']
        pins = self.suite.inputs['aarch64']
        self.disk = pins['disk_sha256']
        self.inputs = {'arch': 'aarch64', 'qemu_sha256': pins['qemu_executable_sha256'],
                       'kernels': {key: pins[f'{key}_sha256'] for key in gate.SYSTEMS}}
        self.write('status', 0)

    def write(self, key, value):
        (self.folder / f'{key}.json').write_text(json.dumps(value))

    def glibc(self):
        return gate.glibc_capture(self.folder, self.suite, self.inputs, 4, 'keruba', self.disk)

    def load_glibc(self):
        path = self.suite.result / self.suite.name / 'keruba-a4.serial.bin'
        (self.folder / 'serial.bin').write_bytes(path.read_bytes())
        (self.folder / 'stderr.bin').touch()
        launch = {'arch': 'aarch64', 'cpus': 4, 'system': 'keruba', 'cases': list(self.suite.cases),
                  'argv': gate.REC['command']('aarch64', 4, suite=self.suite),
                  'kernel_sha256': self.inputs['kernels']['keruba'], 'disk_sha256': self.disk,
                  'qemu_sha256': self.inputs['qemu_sha256']}
        self.write('launch', launch)
        return launch

    def test_passing_transcript_cannot_be_used_with_another_launch(self):
        launch = self.load_glibc()
        self.assertEqual(self.glibc()['workers_parked'], 3)
        for key, value in [('kernel_sha256', '1' * 64), ('disk_sha256', '2' * 64), ('cpus', 1),
                           ('qemu_sha256', '3' * 64), ('cases', ['01']), ('system', 'linux')]:
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'launch changed'):
                self.write('launch', dict(launch, **{key: value}))
                self.glibc()

    def test_protected_requeue_requires_both_actors_on_one_cpu(self):
        self.suite = gate.SUITES['wake']
        self.assertEqual(self.suite.name, 'wake-placed')
        pins = self.suite.inputs['aarch64']
        self.inputs['kernels']['keruba'] = pins['keruba_sha256']
        self.inputs['qemu_sha256'] = pins['qemu_executable_sha256']
        self.disk = pins['disk_sha256']
        self.load_glibc()
        path = self.folder / 'serial.bin'
        raw = path.read_bytes()
        self.assertEqual(self.glibc()['workers_parked'], 3)
        marker = b'K-WAKE 05 caller=0 waiter=0'
        for change in [b'', marker + b'\n' + marker, marker.replace(b'waiter=0', b'waiter=1')]:
            path.write_bytes(raw.replace(marker, change))
            with self.subTest(marker=change), self.assertRaisesRegex(ValueError, 'CPU masks'):
                self.glibc()
        path.write_bytes(raw.replace(marker, b'') + marker + b'\n')
        with self.assertRaisesRegex(ValueError, 'outside its case'):
            self.glibc()

    def test_poweroff_may_collect_only_an_identified_init(self):
        self.load_glibc()
        serial = self.folder / 'serial.bin'
        original = serial.read_bytes()
        stop = original.replace(b'outstanding_at_stop=0', b'outstanding_at_stop=1')
        line = next(line for line in stop.splitlines() if line.startswith(b'Keruba SMP cpu=1 '))
        drained = stop.replace(line, line + b' drained_tid=1')
        serial.write_bytes(drained)
        result = self.glibc()
        self.assertEqual(result['smp']['outstanding_at_stop'], 1)
        self.assertEqual(result['smp']['per_cpu'][1]['drained_tid'], 1)
        self.assertEqual(result['workers_parked'], 3)
        # The historical archive still requires a zero sample.
        with self.assertRaisesRegex(ValueError, 'SMP shutdown'):
            gate.REC['check_boot'](drained, b'', 0, 'aarch64', 4, 'keruba', suite=self.suite)
        for changed in (stop, drained.replace(b'drained_tid=1', b'drained_tid=2'),
                        drained.replace(b'at_stop=1', b'at_stop=0'),
                        drained.replace(b'at_stop=1', b'at_stop=2'),
                        drained.replace(line, b'Keruba SMP cpu=1 runs=0 timer=0'),
                        drained.replace(b'parked=3', b'parked=2')):
            with self.subTest(shutdown=changed[-300:]), self.assertRaises(ValueError):
                serial.write_bytes(changed)
                self.glibc()

    def test_shutdown_error_rejects_successful_cases(self):
        self.load_glibc()
        serial = self.folder / 'serial.bin'
        serial.write_bytes(serial.read_bytes().replace(b'Keruba power down',
                                                       b'Keruba disk shutdown errno 5\nKeruba power down'))
        with self.assertRaisesRegex(RuntimeError, 'disk shutdown errno 5'):
            self.glibc()

    def test_musl_also_requires_the_selected_kernel_and_a_complete_shutdown(self):
        musl = gate.MUSL
        boot = musl['Boot']('arm-tcg', 4, 'after', '')
        launch = musl['launch_for'](boot)
        self.write('launch', launch)
        (self.folder / 'qemu-stderr.bin').touch()
        serial = self.folder / 'serial.bin'
        serial.write_bytes((musl['RESULT'] / f'captures/{boot.key}.serial.bin').read_bytes())

        def check():
            return gate.musl_capture(self.folder, self.inputs, 4, 'keruba', launch['sha256']['disk'])

        with self.assertRaisesRegex(ValueError, 'wrong Alpine launch'):
            check()
        self.inputs['kernels']['keruba'] = launch['sha256']['kernel']
        self.assertEqual(check()['workers_parked'], 3)
        serial.write_bytes(serial.read_bytes().replace(b'parked=3', b'parked=1'))
        with self.assertRaisesRegex(ValueError, 'SMP shutdown mismatch'):
            check()

    def test_build_host_pin_rejects_an_older_kernel_even_at_the_same_path(self):
        kernel = self.folder / 'kernel'
        kernel.write_bytes(b'new build')
        args = SimpleNamespace(kernel=kernel, kernel_sha256=gate.digest(kernel), arch='aarch64',
                               linux=self.folder / 'linux', qemu=self.folder / 'qemu')
        args.linux.write_bytes(b'reference')
        args.qemu.write_bytes(b'launcher')
        pins = {'aarch64': {'linux_sha256': gate.digest(args.linux)}}
        with patch.dict(gate.REC, INPUTS=pins):
            self.assertEqual(gate.inputs_for(args)['kernels']['keruba'], args.kernel_sha256)
            kernel.write_bytes(b'old build')
            with self.assertRaisesRegex(ValueError, 'differs from the selected build'):
                gate.inputs_for(args)

    def test_gate_records_build_provenance_and_checks_it_before_boots(self):
        output = self.folder / 'report.json'
        record = self.folder / 'build.json'
        args = ['aarch64', str(self.folder), '--kernel', 'kernel', '--linux', 'linux',
                '--fixtures', 'fixtures', '--cloud-run', 'cloud', '--qemu', 'qemu',
                '--kernel-provenance', str(record), '--report', str(output)]
        inputs = self.inputs
        build = {'kernel_sha256': inputs['kernels']['keruba']}
        self.write('build', build)
        with (patch.object(gate.shutil, 'which', return_value='/qemu'),
              patch.object(gate, 'inputs_for', return_value=inputs),
              patch.object(gate, 'check_build') as check,
              patch.object(gate, 'compare', return_value={}) as compare):
            check.side_effect = ValueError('wrong build')
            with patch('sys.stderr'), self.assertRaises(SystemExit):
                gate.main(args)
            compare.assert_not_called()
            self.assertFalse(output.exists())

            check.side_effect = None
            check.reset_mock()
            gate.main(args)
            self.assertEqual(check.call_count, 2)
            check.assert_called_with(build, 'aarch64', inputs['kernels']['keruba'])
            self.assertEqual(gate.read(output)['build'], build)

    def test_resume_checks_all_parts_before_starting_a_missing_boot(self):
        args = SimpleNamespace(part='all', resume=True)
        with patch.object(gate, 'native') as native, patch.object(gate, 'server') as server:
            server.side_effect = ValueError('old Server boot is incomplete')
            with self.assertRaisesRegex(ValueError, 'incomplete'):
                gate.compare(args, self.inputs)
            native.assert_called_once_with(args, self.inputs, existing_only=True)
            server.assert_called_once_with(args, self.inputs, existing_only=True)

    def test_resume_revalidates_present_boot_and_runs_only_the_missing_one(self):
        fixture = self.folder / 'fixtures'
        fixture.mkdir()
        (fixture / 'procfs.img').write_bytes(b'image')
        existing = self.folder / 'procfs/linux-4'
        existing.mkdir(parents=True)
        missing = self.folder / 'procfs/keruba-4'
        args = SimpleNamespace(part='native', resume=True, review=False, fixtures=fixture, arch='aarch64',
                               out=self.folder, linux='linux', kernel='new', qemu='qemu')
        with (patch.object(gate, 'SUITES', {'procfs': self.suite}),
              patch.object(gate, 'CPUS', (4,)), patch.object(gate, 'run') as run,
              patch.object(gate, 'glibc_capture', return_value={}) as check,
              patch.object(gate, 'digest', return_value=self.disk),
              patch.object(gate, 'musl_capture', return_value={})):
            # Keep the Alpine pair present for both passes.
            (fixture / 'musl.img').touch()
            for system in gate.SYSTEMS:
                (self.folder / f'musl/{system}-4').mkdir(parents=True)
            check.side_effect = ValueError('incomplete native boot')
            with self.assertRaisesRegex(ValueError, 'incomplete'):
                gate.compare(args, self.inputs)
            run.assert_not_called()
            check.side_effect = None
            check.reset_mock()
            result = gate.compare(args, self.inputs)
            self.assertEqual([c.args[0] for c in check.call_args_list], [existing, existing, missing])
            run.assert_called_once()
            self.assertIn(missing, run.call_args.args)
            self.assertEqual(set(result['native']['procfs']['boots']), {'linux-4', 'keruba-4'})

    def test_server_checks_handoffs_for_each_persistent_workload(self):
        cases = [('linux', 'linux', 'base'), ('keruba', 'keruba', 'base'),
                 ('linux-to-keruba', 'keruba', 'linux'), ('keruba-to-linux', 'linux', 'keruba')]
        boots = [{'case': case, 'system': system, 'cpus': 1, 'before': prior, 'after': case}
                 for case, system, prior in cases]
        lengths = {'threads': 2, 'cleanup': 2, 'wal-exit': 4, 'thread-pool': 4, 'service': 4}
        self.assertEqual({key for _, key in gate.SERVER.values()}, set(lengths))
        for workload, count in lengths.items():
            report = dict(self.inputs, disk_sha256='base', workload=workload, cpus=1, boots=boots[:count])
            with self.subTest(workload=workload):
                gate.check_server(report, self.inputs, workload, 1, 'base')
                masked = dict(report, boots=[dict(boot, masked_timer='fwupd-refresh.timer')
                                             for boot in boots[:count]])
                gate.check_server(masked, self.inputs, workload, 1, 'base', mask_fwupd_timer=True)
                with self.assertRaisesRegex(ValueError, 'unexpected firmware timer'):
                    gate.check_server(masked, self.inputs, workload, 1, 'base')
                del masked['boots'][-1]['masked_timer']
                with self.assertRaisesRegex(ValueError, 'wrong firmware timer'):
                    gate.check_server(masked, self.inputs, workload, 1, 'base', mask_fwupd_timer=True)
                with self.assertRaisesRegex(ValueError, 'boot sequence'):
                    gate.check_server(dict(report, boots=boots[:6 - count]), self.inputs, workload, 1, 'base')

    def test_server_rejects_mixed_builds_and_swapped_disk_handoffs(self):
        cases = [('linux', 'linux', 'base'), ('keruba', 'keruba', 'base'),
                 ('linux-to-keruba', 'keruba', 'linux'), ('keruba-to-linux', 'linux', 'keruba')]
        boots = [{'case': case, 'system': system, 'cpus': 4, 'before': prior, 'after': case}
                 for case, system, prior in cases]
        report = dict(self.inputs, disk_sha256='base', workload='thread-pool', cpus=4, boots=boots)

        def check(run):
            gate.check_server(run, self.inputs, 'thread-pool', 4, 'base')

        check(report)
        for key, value in [('arch', 'x86_64'), ('cpus', 1), ('workload', 'threads'), ('disk_sha256', 'other'),
                           ('kernels', dict(self.inputs['kernels'], keruba='other')), ('boots', boots[:2])]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                check(dict(report, **{key: value}))
        for key, value in [('before', 'keruba'), ('after', 'linux'), ('case', 'keruba-to-linux'),
                           ('cpus', 1), ('system', 'linux')]:
            bad = deepcopy(report)
            bad['boots'][2][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                check(bad)


class StopEvidenceTests(unittest.TestCase):
    def test_original_rejection_and_identified_worker_return(self):
        root = gate.HERE.parent / 'results/thread-stop-20261231'
        manifest = gate.read(root / 'manifest.json')
        self.assertEqual(manifest['schema'], 'keruba-thread-stop/1')
        suite = gate.SUITES['process']
        boots = manifest['boots']
        self.assertEqual(set(boots), {'first', 'repeat', 'trace', 'identified-1', 'identified-2', 'identified-3'})
        self.assertEqual(boots['first']['kernel_sha256'], boots['repeat']['kernel_sha256'])
        self.assertEqual(len({boots[f'identified-{i}']['kernel_sha256'] for i in range(1, 4)}), 1)
        for label, boot in boots.items():
            with self.subTest(label=label):
                pins = dict(suite.inputs['aarch64'], keruba_sha256=boot['kernel_sha256'])
                launch = dict(manifest['launch'], kernel_sha256=boot['kernel_sha256'])
                gate.REC['check_launch'](launch, 'aarch64', 4, 'keruba',
                                         suite=gate.replace(suite, inputs={'aarch64': pins}))
                raw = (root / f'{label}.serial.bin').read_bytes()
                self.assertEqual(gate.REC['sha'](raw), boot['serial_sha256'])
                self.assertEqual((boot['status'], boot['stderr_bytes']), (0, 0))

                def review():
                    return gate.REC['check_boot'](raw, b'', 0, 'aarch64', 4, 'keruba',
                                                  suite=suite, init_may_run=True)

                if label == 'first':
                    self.assertEqual(boot['result'], 'rejected')
                    self.assertIn(b'Keruba SMP outstanding_at_stop=1\n', raw)
                    self.assertNotIn(b'drained_tid=', raw)
                    with self.assertRaisesRegex(ValueError, boot['error']):
                        review()
                elif label == 'trace':
                    self.assertEqual(boot['result'], 'diagnostic')
                    self.assertIn(b'TEMP stop cpu=1 returned_pid=1 returned_tid=1 stopping_pid=121\n', raw)
                    with self.assertRaisesRegex(ValueError, 'SMP shutdown'):
                        review()
                else:
                    self.assertEqual(boot['result'], 'accepted')
                    counters = review()
                    self.assertEqual(counters['parked'], 3)
                    self.assertEqual(counters['outstanding_at_stop'], int(label == 'identified-3'))
                    if label == 'identified-3':
                        self.assertEqual(counters['per_cpu'][1]['drained_tid'], 1)


if __name__ == '__main__':
    unittest.main()
