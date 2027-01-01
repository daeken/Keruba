# SPDX-License-Identifier: MIT
"""Replay the first failed observations and their matching Linux and Keruba boots."""
from dataclasses import replace
import json
import runpy
import unittest

from compat.threads import record


def checker(suite):
    return runpy.run_path(str(record.HERE.parent / f'thread-{suite.name}/check.py'))


class EnvironmentArchiveTests(unittest.TestCase):
    def test_thread_environments(self):
        suite = record.FENV
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        source = record.HERE.parent / 'thread-fenv/pthread.c'
        self.assertEqual(record.sha(source.read_bytes()),
                         '7928be8c866d5cfb85a8c78f6bb8f11fe5a7ea6c2d90ee67ab830e31866b7287')
        self.assertEqual(record.sha((suite.result / 'fenv.json').read_bytes()),
                         '054190102ce019a9869dbb5d8c0f0384a7da3e898114830eff8f3170aa6311aa')
        check = checker(suite)
        for key, arch, cpus, system in record.profiles():
            with self.subTest(boot=key):
                raw = (suite.result / suite.name / f'{key}.serial.bin').read_bytes()
                check['payload'](raw, ['01'])
                changed = raw.replace(f'K-FENV online={cpus}'.encode(), b'K-FENV online=2')
                with self.assertRaisesRegex(ValueError, 'floating-point CPU count'):
                    record.check_boot(changed, b'', 0, arch, cpus, system, suite=suite,
                                      init_may_run=suite.init_may_run)


class ScopedRustArchiveTests(unittest.TestCase):
    def test_each_boot_matches_the_rust_reference_calculation(self):
        suite = record.RUST
        self.assertEqual(record.review(suite.result, suite=suite), 8)
        check = checker(suite)
        folder = suite.result / suite.name
        for key, *_ in record.profiles():
            with self.subTest(boot=key):
                check['payload']((folder / f'{key}.serial.bin').read_bytes(), ['01'])

    def test_original_source_and_report(self):
        suite = record.RUST
        source = record.HERE.parent / 'thread-rust/guest.rs'
        self.assertEqual(record.sha(source.read_bytes()),
                         'c9ef2c9d1b29c089075ae7004f0098871f2fa26f1ff1778056061d5d578eac03')
        self.assertEqual(record.sha((suite.result / 'rust.json').read_bytes()),
                         '6d9805228e2f6f848a4def1ca0b43d15ffff1c24f4ff25426f0f2b1c870a40e0')


class PairArchiveTests(unittest.TestCase):
    def test_filter_work_windows(self):
        reader = runpy.run_path(str(record.HERE.parent / 'thread-phase/archive.py'))
        folder = reader['RESULT']
        self.assertEqual(record.sha((folder / 'report.json').read_bytes()),
                         'f272ad6e5ab1cf680e1a3da0974e768c0c99d55caee2ab04f92d385d62ddbed0')
        self.check_windows(reader['review'](folder))

    def test_server_filter_work_windows(self):
        reader = runpy.run_path(str(record.HERE.parent / 'thread-phase/archive.py'))
        dataset, folder = reader['SERVER'], reader['SERVER_RESULT']
        self.assertEqual(record.sha((folder / 'report.json').read_bytes()),
                         '582eb117657fdc3435adbdac43b2676ce93645d82834dacdd7ae1a62b794f591')
        self.assertEqual(dataset.revisions, {'server': record.RUST.revision, 'paired': record.RUST.revision})
        for arch, pins in dataset.inputs.items():
            self.assertEqual(pins['server_sha256'], record.RUST.inputs[arch]['keruba_sha256'])
            self.assertNotEqual(pins['paired_sha256'], pins['server_sha256'])
        self.check_windows(dataset.review(folder, reader['check']))

    def check_windows(self, boots):
        self.assertEqual(len(boots), 24)
        for key, boot in boots.items():
            with self.subTest(key=key):
                count = boot['launch']['cpus']
                if boot['smp']:
                    self.assertEqual(boot['smp']['parked'], count - 1)
                if not key.startswith('paired-'):
                    self.assertNotIn('work_overlap_ns', boot)
                elif count == 1:
                    self.assertIsNone(boot['sample'])
                    self.assertEqual(boot['work_overlap_ns'], 0)
                else:
                    self.assertGreater(boot['work_overlap_ns'], 0)
                    self.assertEqual(boot['sample']['cpu'], count - 1)
                    self.assertLessEqual(boot['work_overlap_ns'], boot['sample']['overlap_ns'])

    def test_first_paired_user_entries(self):
        reader = runpy.run_path(str(record.HERE.parent / 'thread-pair/archive.py'))
        folder = reader['RESULT']
        self.assertEqual(record.sha((folder / 'report.json').read_bytes()),
                         '90c7e6ace1c975d82af55da66f24dc5ba67993c831aa2588d230ae90081cc406')
        boots = reader['review'](folder)
        self.assertEqual(len(boots), 24)
        for short in 'ax':
            for count in range(1, 5):
                key = f'paired-{short}{count}'
                with self.subTest(key=key):
                    boot = boots[key]
                    self.assertEqual(boot['smp']['parked'], count - 1)
                    for sample in boot['trace']['cases'].values():
                        if count == 1:
                            self.assertIsNone(sample)
                        else:
                            self.assertGreater(sample['overlap_ns'], 0)


