# SPDX-License-Identifier: MIT
import json
from pathlib import Path
import shutil
import tempfile
import unittest

from compat.threads import record


def serial(key):
    return (record.RESULT / 'native' / f'{key}.serial.bin').read_bytes()


class NativeRecordTests(unittest.TestCase):
    def test_replays_every_retained_boot(self):
        self.assertEqual(record.review(record.RESULT), 8)

    def test_redaction_changes_only_linux_build_identity(self):
        public = serial('linux-x4')
        raw = public.replace(record.REDACTION, b'test-user@build-machine')
        self.assertEqual(record.shareable_serial(raw, 'linux'), public)
        self.assertEqual(record.shareable_serial(raw, 'keruba'), raw)
        with self.assertRaisesRegex(ValueError, 'one Linux build identity'):
            record.shareable_serial(public, 'linux')

    def test_exact_case_names_and_payload(self):
        raw = serial('keruba-a1')
        with self.assertRaisesRegex(ValueError, 'case numbers or names'):
            record.check_boot(raw.replace(b'identity-tls', b'different-name'), b'', 0, 'aarch64', 1, 'keruba')
        with self.assertRaisesRegex(ValueError, 'payload changed'):
            record.check_boot(raw.replace(b'STEP 01', b'STEP 02', 1), b'', 0, 'aarch64', 1, 'keruba')

    def test_qemu_exit_stderr_and_disk_errors_are_fatal(self):
        raw = serial('keruba-x1')
        for err, status in ((b'', 1), (b'', False), (b'unexpected QEMU diagnostic', 0)):
            with self.subTest(err=err, status=status), self.assertRaisesRegex(ValueError, 'QEMU exit or stderr'):
                record.check_boot(raw, err, status, 'x86_64', 1, 'keruba')
        failed = raw.replace(b'Keruba power down', b'Keruba disk shutdown errno 5\nKeruba power down')
        with self.assertRaisesRegex(RuntimeError, 'disk shutdown errno 5'):
            record.check_boot(failed, b'', 0, 'x86_64', 1, 'keruba')

    def test_cpu_count_and_smp_completion(self):
        raw = serial('keruba-a4')
        for old, new in ((b'parked=3', b'parked=2'), (b'outstanding_at_stop=0', b'outstanding_at_stop=1')):
            with self.subTest(old=old), self.assertRaisesRegex(ValueError, 'SMP shutdown mismatch'):
                record.check_boot(raw.replace(old, new), b'', 0, 'aarch64', 4, 'keruba')
        linux = serial('linux-x4').replace(b'1 node, 4 CPUs', b'1 node, 2 CPUs')
        with self.assertRaisesRegex(ValueError, 'Linux init or CPU count'):
            record.check_boot(linux, b'', 0, 'x86_64', 4, 'linux')

    def test_normalized_command_uses_paired_inputs_and_hides_paths(self):
        arch, cpus, system = 'x86_64', 4, 'keruba'
        pins = record.INPUTS[arch]
        argv = record.BASE['command'](arch, '/home/test/qemu', '/home/test/kernel', '/home/test/root.img',
                                      cpus, record.CASES, 'kvm')
        launch = {'arch': arch, 'cpus': cpus, 'system': system, 'cases': list(record.CASES), 'argv': argv,
                  'kernel_sha256': pins['keruba_sha256'], 'disk_sha256': pins['disk_sha256'],
                  'qemu_sha256': pins['qemu_launcher_sha256']}
        portable = record.check_launch(launch, arch, cpus, system)
        self.assertEqual(portable['argv'], record.command(arch, cpus))
        self.assertNotIn('/home/test', json.dumps(portable))
        with self.assertRaisesRegex(ValueError, 'launch changed'):
            record.check_launch(dict(launch, disk_sha256='0' * 64), arch, cpus, system)
        with self.assertRaisesRegex(ValueError, 'launch changed'):
            record.check_launch(dict(launch, argv=argv + ['-gdb', 'stdio']), arch, cpus, system)

    def test_replay_detects_retained_byte_changes_outside_payload(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory) / 'baseline'
            shutil.copytree(record.RESULT, fixture)
            path = fixture / 'native/linux-a4.serial.bin'
            raw = path.read_bytes().replace(b'Quota mode: none.', b'Quota mode: test.', 1)
            self.assertNotEqual(raw, path.read_bytes())
            path.write_bytes(raw)
            with self.assertRaisesRegex(ValueError, 'record differs from replay'):
                record.review(fixture)


