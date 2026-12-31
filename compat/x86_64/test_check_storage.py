# SPDX-License-Identifier: MIT
"""Bounded, host-only tests of the complete x86 ext4 storage evidence gate."""

from argparse import Namespace
from copy import deepcopy
import io
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import tomllib
import unittest
from unittest.mock import patch

import check_storage as storage

RELEASE = tomllib.loads((storage.ROOT / 'rust-toolchain.toml').read_text())['toolchain']['channel']
PROFILE = {'accel': 'kvm', 'jobs': 2, 'rust_host': 'x86_64-unknown-linux-gnu', 'rust_release': RELEASE}
HOST_TESTS = ('volume', 'writeback', 'writeback', 'writeback', 'checksum', 'resize')
DISK_TESTS = ('orphan', 'checkpoint', 'checkpoint')


def text(root, name, content):
    destination = root / name
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_text(content)
    return destination


def tool(path, version):
    return {'path': str(path), 'version': version, 'sha256': storage.sha(path)}


def tool_records(scratch):
    return {
        **{name: tool(text(scratch, 'tools/' + name, name), f'{name} 1.2.3') for name in
           ('qemu', 'bash', 'cargo', 'e2fsck', 'mke2fs', 'debugfs', 'tune2fs')},
        'rustc': tool(text(scratch, 'tools/rustc', 'rustc'), f'rustc {RELEASE}'),
        'python': tool(Path(sys.executable), 'Python synthetic'),
    }


def rust_fixture(name):
    return (f'test fixture::{name} ... ok\n\n'
            'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 35 filtered out; finished in 0.00s\n')


