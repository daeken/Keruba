# SPDX-License-Identifier: MIT
from copy import deepcopy
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from compat.threads import gate, summary


def digest(label):
    return gate.REC['sha'](label.encode())


def native_row(cases, payload=None):
    boots = {}
    for cpus in gate.CPUS:
        for system in gate.SYSTEMS:
            key = f'{system}-{cpus}'
            boot = boots[key] = {'serial_sha256': digest(key),
                                 'workers_parked': None if system == 'linux' else cpus - 1}
            if system == 'keruba' and cpus == 4:
                boot['smp'] = {'outstanding_at_stop': 1, 'parked': 3, 'migrations': 10, 'overlap_ns': 50,
                               'per_cpu': [{'runs': 10, 'timer': 3}, {'runs': 2, 'timer': 0, 'drained_tid': 1},
                                           {'runs': 0, 'timer': 0}, {'runs': 0, 'timer': 0}]}
    row = {'disk_sha256': digest('native disk'), 'cases': dict(cases), 'boots': boots}
    if payload is not None:
        row['payload_sha256'] = payload
    return row


def service_journal():
    lines = []
    for n in range(1, 6):
        lines += [f'BEGIN start={n}', *(f'STEP start={n} iteration={i}' for i in range(1, 9)),
                  f'RESOURCES start={n} rounds=8 warmup=2 fds=3 limit=32 recovered=8 '
                  'memory=vmrss rss_start_kib=10 rss_end_kib=10 rss_max_kib=12 rss_samples_kib=9,10,12,11,10,10,10,10',
                  f'PASS start={n} rows={n} child=42 signal=SIGUSR1 read=retry journal=wal integrity=ok']
    return lines


def server_workload(name, cpus, handoff, script, prior):
    if name == 'python':
        return {'threads': ['append=42 joined', f'batches=8 workers=32 live=5 tls=ok affinity={cpus}',
                            'timeout=ok remaining=1', 'rusage=ok', 'exit=0']}
    if name == 'cleanup':
        return {'cleanup': ['class=idle', 'start=1 exited=0 result=success', 'start=2 exited=0 result=success',
                            'exit=0', 'system=running']}
    if name == 'wal_exit':
        return {'wal_exit': [*script['RECOVER' if handoff else 'PRODUCE'],
                             'recover=0' if handoff else 'produce=0', 'system=running']}
    if name == 'pool':
        status = ['fresh-boot'] if handoff else ['reload=0', 'start=0']
        journal = script['JOURNAL']
        return {'pool': {'journal_sha256': digest('\n'.join(journal) + '\n'), 'handoff': handoff,
                         'observations': [*status, *journal, 'journal=0', 'read=12 integrity=ok', 'reader=0',
                                          'system=running']}}
    status = ['fresh-boot'] if handoff else ['reload=0', *(f'start={n} exit=0' for n in range(1, 6))]
    output = [*status, *service_journal(), 'journal=0', 'CHECK rows=5 journal=wal integrity=ok',
              'reader=0', 'system=running']
    lines = ['CLOUD-CHECK shared=recorded', *(f'KERUBA-SERVICE {line}' for line in output), 'CLOUD-CHECK END']
    return {'service': script['observations'](lines, 5, prior['service'] if prior else None)}