class ExitRecordTests(unittest.TestCase):
    def test_replays_exit_without_changing_the_native_default(self):
        self.assertEqual(record.review(record.EXIT.result, suite=record.EXIT), 8)
        self.assertEqual(record.review(record.RESULT), 8)

    def test_exit_capture_uses_its_own_inputs_and_source_names(self):
        suite = record.EXIT
        arch, cpus, system = 'x86_64', 4, 'keruba'
        pins = suite.inputs[arch]
        launch = {'arch': arch, 'cpus': cpus, 'system': system, 'cases': list(suite.cases),
                  'argv': record.command(arch, cpus, suite=suite), 'kernel_sha256': pins['keruba_sha256'],
                  'disk_sha256': pins['disk_sha256'], 'qemu_sha256': pins['qemu_launcher_sha256']}
        self.assertEqual(record.check_launch(launch, arch, cpus, system, suite=suite), launch)
        with self.assertRaisesRegex(ValueError, 'launch changed'):
            record.check_launch(launch, arch, cpus, system)
        self.assertEqual(suite.capture_name('keruba-x4'), 'ex0-t4-x4')
        self.assertEqual(suite.capture_name('linux-x4'), 'ex0-linux-x4')

    def test_exit_requires_its_exact_payload(self):
        raw = (record.EXIT.result / 'exit/keruba-a1.serial.bin').read_bytes()
        changed = raw.replace(b'peer received EOWNERDEAD', b'peer received another result', 1)
        self.assertNotEqual(changed, raw)
        with self.assertRaisesRegex(ValueError, 'payload changed'):
            record.check_boot(changed, b'', 0, 'aarch64', 1, 'keruba', suite=record.EXIT)