class EvidenceTests(unittest.TestCase):
    def setUp(self):
        scratch = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.out = scratch / 'evidence'
        self.origin = Path('/original runner/io tests')
        self.build_origin = Path('/original runner/private build')
        self.out.mkdir()
        self.tools = tool_records(scratch)
        self.sources = {'build': 'a' * 64, 'disk': {'input': 'b' * 64}, 'matrix': 'c' * 64}
        self.enterContext(patch.object(storage, 'fingerprints', return_value=self.sources))
        guests = {name: storage.sha(text(self.out, 'guestbin/' + name, name)) for name in ('bzImage', 'busybox')}
        self.enterContext(patch.dict(storage.X86, LINUX_SHA=guests['bzImage'], BUSYBOX_SHA=guests['busybox']))
        kernel = storage.sha(text(self.out, 'kernel.Image', 'one clean build'))
        probes = text(self.out, 'probes/range.elf', 'native range fixture').parent
        probe_digest = storage.GATE['artifact_hash'](probes)
        commands = storage.plan(self.origin, PROFILE, self.tools, probe_digest)
        logs = {'build': str(self.build_origin / storage.KERNEL_ARTIFACT) + '\n'}
        ignored = sorted(set((*HOST_TESTS, *DISK_TESTS)))
        logs['native-tests'] = ('test lib::native ... ok\n'
                              + ''.join(f'test fixture::{name} ... ignored, fixture required\n' for name in ignored)
                              + f'test result: ok. 1 passed; 0 failed; {len(ignored)} ignored; 0 measured; 0 filtered out;\n'
                              + 'test bin::native ... ok\n'
                              + 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;\n')
        logs['fixture-tests'] = (''.join(f'test_{n} (__main__.FixtureTests.test_{n}) ... ok\n' for n in range(7))
                                 + '\nRan 7 tests in 0.031s\n\nOK\n')
        checks = {name: {'argv': argv, 'status': 0,
                         'log_sha256': storage.sha(text(self.out, f'logs/{name}.log', logs.get(name, 'passed\n')))}
                  for name, argv in commands.items()}
        for stem in storage.HOST_FSCK:
            text(self.out, f'host/{stem}.e2fsck.log', 'e2fsck test\n'
                 + ''.join(f'Pass {n}: successful\n' for n in range(1, 6)) + './image: 11/256 files, 7/4096 blocks\n')
        for stem, test in zip(storage.HOST_CARGO, HOST_TESTS, strict=True):
            text(self.out, f'host/{stem}.cargo.log', rust_fixture(test))
        checks['host']['artifacts'] = storage.GATE['artifact_hash'](self.out / 'host')

        nested_tools = {name: info for name, info in storage.compact_tools(self.tools).items()
                        if name in ('qemu', 'python', 'e2fsck', 'rustc')}
        for cpus in storage.CPUS:
            name = f'disk-{cpus}cpu'
            directory = self.out / name
            directory.mkdir()
            nested = {'schema': storage.DISK['SCHEMA'], 'result': 'pass', 'cpus': cpus, 'accel': 'kvm',
                      'native_tools': True, 'probes': probe_digest, 'timeout': storage.GUEST_TIMEOUT,
                      'sources': self.sources['disk'], 'tools': nested_tools,
                      'images': {'kernel.Image': kernel, 'busybox': guests['busybox'], 'linux.Image': guests['bzImage']}}
            storage.DISK['save'](directory, nested)
            self.write_nested_review(cpus, {'boots': storage.BOOT_COUNTS, 'suites': {'journal': cpus}}, checks)
            for path, test in zip(storage.DISK_CARGO, DISK_TESTS, strict=True):
                text(directory, path, rust_fixture(test))
        self.report = {'schema': storage.SCHEMA, 'result': 'pass', 'origin': str(self.origin),
                       'build_origin': str(self.build_origin), 'profile': dict(PROFILE), 'tools': self.tools,
                       'kernel_sha256': kernel, 'guestbin': guests, 'probes': probe_digest,
                       'sources': deepcopy(self.sources), 'compiled_sources': self.sources['build'], 'checks': checks}
        self.reviewed = []

        def review_disk(folder, nested):
            self.assertEqual(folder, self.out / f'disk-{nested["cpus"]}cpu')
            self.reviewed.append(nested['cpus'])
            return {'boots': storage.BOOT_COUNTS, 'suites': {'journal': nested['cpus']}}

        self.enterContext(patch.dict(storage.DISK, review=review_disk))

    def write_nested_review(self, cpus, summary, checks):
        name = f'disk-{cpus}cpu'
        folder = self.out / name
        (folder / 'review.json').write_text(storage.json.dumps(summary))
        checks[name].update(manifest_sha256=storage.sha(folder / 'manifest.json'),
                            review_sha256=storage.sha(folder / 'review.json'))

    def test_review_binds_one_kernel_and_counts_all_four_profiles(self):
        storage.DISK['save'](self.out, self.report)
        summary = storage.review(self.out, self.report)
        self.assertEqual(self.reviewed, [1, 2, 3, 4])
        for cpus in storage.CPUS:
            self.assertEqual(summary['profiles'][str(cpus)]['suites'], {'journal': cpus})
        self.assertEqual(summary['totals'], {'clean': 760, 'recovery_required': 16, 'keruba': 400, 'linux': 376})
        self.assertEqual(summary['host'], {'native_tests': {'passed': 2, 'ignored': 6}, 'fixture_tests': 7,
                                          'clean_host_filesystems': 5})
        self.assertEqual(summary['profiles']['3']['fixture_passes']['fixture::checkpoint'], 2)
        self.assertEqual(summary['profiles']['4']['fixture_passes']['fixture::writeback'], 3)
        self.assertEqual(summary['manifest_sha256'], storage.sha(self.out / 'manifest.json'))
        self.assertNotIn(str(self.origin), str(summary))

    def test_changed_source_command_or_nonzero_status_never_passes(self):
        cases = (
            (lambda m: m.update(compiled_sources='0' * 64), 'build sources changed'),
            (lambda m: m['checks']['disk-2cpu']['argv'].append('--anything'), 'disk-2cpu execution changed'),
            (lambda m: m['checks']['host'].update(status=1), 'host execution changed'),
            (lambda m: m['checks'].pop('disk-4cpu'), 'storage check set changed'),
        )
        for mutate, reason in cases:
            candidate = deepcopy(self.report)
            mutate(candidate)
            with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                storage.review(self.out, candidate)

    def test_rehashed_nested_manifest_cannot_switch_the_kernel_or_cpu_count(self):
        folder = self.out / 'disk-3cpu'
        original = (folder / 'manifest.json').read_text()
        for key, value in (('cpus', 4), ('images', {}), ('accel', 'tcg')):
            changed = storage.json.loads(original)
            changed[key] = value
            storage.DISK['save'](folder, changed)
            candidate = deepcopy(self.report)
            candidate['checks']['disk-3cpu']['manifest_sha256'] = storage.sha(folder / 'manifest.json')
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'disk-3cpu inputs or CPU profile changed'):
                storage.review(self.out, candidate)

    def test_changed_fsck_and_unmatched_fixture_coverage_never_pass(self):
        folder = self.out / 'host'
        fsck = folder / 'volume-classic.e2fsck.log'
        original = fsck.read_text()
        fsck.write_text(original.replace('./image:', '/tmp/image:'))
        candidate = deepcopy(self.report)
        candidate['checks']['host']['artifacts'] = storage.GATE['artifact_hash'](folder)
        with self.assertRaisesRegex(ValueError, 'clean five-pass e2fsck'):
            storage.review(self.out, candidate)
        fsck.write_text(original)
        log = self.out / 'disk-4cpu' / storage.DISK_CARGO[0]
        log.write_text(rust_fixture('unrelated_test'))
        with self.assertRaisesRegex(ValueError, 'do not match the ignored tests'):
            storage.review(self.out, self.report)