def make_report(arch):
    pins = gate.REC['INPUTS'][arch]
    inputs = {'arch': arch, 'accel': pins['accel'], 'qemu_sha256': digest('qemu'),
              'kernels': {'linux': pins['linux_sha256'], 'keruba': digest('keruba')}}
    native = {name: native_row(gate.SUITES[name].cases, gate.SUITES[name].payload_sha) for name in summary.V3_SUITES}
    native['musl'] = native_row({key: gate.MUSL['RUN']['CASES'][key][0] for key in gate.MUSL['CASES']})
    server = {}
    pristine = digest('pristine')
    for name, (path, workload) in gate.SERVER.items():
        script = summary.workload_script(path)
        server[name] = {}
        sequence = [('linux', 'linux'), ('keruba', 'keruba')]
        if name in ('pool', 'service', 'wal_exit'):
            sequence += [('linux-to-keruba', 'keruba'), ('keruba-to-linux', 'linux')]
        for cpus in gate.CPUS:
            boots = []
            for i, (case, system) in enumerate(sequence):
                prior = boots[i - 2] if i >= 2 else None
                label = f'{arch}-{name}-{cpus}-{case}'
                rows = summary.server_observations(script['WORK'], arch, system)
                boot = {'case': case, 'system': system, 'cpus': cpus,
                        'before': prior['after'] if prior else pristine, 'after': digest(label),
                        'serial_sha256': digest(f'serial-{label}'), 'observations': rows,
                        'e2fsck': 'cloudimg-rootfs: 50/100 files, 300/500 blocks', 'warnings': []}
                boot.update(server_workload(name, cpus, prior is not None, script, prior))
                if name != 'python':
                    boot['warning_changes'] = {'new': []}
                boots.append(boot)
            server[name][str(cpus)] = {'arch': arch, 'kernels': inputs['kernels'].copy(),
                                       'qemu_sha256': inputs['qemu_sha256'], 'disk_sha256': pristine,
                                       'guest_sha256': gate.digest(script['GUEST']), 'workload': workload,
                                       'cpus': cpus, 'boots': boots}
    return {'schema': 'keruba-thread-gate/3', 'inputs': inputs, 'native': native, 'server': server}