class SyncRecordTests(unittest.TestCase):
    def test_replays_all_sync_boots(self):
        self.assertEqual(record.review(record.SYNC.result, suite=record.SYNC), 8)
        self.assertEqual(record.SYNC.capture_name('keruba-x4'), 'sync0-gate3-x4')
        self.assertEqual(record.SYNC.capture_name('linux-a1'), 'sync0-linux-a1')

    def test_sync_requires_the_exact_step(self):
        raw = (record.SYNC.result / 'sync/keruba-a1.serial.bin').read_bytes()
        changed = raw.replace(b'each sigwait received its directed', b'each sigwait missed its directed', 1)
        self.assertNotEqual(changed, raw)
        with self.assertRaisesRegex(ValueError, 'payload changed'):
            record.check_boot(changed, b'', 0, 'aarch64', 1, 'keruba', suite=record.SYNC)

    def test_replay_rejects_a_changed_boot_message(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture = Path(directory) / 'baseline'
            shutil.copytree(record.SYNC.result, fixture)
            path = fixture / 'sync/linux-a4.serial.bin'
            raw = path.read_bytes().replace(b'Quota mode: none.', b'Quota mode: test.', 1)
            self.assertNotEqual(raw, path.read_bytes())
            path.write_bytes(raw)
            with self.assertRaisesRegex(ValueError, 'record differs from replay'):
                record.review(fixture, suite=record.SYNC)


class ProcessRecordTests(unittest.TestCase):
    def test_replay_process_and_signal_behaviour(self):
        suite = record.PROCESS
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(suite.capture_name('keruba-a4'), 'proc0-gate3-a4')
        self.assertEqual(suite.capture_name('linux-x1'), 'proc0-linux-x1')

    def test_unchanged_exit_codes_do_not_excuse_the_wrong_thread_count(self):
        raw = (record.PROCESS.result / 'process/keruba-x4.serial.bin').read_bytes()
        changed = raw.replace(b'nine live threads', b'two live threads', 1)
        self.assertNotEqual(raw, changed)
        with self.assertRaisesRegex(ValueError, 'payload changed'):
            record.check_boot(changed, b'', 0, 'x86_64', 4, 'keruba', suite=record.PROCESS)


class RequeueRecordTests(unittest.TestCase):
    def test_replay_shared_and_private_requeues(self):
        suite = record.REQUEUE
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(suite.capture_name('keruba-a4'), 'rq5-mem0-a4')
        self.assertEqual(suite.capture_name('linux-x1'), 'rq5-linux-x1')

    def test_retained_exit_status_does_not_hide_an_altered_deadline_or_seal(self):
        suite = record.REQUEUE
        raw = (suite.result / 'requeue/keruba-a4.serial.bin').read_bytes()
        for old in (b'original deadline', b'last writable alias'):
            with self.subTest(old=old):
                self.assertIn(old, raw)
                with self.assertRaisesRegex(ValueError, 'payload changed'):
                    record.check_boot(raw.replace(old, b'other', 1), b'', 0, 'aarch64', 4, 'keruba', suite=suite)


class ProcRecordTests(unittest.TestCase):
    def test_replay_procfs_and_detached_threads(self):
        suite = record.PROCFS
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(suite.capture_name('keruba-a4'), 'view4-pview4-a4')
        self.assertEqual(suite.capture_name('linux-x1'), 'view4-linux-x1')

    def test_reject_changed_task_listing_or_missing_destructor_even_after_clean_exit(self):
        suite = record.PROCFS
        raw = (suite.result / 'procfs/keruba-a4.serial.bin').read_bytes()
        for old in (b'exact live group', b'each ran its own TLS destructor'):
            with self.subTest(old=old):
                self.assertIn(old, raw)
                with self.assertRaisesRegex(ValueError, 'payload changed'):
                    record.check_boot(raw.replace(old, b'other', 1), b'', 0, 'aarch64', 4, 'keruba', suite=suite)


class IoPriorityRecordTests(unittest.TestCase):
    def test_replay_priority_capture(self):
        suite = record.IOPRIO
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(suite.capture_name('keruba-a4'), 'iopr0-iop0-a4')
        self.assertEqual(suite.capture_name('linux-x1'), 'iopr0-linux-x1')

    def test_reject_wrong_worker_or_group_behavior_even_after_clean_exit(self):
        suite = record.IOPRIO
        raw = (suite.result / 'ioprio/keruba-a4.serial.bin').read_bytes()
        for old in (b'the worker inherited', b'the nice fallback', b"the calling worker's priority"):
            with self.subTest(old=old):
                self.assertIn(old, raw)
                with self.assertRaisesRegex(ValueError, 'payload changed'):
                    record.check_boot(raw.replace(old, b'other', 1), b'', 0, 'aarch64', 4, 'keruba', suite=suite)


class CpuClockRecordTests(unittest.TestCase):
    def test_both_abis_before_and_after_clock_lookup(self):
        suite = record.CPU
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        manifest = json.loads((suite.result / 'initial.json').read_bytes())
        self.assertEqual(manifest['schema'], 'keruba-pthread-cpu-initial/1')
        self.assertEqual(manifest['revision'], '665d0d2ede517f5b257c3d61c4ff2fd144da4075')
        before = manifest['boots']
        expected = [(case, 0, True) if case == '02' else (case, 1, False) for case in suite.cases]
        self.assertEqual(set(before), {key for key, _, _, system in record.profiles() if system == 'keruba'})
        for key, arch, cpus, system in record.profiles():
            if system != 'keruba':
                continue
            row = before[key]
            raw = (suite.result / f'before/{key}.serial.bin').read_bytes()
            self.assertEqual(record.sha(raw), row['serial_sha256'])
            self.assertEqual((row['qemu_status'], row['stderr_bytes']), (0, 0))
            self.assertNotEqual(row['kernel_sha256'], suite.inputs[arch]['keruba_sha256'])
            self.assertEqual(record.BASE['observe'](raw, system, arch, suite.cases), expected)
            self.assertEqual(row['cases'], [dict(id=i, status=s, passed=p) for i, s, p in expected])
            lines = raw.splitlines()
            self.assertEqual(lines[-1], b'Keruba power down')
            record.BASE['ARM']['REF'].check_keruba_shutdown(lines[lines.index(b'K-THREADS done') + 1:-1], cpus)
            with self.assertRaisesRegex(ValueError, 'pthread case failed'):
                record.check_boot(raw, b'', 0, arch, cpus, system, suite=suite)


class ReleaseRecordTests(unittest.TestCase):
    def test_linux_and_keruba_release_captures(self):
        suite = record.RELEASE
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(len(suite.cases), 4)
        self.assertEqual(suite.revision, "da5086cb52a80a57798cf4b4ddc0edc0e4522ca4")
        for short, arch in record.ARCHES.items():
            raw = (suite.result / f'release/keruba-{short}4.serial.bin').read_bytes()
            for case in suite.cases:
                with self.subTest(arch=arch, case=case):
                    step = f'KERUBA-PTHREAD {case} STEP 02 '.encode()
                    self.assertEqual(raw.count(step), 1)
                    changed = raw.replace(step, step + b'premature close ', 1)
                    with self.assertRaisesRegex(ValueError, 'payload changed'):
                        record.check_boot(changed, b'', 0, arch, 4, 'keruba', suite=suite)


class FilesRecordTests(unittest.TestCase):
    def test_private_tables_after_unshare_and_clone(self):
        suite = record.FILES
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(len(suite.cases), 6)
        self.assertEqual(suite.revision, '0fc340791928e34f7ef04017bbf2ca2f177bcff6')
        for short, arch in record.ARCHES.items():
            raw = (suite.result / f'files/keruba-{short}4.serial.bin').read_bytes()
            for case in suite.cases:
                with self.subTest(arch=arch, case=case):
                    step = f'KERUBA-PTHREAD {case} STEP 01 '.encode()
                    self.assertEqual(raw.count(step), 1)
                    changed = raw.replace(step, step + b'unexpected table ', 1)
                    with self.assertRaisesRegex(ValueError, 'payload changed'):
                        record.check_boot(changed, b'', 0, arch, 4, 'keruba', suite=suite)


class VmRecordTests(unittest.TestCase):
    def test_waitable_processes_sharing_a_vm(self):
        suite = record.VM
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(len(suite.cases), 6)
        self.assertEqual(suite.revision, '5858c7a2545a01a5eb9932ec45e2711ca4bb6462')
        for short, arch in record.ARCHES.items():
            raw = (suite.result / f'vm/keruba-{short}4.serial.bin').read_bytes()
            for case in suite.cases:
                with self.subTest(arch=arch, case=case):
                    step = f'KERUBA-PTHREAD {case} STEP 01 '.encode()
                    self.assertEqual(raw.count(step), 1)
                    changed = raw.replace(step, step + b'changed result ', 1)
                    with self.assertRaisesRegex(ValueError, 'payload changed'):
                        record.check_boot(changed, b'', 0, arch, 4, 'keruba', suite=suite)


class RobustRecordTests(unittest.TestCase):
    def test_every_list_observation_is_part_of_the_record(self):
        suite = record.ROBUST
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        self.assertEqual(suite.revision, 'e02517254fb9c3016187d38ab5b93516000ffc58')
        self.assertEqual(len(suite.cases), 6)
        for short, arch in record.ARCHES.items():
            raw = (suite.result / f'robust/keruba-{short}4.serial.bin').read_bytes()
            steps = [line for line in raw.splitlines() if line.startswith(b'KERUBA-PTHREAD ')
                     and b' STEP ' in line]
            self.assertEqual(len(steps), 10)
            for step in steps:
                with self.subTest(arch=arch, step=step):
                    self.assertEqual(raw.count(step), 1)
                    changed = raw.replace(step, step + b' changed', 1)
                    with self.assertRaisesRegex(ValueError, 'payload changed'):
                        record.check_boot(changed, b'', 0, arch, 4, 'keruba', suite=suite)


if __name__ == '__main__':
    unittest.main()