class RunnerTests(unittest.TestCase):
    def source_tree(self, root):
        for path in (*storage.BUILD_FILES, '.cargo/config.toml', 'crates/a/src/lib.rs', 'kernel/src/main.rs',
                     'kernel/target/would-be-reused', 'crates/a/.git/hidden'):
            text(root, path, 'source: ' + path)

    def test_private_build_tree_has_no_cached_or_git_files(self):
        with TemporaryDirectory() as temporary:
            source, stage = Path(temporary) / 'repo', Path(temporary) / 'stage'
            self.source_tree(source)
            paths = storage.build_inputs(source)
            storage.stage_build(source, stage, paths)
            self.assertEqual(storage.build_inputs(stage), paths)
            self.assertFalse((stage / 'kernel/target').exists())
            self.assertFalse((stage / 'crates/a/.git').exists())
            (source / 'kernel/src/main.rs').write_text('changed after inventory')
            with self.assertRaisesRegex(ValueError, 'private build sources differ'):
                storage.stage_build(source, stage, paths)

    def test_one_private_build_and_failed_profile_cannot_publish_review(self):
        with TemporaryDirectory() as temporary:
            scratch = Path(temporary).resolve()
            root = scratch / 'workspace'
            self.source_tree(root)
            guests = scratch / 'guestbin'
            linux = text(guests, 'bzImage', 'Linux')
            busybox = text(guests, 'busybox', 'BusyBox')
            args = Namespace(qemu='qemu', accel='kvm', guestbin=guests, probes=None, jobs=2)
            tools = tool_records(scratch)
            calls = []

            def capture(name, argv, cwd, out, env):
                calls.append(name)
                self.assertEqual(env['KERUBA_X86_TEST'], '1')
                if name == 'build':
                    self.assertNotEqual(cwd, root)
                    self.assertFalse((cwd / 'kernel/target').exists())
                    text(cwd, storage.KERNEL_ARTIFACT, 'built kernel')
                if name.startswith('disk-'):
                    self.assertEqual(argv[argv.index('--kernel') + 1], str(out / 'kernel.Image'))
                    self.assertEqual(argv[argv.index('--out') + 1], str(out / name))
                return {'argv': argv, 'status': int(name == 'disk-2cpu'), 'log_sha256': 'a' * 64}

            with (patch.object(storage, 'ROOT', root), patch.object(storage.sys, 'platform', 'linux'),
                  patch.object(storage.platform, 'machine', return_value='x86_64'),
                  patch.object(storage, 'prepare_tools', return_value=(tools, RELEASE, PROFILE['rust_host'])),
                  patch.object(storage, 'fingerprints', side_effect=lambda recorded: {'build': storage.GATE['mapping_hash'](recorded)}),
                  patch.object(storage, 'capture', side_effect=capture), patch.object(storage, 'review') as review,
                  patch.dict(storage.X86, LINUX_SHA=storage.sha(linux), BUSYBOX_SHA=storage.sha(busybox)),
                  patch('sys.stdout', new_callable=io.StringIO)):
                out = scratch / 'result'
                with self.assertRaisesRegex(ValueError, 'disk profiles failed'):
                    storage.run(out, args)
            self.assertEqual(calls.count('build'), 1)
            self.assertEqual(set(calls), {'build', 'native-tests', 'fixture-tests', 'host',
                                          *(f'disk-{cpus}cpu' for cpus in storage.CPUS)})
            self.assertEqual(storage.REVIEW['load'](out / 'manifest.json')['result'], 'failed')
            self.assertFalse((out / 'review.json').exists())
            review.assert_not_called()


if __name__ == '__main__':
    unittest.main()