class ArchivedReportTests(unittest.TestCase):
    # Revision, schema and SHA-256 of each Keruba Server kernel.
    KERNELS = (
        ('ca2ee8d', 3, 'x86_64',
         '1c8d4be802292124ef8fa1039f2adb44a02ef4799ef24d0bbb37081d05a2b3e4'),
        ('43a679c', 4, 'x86_64',
         '9406d16f213ff2386df3404871e154d4fca357d71b260e5268bb85823c15c9cb'),
        ('5e3a5b3', 5, 'x86_64',
         '74ad2c7ee0679301c6e022129b7e0fcf1cd4c2dacee8406ad0a508a5e994701b'),
        ('d6b2b82', 6, 'x86_64',
         'd881040062446806f603b38661cd5ef8fac6754382d732bfff121044f443d195'),
        ('4ff867b', 6, 'x86_64',
         'f5f59659694f18a707ba1883ff1a8587304657ce24a058a4cd29153419cdeebd'),
        ('b5a1833', 7, 'x86_64',
         '6699376180bacffa0bafbb2e22013c82b2cf3070ba7b711a56a9837d17d2c28a'),
        ('48db0b5', 8, 'x86_64',
         '6cd0b9ed3ecd4bf7ab6d8e69213944aa2a2c0de69a6c7b1c1958e7380fa3f63a'),
        ('e740d5b', 9, 'aarch64',
         'b9f013e44ab7253b0a2c131c31868a88d4afb5b617e7a5594562140e0f5c121b'),
        ('e740d5b', 9, 'x86_64',
         'd5d47c21469c6fea18fdec39a3d48397bd4c0ce00973545bae017a64f87def03'),
        ('5858c7a', 10, 'x86_64',
         '5fcb0a84e7d59261f65b9b14ce42002b440fd21e1e38e53199f11a5e06773628'),
        ('e025172', 11, 'aarch64',
         '81861cb457192ed2795b9d2253bb02e7009726b5a4052ccd9e2aae433383c4a7'),
        ('e025172', 11, 'x86_64',
         '8a5909c2945615f3a71ad59a3a36d38a837e54738c5a2f77402f2e2e4cabe5d3'),
        ('51754dc', 12, 'aarch64',
         '9d9fd2ce9fa76521b6c2ddd87373d5ca9be711056dada4631cfdfb93c04a7d70'),
        ('51754dc', 12, 'x86_64',
         '670e3acc54fbdf0d150738c16e473dcedd165ab60e1841f57c5227a3c2f81e2f'),
        ('5bdd9ab', 13, 'aarch64',
         'f7192a6d987baa4c5eb1d611cc9eb05007b96c2da54f5a4fd37b602ce3317d9f'),
        ('5bdd9ab', 13, 'x86_64',
         '51dc8dc02cfa5c2e2262699ed42a2ac2f070fda2a890f3d3a0a21acaa1a22ab8'),
        ('9facf89', 14, 'aarch64',
         'e9ba3b879a8be6f9eab2bc8fb6eb03528f99eae96372d0c5cf2cd19beedbc654'),
        ('9facf89', 14, 'x86_64',
         '93ef9803c148a85dcba587f8362a95439407601fb30ee18ab235f1ff17ebc65a'),
        ('4b8342e', 17, 'x86_64',
         '6a4232c674eaf73f8cf772f1f6b502aff032ef5d80bd47edab20ce96acb36187'),
        ('e849168', 18, 'aarch64',
         '234cb2ab979f99b5e973787040ac107134f2c819df329822482e2f1cb3dacb88'),
        ('f57ec50', 18, 'aarch64',
         '9309e51fcf19a92b55f08fe23f2c676be8c503d889416dd690ab266667a96fdc'),
        ('f57ec50', 18, 'x86_64',
         '4fb006459cc4b4a6be38726c0474b03eec56816a4f4a04994591cf308464297f'),
        ('203fcd0', 18, 'aarch64',
         'ed66306068adbb06418c1597b2844e5c6a17a490b874e5a4e6a9fe1a22bf2869'),
        ('203fcd0', 18, 'x86_64',
         'b44f7b6338539dc968b43ae1b5414d9203660dfa007331352aaf98b7e2827c23'),
        ('48ce6e6', 19, 'aarch64',
         '7381e561b2167fdabb68810ece9be5d0bd90e36768cf775285dc31bba71a4040'),
        ('48ce6e6', 19, 'x86_64',
         '506cf0d61170722cc00e9724cfa5059954bc54b2157cc22db3ba3a7d62e8958e'),
        ('4860947', 22, 'aarch64',
         '03328d03423277e0e5575aa46f692930c237e56517d41bcfcdd2763c8e46e8e5'),
        ('4860947', 22, 'x86_64',
         'bdb245ceab37d9f117394e484dd1465f4ab3bbe0bd78ce29a8394e515abe5d9e'),
        ('276814f', 23, 'aarch64',
         'f8c3bb2dc28abdee432813dcc1b4ad1f5f9eb942aa2a375f5e43188c970d96ab'),
        ('276814f', 23, 'x86_64',
         '0a884f09ddcdc740af4e34434e27ecfed9a155e7ee286002c57ee9f5d431c8b9'),
        ('bee1222', 24, 'aarch64',
         'bd97e2598530e4fa439c74eb54e8d391bce222e6469a8c68641aec3b13b54c68'),
        ('bee1222', 24, 'x86_64',
         '3be0dd5e73723bdf206997e386507829b58da3654d623667c64f67359e377c5b'),
        ('b216ca6', 24, 'aarch64',
         '24f6f45b958cd912eb0a003d1a780b1e4e419de245ebca2a18c41ba341bac89b'),
        ('b216ca6', 24, 'x86_64',
         '4d45f9226e6cebf7313470a3e91be6a9778262d67054e6c5f028eb1d259d8039'),
    )

    def test_archived_reports(self):
        results = gate.HERE.parent / 'results'
        expected = set()
        for revision, version, arch, kernel in self.KERNELS:
            with self.subTest(revision=revision, arch=arch):
                path = results / f'thread-gate-{revision}/{arch}.json'
                expected.add(path)
                report = gate.read(path)
                schema = f'keruba-thread-gate/{version}'
                self.assertEqual(report['schema'], schema)
                self.assertEqual(report['inputs']['kernels']['keruba'], kernel)
                _, native, glibc, _ = summary.COVERAGE[schema]
                if version >= 13:
                    self.assertTrue(report['build']['git_commit'].startswith(revision))
                self.assertEqual(summary.validate(report, require_provenance=version >= 13), {
                    'arch': arch, 'native_boots': native, 'server_boots': 32,
                    'glibc_cases': glibc, 'musl_cases': 6,
                })
        self.assertEqual(set(results.glob('thread-gate-???????/*.json')), expected)


class SummaryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.report = make_report('x86_64')

    def test_v3_both_abis(self):
        for report in (self.report, make_report('aarch64')):
            with self.subTest(arch=report['inputs']['arch']):
                self.assertEqual(summary.validate(report), {'arch': report['inputs']['arch'], 'native_boots': 32,
                                                           'server_boots': 32, 'glibc_cases': 48, 'musl_cases': 6})

    def test_newer_reports_require_each_added_suite_and_the_offline_timer_mask(self):
        probes = ('cpu', 'affinity', 'limits', 'release', 'files', 'tid', 'vm', 'robust', 'wake', 'failed', 'interrupt', 'arguments',
                  'fdshare', 'locks', 'clone3', 'atfork', 'capacity', 'nice', 'policy', 'itimer', 'fault', 'fenv', 'wake-op', 'futex2')
        for arch in ('aarch64', 'x86_64'):
            for version, last, boots, glibc in ((7, 'release', 48, 69),
                                                 (8, 'files', 52, 75),
                                                 (9, 'tid', 56, 80),
                                                 (10, 'vm', 60, 86),
                                                 (11, 'robust', 64, 92),
                                                 (12, 'wake', 68, 98),
                                                 (13, 'interrupt', 76, 110),
                                                 (14, 'arguments', 80, 116),
                                                 (15, 'locks', 88, 128),
                                                 (16, 'clone3', 92, 136),
                                                 (17, 'atfork', 96, 141),
                                                 (18, 'capacity', 100, 145),
                                                 (19, 'nice', 104, 146),
                                                 (20, 'policy', 108, 148),
                                                 (21, 'itimer', 112, 151),
                                                 (22, 'fault', 116, 153),
                                                 (23, 'wake-op', 124, 158),
                                                 (24, 'futex2', 128, 164)):
                with self.subTest(arch=arch, version=version):
                    report = make_report(arch)
                    report['schema'] = f'keruba-thread-gate/{version}'
                    index = probes.index(last)
                    for name in probes[:index + 1]:
                        suite = gate.SUITES[name]
                        report['native'][name] = native_row(suite.cases, suite.payload_sha)
                    with self.assertRaisesRegex(ValueError, 'firmware timer'):
                        summary.validate(report)
                    for workload in report['server'].values():
                        for row in workload.values():
                            for boot in row['boots']:
                                boot['masked_timer'] = 'fwupd-refresh.timer'
                    if version >= 12:
                        with self.assertRaisesRegex(ValueError, 'unreviewed Server warnings'):
                            summary.validate(report)
                        for row in report['server']['python'].values():
                            for boot in row['boots']:
                                boot['warning_changes'] = {'new': []}
                        changes = report['server']['python']['4']['boots'][1]['warning_changes']
                        changes['new'] = ['new console warning']
                        with self.assertRaisesRegex(ValueError, 'unreviewed Server warnings'):
                            summary.validate(report)
                        changes['new'] = []
                    self.assertEqual(summary.validate(report), {
                        'arch': arch, 'native_boots': boots, 'server_boots': 32,
                        'glibc_cases': glibc, 'musl_cases': 6,
                    })
                    row = report['native'].pop(last)
                    with self.assertRaises(ValueError):
                        summary.validate(report)
                    previous = gate.SUITES[probes[index - 1]]
                    report['native'][last] = native_row(gate.SUITES[last].cases, previous.payload_sha)
                    with self.assertRaises(ValueError):
                        summary.validate(report)
                    report['native'][last] = row
                    report['schema'] = f'keruba-thread-gate/{version - 1}'
                    with self.assertRaises(ValueError):
                        summary.validate(report)

    def test_current_gate_covers_both_new_thread_probes(self):
        from compat.threads import fixtures
        self.assertEqual(tuple(gate.SUITES), summary.V24_SUITES)
        self.assertEqual(tuple(fixtures.GLIBC), summary.V24_SUITES)
        self.assertIs(gate.SUITES['fenv'], gate.REC['FENV'])
        self.assertIs(gate.SUITES['wake-op'], gate.REC['WAKE_OP'])
        self.assertIs(gate.SUITES['futex2'], gate.REC['FUTEX2'])
        self.assertEqual(sum(len(s.cases) for s in gate.SUITES.values()), 164)

    def test_complete_report_with_build_provenance(self):
        report = make_report('aarch64')
        report['schema'] = 'keruba-thread-gate/12'
        for name in summary.V12_SUITES:
            suite = gate.SUITES[name]
            report['native'][name] = native_row(suite.cases, suite.payload_sha)
        for workloads in report['server'].values():
            for workload in workloads.values():
                for boot in workload['boots']:
                    boot['masked_timer'] = 'fwupd-refresh.timer'
                    boot['warning_changes'] = {'new': []}

        expected = summary.validate(report)
        with self.assertRaisesRegex(ValueError, 'needs build provenance'):
            summary.validate(report, require_provenance=True)
        build = {
            'schema': 'keruba-linux-build/1',
            'git_commit': '1' * 40,
            'git_tree': '2' * 40,
            'target': 'aarch64-unknown-none-softfloat',
            'workspace': 'kernel/linux-net',
            'profile': 'release',
            'features': ['disk', 'large-root', 'server-root'],
            'kernel_sha256': report['inputs']['kernels']['keruba'],
            'toolchain': {'cargo': '1.100.1', 'rustc': '1.100.1', 'rustc_commit': '3' * 40,
                          'host': 'aarch64-apple-darwin', 'llvm': '23.1.5',
                          'rust_lld_sha256': digest('linker'), 'llvm_objcopy_sha256': digest('objcopy')},
        }
        report['build'] = build
        self.assertEqual(summary.validate(report, require_provenance=True), expected)
        for key, value, message in [
            ('target', 'x86_64-unknown-none', 'provenance target'),
            ('kernel_sha256', digest('different image'), 'selected Keruba kernel'),
            ('features', ['trace', *build['features']], 'Server profile'),
            ('git_tree', '2' * 64, 'Git commit or tree'),
            ('toolchain', dict(build['toolchain'], host='/local/file'), 'invalid build provenance host'),
        ]:
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, message):
                summary.validate(dict(report, build=dict(build, **{key: value})))
        with self.assertRaisesRegex(ValueError, 'unexpected build provenance'):
            summary.validate(dict(report, schema='keruba-thread-gate/11'))

    def test_v6_requires_all_limit_cases_and_the_current_payload(self):
        report = deepcopy(self.report)
        report['schema'] = 'keruba-thread-gate/6'
        for name in ('cpu', 'affinity', 'limits'):
            with self.assertRaises(ValueError):
                summary.validate(report)
            suite = gate.SUITES[name]
            report['native'][name] = native_row(suite.cases, suite.payload_sha)
        with self.assertRaisesRegex(ValueError, 'firmware timer'):
            summary.validate(report)
        for workload in report['server'].values():
            for row in workload.values():
                for boot in row['boots']:
                    boot['masked_timer'] = 'fwupd-refresh.timer'
        self.assertEqual(summary.validate(report), {'arch': 'x86_64', 'native_boots': 44,
                                                    'server_boots': 32, 'glibc_cases': 65, 'musl_cases': 6})
        report['schema'] = 'keruba-thread-gate/5'
        with self.assertRaises(ValueError):
            summary.validate(report)
        report['schema'] = 'keruba-thread-gate/6'
        report['native']['limits'] = native_row(suite.cases, gate.SUITES['affinity'].payload_sha)
        with self.assertRaises(ValueError):
            summary.validate(report)

    def test_v5_checks_the_complete_affinity_suite(self):
        report = deepcopy(self.report)
        report['schema'] = 'keruba-thread-gate/5'
        for name in ('cpu', 'affinity'):
            with self.assertRaises(ValueError):
                summary.validate(report)
            suite = gate.SUITES[name]
            report['native'][name] = native_row(suite.cases, suite.payload_sha)
        self.assertEqual(summary.validate(report), {'arch': 'x86_64', 'native_boots': 40,
                                                    'server_boots': 32, 'glibc_cases': 59, 'musl_cases': 6})
        report['schema'] = 'keruba-thread-gate/4'
        with self.assertRaises(ValueError):
            summary.validate(report)
        report['schema'] = 'keruba-thread-gate/5'
        report['native']['affinity']['cases'] = dict(report['native']['affinity']['cases'])
        del report['native']['affinity']['cases']['04']
        with self.assertRaisesRegex(ValueError, 'wrong affinity case names'):
            summary.validate(report)

    def test_v4_requires_registered_cpu_suite(self):
        suites = {name: gate.SUITES[name] for name in summary.V3_SUITES}
        cpu = SimpleNamespace(cases=gate.REC['case_map']('one', 'two', 'three', 'four', 'five'),
                              payload_sha=digest('CPU payload'))
        report = deepcopy(self.report)
        report['schema'] = 'keruba-thread-gate/4'
        report['native']['cpu'] = native_row(cpu.cases, cpu.payload_sha)
        with patch.object(gate, 'SUITES', suites), self.assertRaisesRegex(ValueError, 'unavailable native suite cpu'):
            summary.validate(report)
        with patch.object(gate, 'SUITES', dict(suites, cpu=cpu)):
            self.assertEqual(summary.validate(report), {'arch': 'x86_64', 'native_boots': 36,
                                                        'server_boots': 32, 'glibc_cases': 53, 'musl_cases': 6})
            self.assertEqual(summary.validate(self.report)['native_boots'], 32)

    def test_accepts_zero_pending_with_no_drained_tid(self):
        report = deepcopy(self.report)
        counters = report['native']['musl']['boots']['keruba-4']['smp']
        del counters['per_cpu'][1]['drained_tid']
        counters['outstanding_at_stop'] = 0
        self.assertEqual(summary.validate(report)['native_boots'], 32)

    def test_rejects_corruption(self):
        for path, value, message in (
                (('schema',), 'keruba-thread-gate/2', 'schema'),
                (('server', 'python', '1', 'boots', 0, 'observations', 5), 'journal=off', 'Server boot observations'),
                (('server', 'python', '1', 'boots', 0, 'e2fsck'), 'unknown blocks', 'e2fsck'),
                (('server', 'python', '1', 'boots', 0, 'e2fsck'),
                 'cloudimg-rootfs: 11/10 files, 5/10 blocks', 'totals'),
                (('inputs', 'kernels', 'linux'), digest('unpinned'), 'Linux reference'),
                (('inputs', 'accel'), 'tcg', 'accelerator'),
                (('native', 'musl', 'cases'), {}, 'musl case names'),
                (('native', 'native', 'payload_sha256'), digest('wrong payload'), 'payload digest'),
                (('native', 'procfs', 'boots'), {}, 'procfs boots'),
                (('native', 'exit', 'boots', 'keruba-4', 'smp', 'per_cpu', 1),
                 {'runs': 2, 'timer': 0}, 'outstanding worker count'),
                (('native', 'exit', 'boots', 'keruba-4', 'smp', 'per_cpu', 1, 'drained_tid'), 2, 'drained TID'),
                (('native', 'exit', 'boots', 'keruba-4', 'smp', 'per_cpu', 1, 'timer'), 3, 'CPU counters'),
                (('native', 'exit', 'boots', 'keruba-1', 'workers_parked'), False, 'parked worker count'),
                (('server', 'python', '1', 'guest_sha256'), digest('wrong guest'), 'guest program digest'),
                (('server', 'cleanup', '4', 'qemu_sha256'), digest('wrong emulator'), 'different kernel or QEMU'),
                (('server', 'pool', '1', 'boots', 2, 'before'), digest('wrong disk'), 'disk handoff'),
                (('server', 'pool', '4', 'boots', 3, 'pool', 'handoff'), False, 'journal or handoff'),
                (('server', 'wal_exit', '1', 'boots', 2, 'wal_exit'), [], 'WAL observations'),
                (('server', 'service', '4', 'boots', 0, 'service', 'journal_sha256'), digest('wrong log'),
                 'service summary or journal digest'),
                (('server', 'service', '4', 'boots', 0, 'service', 'readings', 0, 'rss_kib', 7), 9000, 'RSS growth'),
                (('server', 'python', '4', 'boots', 1, 'threads'), ['exit=0'], 'Python thread results')):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, message):
                report = deepcopy(self.report)
                row = report
                for key in path[:-1]:
                    row = row[key]
                row[path[-1]] = value
                summary.validate(report)


if __name__ == '__main__':
    unittest.main()