def before_fork_cancellation():
    digests = {
        'aarch64': '0c4490ab7cbb7312aa8f0cd58d3b8a3bbfc5b7ead3b020f907f3bb79adf631af',
        'x86_64': '6a4232c674eaf73f8cf772f1f6b502aff032ef5d80bd47edab20ce96acb36187',
    }
    suite = record.CAPACITY
    return replace(suite, revision='4b8342ebcdab980809f104822598a87214c228f1',
                   inputs={key: dict(pins, keruba_sha256=digests[key]) for key, pins in suite.inputs.items()},
                   result=suite.result / 'before', capture_candidate='before',
                   kernel='copyPin-server-{short}.kernel')


class InitialComparisonTests(unittest.TestCase):
    def test_before_and_after_copy_cancellation(self):
        old = before_fork_cancellation()
        self.assertEqual(record.review(old.result, suite=old), 8)
        for key, _, _, system in record.profiles():
            if system == 'linux':
                data = f'capacity/{key}.serial.bin'
                self.assertEqual((old.result / data).read_bytes(), (record.CAPACITY.result / data).read_bytes())

    def test_before_private_wake_fix(self):
        self.check_failures(record.WAKE, record.ROBUST, {
            '01': (0, 'line=145 result=-1 errno=14 wake(word, FUTEX_WAKE_PRIVATE, 0)'),
            '04': (1, 'line=211 result=-1 errno=14 wake(destination, operation, 1)'),
            '05': (1, 'line=208 result=-1 errno=14 wake(destination, FUTEX_WAKE_BITSET_PRIVATE, 2)'),
        })

    def test_before_timed_wait_fix(self):
        self.check_failures(record.INTERRUPT, record.FAILED, {
            '06': (1, 'line=86 got=11 wanted=4 error'),
            '07': (1, 'line=86 got=11 wanted=4 error'),
        })

    def test_before_timeout_order_fix(self):
        # This build added provenance to the byte-identical 6760b70 images.
        previous = replace(record.INTERRUPT, revision='5bdd9aba093674cd2613e235780b8d2009a702e2')
        self.check_failures(record.ARGUMENTS, previous, {
            '02': (1, 'line=89 result=-1 errno=14 wait(page, VALUE, &bad_nanoseconds)'),
            '03': (1, 'line=107 result=-1 errno=22 wait(unaligned, VALUE + 1, timeout)'),
        })

    def test_before_separate_file_table_ownership(self):
        kernels = {
            'aarch64': 'b99fe180b08aa67b64ce72a51b98e7c5dc9ea53751ea7a9a7d1773ab6254aa20',
            'x86_64': 'ee8024c37fa16ba9c406ead71b1f2886c0847a0bea65398a1fd9b149e2bf39ec',
        }
        old = replace(record.ARGUMENTS, revision='d05b12698b36991c96181a16d750766e1dfe9466',
                      inputs={arch: {'keruba_sha256': sha} for arch, sha in kernels.items()})
        sharing = {case: (0, 'line=51 value=-1 errno=22 child') for case in record.FDSHARE.cases}
        sharing['06'] += ('line=61 value=1 errno=0 WEXITSTATUS(status)',)
        self.check_failures(record.FDSHARE, old, sharing)
        locks = {case: (0, 'line=92 value=-1 errno=22 child') for case in record.LOCKS.cases}
        locks['02'] += ('line=151 value=0 errno=0 poll(&ready, 1, WAIT_SECONDS * 1000)',)
        locks['05'] = (0, 'line=72 value=2 errno=9 lock.l_type')
        self.check_failures(record.LOCKS, old, locks)

    def test_before_waitable_clone3(self):
        old = replace(record.LOCKS, revision='2ed9379ed54b77ce0f84171e11c6b138d827828a', inputs={
            'aarch64': {'keruba_sha256': 'c442a8034da30f995fbd0fc1e5adeb12687efbb7fa928bd81ca79b21af7bbcca'},
            'x86_64': {'keruba_sha256': '31ac03320c844b13fe7c040f2c603ea05d9af49ea2e9988687f5fe8c2aaca728'},
        })
        self.check_failures(record.CLONE3, old, {
            case: (0, 'line=50 value=-1 errno=38 child') for case in ('01', '02', '03', '04', '07', '08')
        })

    def test_before_normal_policy_support(self):
        old = replace(record.POLICY, revision='e7c85ad312f77df755de2da8be3e6cc91127acc8', inputs={
            'aarch64': {'keruba_sha256': 'a6f23de196be1ca1db19f44fa7120946b8c9b4ba785f1002fccae96febd29d56'},
            'x86_64': {'keruba_sha256': '2746b4dba236cadd314fdf400213b5141a44ba20b2d423dc2b3899baacaa3092'},
        })
        self.check_failures(record.POLICY, old, {
            '01': (0, 'line=68 value=1 pthread_getschedparam(thread, &policy, &param)'),
            '02': (0, 'line=204 value=-1 sched_get_priority_min(normal[i])'),
        })

    def test_before_cpu_timers(self):
        first = 'line=110 result=-1 setitimer(run->which, &single, &old)'
        self.check_failures(record.ITIMER, record.POLICY, {
            '01': (0, first),
            '02': (0, first),
            '03': (0, 'line=190 result=-1 setitimer(ITIMER_VIRTUAL, &repeating, NULL)'),
        })

    def test_wake_op_rejects_missing_and_repeated_updates(self):
        suite = record.WAKE_OP
        probe = checker(suite)['payload']
        log = (suite.result / suite.name / 'keruba-a4.serial.bin').read_bytes()
        seen = next(line for line in log.splitlines(keepends=True) if b'04 STEP 02' in line)
        for update in (b'', seen + seen, seen.replace(b'visible', b'reverted')):
            with self.subTest(update=update), self.assertRaises(ValueError):
                probe(log.replace(seen, update), tuple(suite.cases))

    def test_before_wake_op(self):
        self.check_failures(record.WAKE_OP, record.RUST, {
            '01': (0, 'line=98 result=-1 errno=38 wake_op(first, 0, second, 0, FUTEX_PRIVATE_FLAG, encoded)'),
            '02': (0, 'line=184 result=-1 errno=38 wake_op(&first, 1, &second, 1, flags, operation)'),
            '03': (0, 'line=227 result=-1 errno=38 wake_op(target, 1, alias, 1, flags, operation)'),
            '04': (1, 'line=276 result=5 errno=0 atomic_load(&second)'),
        })

    def test_before_typed_calls(self):
        old = replace(record.WAKE_OP, revision='276814fe0cb757c338249b56e1ee759ec5b28de9')
        self.check_failures(record.FUTEX2, old, {
            '01': (0, 'line=206 result=-1 errno=38 wake_typed(&target, 1, PRIVATE_WORD)'),
            '02': (0, 'line=254 result=-1 errno=38 wake_typed(&alias->target, 8, SHARED_WORD)'),
            '03': (0, 'line=287 result=-1 errno=38 requeue_typed(&source, &target, published)'),
            '04': (0, 'line=312 result=-1 errno=38 wait_typed(&word, initial, 1, PRIVATE_WORD, &future, CLOCK_MONOTONIC)'),
            '05': (0, 'line=326 result=-1 errno=38 syscall(SYS_futex_wake, &source, 0UL, 1, PRIVATE_WORD)'),
            '06': (0, 'line=400 result=-1 errno=38 wake_typed(&probe, 1, PRIVATE_WORD)'),
        })

    def test_before_typed_signal_fix(self):
        old = replace(record.FUTEX2, revision='36e8909f25f052f3145876de6860c4ae436429bc', inputs={
            'aarch64': {'keruba_sha256': '602aa14902622f72fc5983874621bfd8651dde36613dda95173d98268c69a416'},
            'x86_64': {'keruba_sha256': 'd07790ba502dbf287fc9c6ac95e9fbe95f316d5679d9ac4a83023bcc67c0b0f7'},
        })
        self.check_failures(record.FUTEX2, old, {
            '06': (0, 'line=391 result=4 errno=0 w.error'),
        }, phase='restart')

    def test_original_typed_signal_expectation_disagreed_with_linux(self):
        # This guest used the old futex timeout rule as its expectation.
        suite = record.FUTEX2
        report = (suite.result / 'expectation.json').read_bytes()
        self.assertEqual(record.sha(report), '6de14b555f1ecdcf38ca6a4e591534efbd11b8515cdc9be119e60c115809a280')
        boots = json.loads(report)['boots']
        self.assertEqual(len(boots), 4)
        self.assertEqual(record.sha((record.HERE.parent / 'thread-futex2/pthread.c').read_bytes()),
                         'e9f79bbcf75cd8103486d3f980a833f8a39f17a348be043c256377635faf6e8b')
        for key, arch, cpus, system in record.profiles():
            if system != 'linux':
                continue
            with self.subTest(boot=key):
                row = boots[key]
                launch = row['launch']
                pins = dict(suite.inputs[arch], disk_sha256=launch['disk_sha256'])
                self.assertNotEqual(pins['disk_sha256'], suite.inputs[arch]['disk_sha256'])
                record.check_launch(launch, arch, cpus, system, suite=replace(suite, inputs={arch: pins}))
                raw = (suite.result / 'expectation' / f'{key}.serial.bin').read_bytes()
                self.assertEqual(record.sha(raw), row['serial_retained_sha256'])
                self.assertEqual(row['stderr_sha256'], record.sha(b''))
                self.assertEqual(row['qemu_status'], 0)
                result = record.BASE['observe'](raw, system, arch, suite.cases)
                self.assertEqual([rc for _, rc, _ in result], [0, 0, 0, 0, 0, 1])
                self.assertEqual([line for line in raw.splitlines() if line.startswith(b'KERUBA-PTHREAD 06 ')], [
                    b'KERUBA-PTHREAD 06 BEGIN futex2-signals',
                    b'KERUBA-PTHREAD 06 STEP 01 an untimed typed wait restarted and rechecked the original word',
                    b'KERUBA-PTHREAD 06 FAIL line=391 result=11 errno=0 w.error',
                ])

    def test_before_arm_permission_classification(self):
        self.check_failures(record.FAULT, record.ITIMER, {
            case: (1, 'line=74 result=1 observed') for case in ('01', '02')
        }, matching_arches=('x86_64',))

    def check_failures(self, current, old, failures, *, matching_arches=(), phase='initial'):
        # The same probe disks ran against the earlier suite's Keruba images.
        inputs = {arch: dict(pins, keruba_sha256=old.inputs[arch]['keruba_sha256'])
                  for arch, pins in current.inputs.items()}
        suite = replace(current, inputs=inputs)
        report = json.loads((suite.result / f'{phase}.json').read_bytes())
        self.assertEqual(report['schema'], f'keruba-pthread-{current.name}-{phase}/1')
        self.assertEqual(report['keruba_revision'], old.revision)
        self.assertEqual(report['cases'], dict(suite.cases))
        boots = report['boots']
        paths = set()
        for key, arch, cpus, system in record.profiles():
            if system != 'keruba':
                continue
            with self.subTest(key=key):
                failures_here = {} if arch in matching_arches else failures
                observations = []
                for case, (name, *steps) in checker(suite)['CASES'].items():
                    prefix = f'KERUBA-PTHREAD {case} '
                    observations.append(f'{prefix}BEGIN {name}')
                    count = failures_here[case][0] if case in failures_here else len(steps)
                    observations.extend(f'{prefix}STEP {i:02d} {step}' for i, step in enumerate(steps[:count], 1))
                    if case in failures_here:
                        observations.extend(f'{prefix}FAIL {line}' for line in failures_here[case][1:])
                    else:
                        observations.append(f'{prefix}PASS {name}')
                expected = [int(case in failures_here) for case in suite.cases]
                row = boots[key]
                record.check_launch(row['launch'], arch, cpus, system, suite=suite)
                self.assertIs(type(row['qemu_status']), int)
                self.assertEqual(row['qemu_status'], 0)
                for kind in ('serial', 'stderr'):
                    path = suite.result / phase / f'{key}.{kind}.bin'
                    paths.add(path)
                    self.assertEqual(record.sha(path.read_bytes()), row[kind + '_sha256'])
                self.assertEqual(row['stderr_sha256'], record.sha(b''))
                raw = (suite.result / phase / f'{key}.serial.bin').read_bytes()
                result = record.BASE['observe'](raw, system, arch, suite.cases)
                self.assertEqual(row['exits'], expected)
                self.assertEqual(result, [(case, rc, rc == 0) for case, rc in
                                          zip(suite.cases, expected, strict=True)])
                lines = raw.splitlines()
                self.assertEqual([line for line in lines if line.startswith(b'KERUBA-PTHREAD ')],
                                 [line.encode() for line in observations])
                self.assertEqual(lines[-1], b'Keruba power down')
                shutdown = lines[lines.index(b'K-THREADS done') + 1:-1]
                counters = record.BASE['ARM']['REF'].check_keruba_shutdown(
                    shutdown, cpus, init_may_run=suite.init_may_run)
                self.assertEqual(counters['parked'], row['parked_workers'])
        self.assertEqual(len(boots), 4)
        self.assertEqual(paths, set((suite.result / phase).iterdir()))

    def test_matching_boots(self):
        for suite, rev in [
            (record.WAKE, '91cf06803725716a61e2082a81124627c53f808b'),
            (record.FAILED, '51754dc60e8e36f0e542c4be591cbb2b1af41aff'),
            (record.INTERRUPT, '6760b70d9b2a201943d061f6450fa99e6fe91e63'),
            (record.ARGUMENTS, '9facf89725547312e1493fd75392fc7574bd6089'),
            (record.FDSHARE, '761deca296a148d2368499f97b9f030b97f9c5b9'),
            (record.LOCKS, '761deca296a148d2368499f97b9f030b97f9c5b9'),
            (record.CLONE3, 'e106a854282b0e958846475707193fb56320ed6c'),
            (record.ATFORK, 'e106a854282b0e958846475707193fb56320ed6c'),
            (record.CAPACITY, 'e849168f56ea87ebb4df5b3f03563fc35910c818'),
            (record.FUTEX2, 'c46d51a8407ad13e8dcf17011c4c30b1554ef459'),
            (record.WAKE_OP, '46aa634ba54e7c51e8b62651421089618e52a316'),
            (record.FAULT, 'af60b419038e2d29429b8b52102c8168fd760747'),
            (record.ITIMER, '3f5626e2749dce42b5b809f371406fa620746836'),
            (record.POLICY, '10aebf8692d440c9e692b5b1f1e2a59b0b092ac9'),
            (record.NICE, 'e849168f56ea87ebb4df5b3f03563fc35910c818'),
        ]:
            with self.subTest(suite=suite.name):
                self.assertEqual(suite.revision, rev)
                self.assertEqual(record.review(suite.result, suite=suite), 8)
                payload = checker(suite)['payload']
                for key, *_ in record.profiles():
                    raw = (suite.result / suite.name / f'{key}.serial.bin').read_bytes()
                    payload(raw, tuple(suite.cases))


if __name__ == '__main__':
    unittest.main()
