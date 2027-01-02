# SPDX-License-Identifier: MIT
"""Offline acceptance and rejection tests. No VM, guest program or network needed."""
from copy import deepcopy
import json
from pathlib import Path
import re
import shutil
import sys
from tempfile import TemporaryDirectory
from threading import Barrier
from types import SimpleNamespace
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import cycle
import fixture
import linked
import native
import prove
import review
import run
from verification import linked_checks

SAVED = HERE.parent / 'results/bootstrap-20270101'
ARM = SAVED / 'arm-first'
FIRST = json.loads((ARM / 'record.json').read_text())


def check_arm(stage, text):
    review.check_serial(text, stage, FIRST['revision'], FIRST['tree'], FIRST['sha256'],
                        'none', 'aarch64')


class TranscriptTests(unittest.TestCase):
    def test_original_arm_commands_and_disks(self):
        for stage in review.STAGES:
            with self.subTest(stage=stage):
                check_arm(stage, (ARM / f'{stage}.serial.txt').read_text())
                self.assertTrue(run.clean_fs((ARM / f'{stage}.e2fsck.txt').read_text()))
                row = FIRST['stages'][stage]
                self.assertEqual(row['launch']['argv'], run.machine(
                    'qemu-system-aarch64', '/boot/kernel', Path('/root.img'),
                    stage != 'boot', 'aarch64', 'hvf'))

    def test_reviewing_saved_arm_boot_does_not_require_host_ffi(self):
        # Reconstruct the command inside a guest with no usable Python ctypes.
        with patch.dict(sys.modules, {'_ctypes': None, 'ctypes': None}):
            argv = run.machine('qemu-system-aarch64', '/boot/kernel', Path('/root.img'),
                               False, 'aarch64', 'hvf')
        self.assertEqual(argv, FIRST['stages']['boot']['launch']['argv'])

    def test_build_requires_the_revision_toolchain_release_and_clean_exit(self):
        text = (ARM / 'first.serial.txt').read_text()
        for before, after in (
            (FIRST['revision'], '0' * 40), (FIRST['tree'], '1' * 40), (FIRST['sha256'], '2' * 64),
            ('rustc 1.100.1', 'rustc 1.100.0'), ('git version ', 'no Git '),
            ('== fresh checkout ==', ''), ('Compiling keruba-network', 'Fresh keruba-network'),
            ('[optimized]', ''), ('aarch64-unknown-linux-gnu', 'x86_64-unknown-linux-gnu'),
            ('Guest status 0', 'Guest status 1'), ('Keruba power down', ''),
            ('builder# bash /opt/build.sh', 'builder# true'),
        ):
            with self.subTest(before=before):
                self.assertIn(before, text)
                with self.assertRaises(ValueError):
                    check_arm('first', text.replace(before, after, 1))

    def test_every_package_must_compile_once_between_checkout_and_copy(self):
        text = (ARM / 'first.serial.txt').read_text()
        crate = '   Compiling smoltcp v0.14.0\n'
        platform = '   Compiling arch-aarch64 v0.1.0 (/work/Keruba/kernel/linux-net/arch-aarch64)\n'
        variants = (text.replace(crate, ''), text.replace(crate, crate * 2),
                    text.replace(crate, crate.replace('0.14.0', '0.14.1')),
                    text.replace(platform, ''),
                    text.replace(crate, '').replace('== fresh checkout ==', crate + '== fresh checkout =='))
        for i, bad in enumerate(variants):
            with self.subTest(variant=i), self.assertRaises(ValueError):
                check_arm('first', bad)
        alternative = text.replace(crate, '').replace(platform, platform + crate)
        check_arm('first', alternative)

    def test_versions_must_come_from_the_corresponding_commands(self):
        text = (ARM / 'boot.serial.txt').read_text()
        git = 'git version 2.53.0\n'
        rust = 'rustc 1.100.1 (20ddd0171 2026-11-25)\n'
        for bad in (text.replace('Linux version 6.12.121-keruba', 'Linux version 6.12.121'),
                    text.replace(git, '').replace(rust, git + rust),
                    text.replace(rust, '').replace(git, git + rust)):
            with self.assertRaises(ValueError):
                check_arm('boot', bad)

    def test_the_echoed_source_line_does_not_count_as_running_rust(self):
        text = (ARM / 'boot.serial.txt').read_text()
        with self.assertRaisesRegex(ValueError, 'compiled program'):
            check_arm('boot', text.replace('Hello from Rust on aarch64!\n', ''))

    def test_each_command_must_own_its_status_and_output(self):
        text = (ARM / 'boot.serial.txt').read_text()
        hello = 'Hello from Rust on aarch64!\n'
        relocated = text.replace(hello, '').replace('builder# cat /proc/version',
                                                    hello + 'builder# cat /proc/version')
        with self.assertRaises(ValueError):
            check_arm('boot', relocated)
        status = 'Guest status 0\n'
        relocated = text.replace(status, '', 1).replace(status, status * 2, 1)
        self.assertEqual(text.count(status), relocated.count(status))
        with self.assertRaisesRegex(ValueError, 'command status'):
            check_arm('boot', relocated)

    def test_fsck_needs_all_five_passes_without_repairs(self):
        text = (ARM / 'boot.e2fsck.txt').read_text()
        self.assertFalse(run.clean_fs(text.replace('Pass 3:', 'Pass 2:')))
        self.assertFalse(run.clean_fs(text + 'filesystem was modified\n'))

    def test_egress_is_explicit_on_every_machine(self):
        for arch, modes in run.ACCELS.items():
            for accel in modes:
                with self.subTest(arch=arch, accel=accel):
                    args = ['qemu-system-' + arch, '/boot/kernel', Path('/root.img')]
                    offline = run.machine(*args, False, arch, accel)
                    online = run.machine(*args, True, arch, accel)
                    slot = offline.index('-netdev') + 1
                    self.assertEqual(offline[slot], 'user,id=net0,restrict=on,ipv6=off')
                    self.assertEqual(online[slot], 'user,id=net0,ipv6=off')
                    offline[slot] = online[slot]
                    self.assertEqual(online, offline)
                    self.assertEqual(online[online.index('-m') + 1], '3072M')
                    self.assertEqual(online[online.index('-accel') + 1], accel)

    def test_no_multiline_or_empty_commands(self):
        for command in ('', 'one\ntwo', 'one\rtwo'):
            with self.assertRaises(ValueError):
                run.dialogue([command])


class ProofTests(unittest.TestCase):
    def setUp(self):
        names = list(prove.cases(False))
        self.assertTrue(set(names).issubset(prove.cases(True)))
        self.assertIn('arm-bootstrap', names)
        self.assertIn('x86-banks/bootstrap', names)
        pin = json.loads(fixture.PIN.read_text())['verus']
        rows = [f"Verus {pin['release']} {pin['commit']}", 'Z3 version 4.16.0 - 64 bit']
        for i, name in enumerate(names, start=1):
            rows += [f'Verus check {i}/{len(names)} {name}',
                     'verification results:: 3 verified, 0 errors', f'Verus passed {name} 1.00s']
        self.rows = rows + [f'Verus complete {len(names)} checks']
        self.expected = dict.fromkeys(names, 3)

    def test_every_expected_proof_is_required_in_order(self):
        text = '\n'.join(self.rows)
        self.assertEqual(review.proof_results(text, 'memory'), self.expected)
        for mode in ('all', 'none', 'typo'):
            with self.assertRaises(ValueError):
                review.proof_results(text, mode)
        for index in range(len(self.rows)):
            with self.subTest(missing=index), self.assertRaises(ValueError):
                review.proof_results('\n'.join(self.rows[:index] + self.rows[index + 1:]), 'memory')
        for replacement in ('0 verified, 0 errors', '3 verified, 1 errors'):
            with self.assertRaises(ValueError):
                review.proof_results(text.replace('3 verified, 0 errors', replacement, 1), 'memory')
        swapped = self.rows[:2] + self.rows[5:8] + self.rows[2:5] + self.rows[8:]
        with self.assertRaises(ValueError):
            review.proof_results('\n'.join(swapped), 'memory')

    def test_old_runs_have_a_fixed_schedule_and_new_runs_require_the_batch_proof(self):
        text = (SAVED / 'linux-verus.txt').read_text()
        for sha in ('4f701da821f7d87465d166659cbff473e9bace20',
                    '3f38da8568300604958ed229bc2b85a72cde12af',
                    'd2cdfb4666c9959d694da84851c71a313d7e9980'):
            self.assertEqual(len(review.proof_results(text, 'all', sha)), 51)
            self.assertNotIn('datagram-batch', linked.available(sha))
        for sha in (None, '1' * 40, 'd2cdfb4'):
            self.assertIn('pi-donation', linked.available(sha))
            self.assertIn('datagram-batch', linked.available(sha))
            self.assertIn('datagram-batch', prove.cases(True, revision=sha))
            with self.assertRaisesRegex(ValueError, 'verifier messages'):
                review.proof_results(text, 'all', sha)

    def test_xavier_profiles_follow_the_linked_runner_order(self):
        current = prove.cases(True)
        expected = {
            'elf-load': [(), ('keruba_xavier',)],
            'heap': [(), ('keruba_xavier',)],
            'pi-donation': [(), ('server_root',)],
            'handoff': [(), ('keruba_xavier',)],
            'selection': [(), ('server_root',), ('keruba_xavier',), ('keruba_xavier', 'xavier_root')],
        }
        verified = {key: count for count, key in enumerate(current, start=1)}
        source = {'commit': '1' * 40, 'runs': {'boot': {'verified': verified}}}
        for name, configs in expected.items():
            with self.subTest(suite=name):
                cases = {key: value for key, value in current.items() if key.split('/')[0] == name}
                self.assertEqual(list(cases.values()), [(f'verification/{name}/proof.rs', cfg) for cfg in configs])
                counts = [verified[key] for key in cases]
                linked.check_counts(name, {'verified_per_run': counts}, source)
                with self.assertRaisesRegex(ValueError, 'proofs differ'):
                    linked.check_counts(name, {'verified_per_run': counts[:-1]}, source)

    def test_recorded_cold_schedule_retains_52_positive_cases(self):
        cold = SAVED / 'cold'
        record = json.loads((cold / 'x86_64/cycle/record.json').read_text())
        revision = record['commit']
        text = (cold / 'linux-verus.txt').read_text()
        self.assertEqual(review.proof_results(text, 'all', revision), record['runs']['boot']['verified'])
        self.assertNotIn('pi-donation', linked.available(revision))
        self.assertEqual(len(prove.cases(True, revision=revision)), 52)

    def test_tool_and_result_guards(self):
        ok = 'verification results:: 1 verified, 0 errors\n'
        self.assertEqual(prove.tally(ok), 1)
        for log in ('', ok + ok, ok.replace('1 verified', '0 verified'), ok.replace('0 errors', '1 errors')):
            with self.assertRaises(ValueError):
                prove.tally(log)
        tools = json.loads((ARM / 'tools.json').read_text())
        with self.assertRaisesRegex(ValueError, 'verifier pin'):
            review.check_tools(tools, 'aarch64', 'all')


class ColdTests(unittest.TestCase):
    def test_registry_has_no_config_or_packages(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp)
            fixture.install_registry(path, None, review.LOCK)
            self.assertEqual(list((path / 'opt/cargo').iterdir()), [])

    def test_cached_records_cannot_be_presented_as_cold(self):
        folder = SAVED / 'x86_64/cycle'
        record = json.loads((folder / 'record.json').read_text())
        with self.assertRaisesRegex(ValueError, 'dependency mode'):
            review.review(folder, record['commit'], record['tree'], expected_cold=True)
        tools = json.loads((folder / 'tools.json').read_text())
        tools['cold'] = True
        with self.assertRaisesRegex(ValueError, 'DNS mode'):
            review.check_tools(tools, 'x86_64', 'all')
        tools['github'] = None
        with self.assertRaisesRegex(ValueError, 'preloaded'):
            review.check_tools(tools, 'x86_64', 'all')

    def test_fetch_requires_every_download_and_locked_checksum(self):
        packages = list(fixture.registry_sources(review.LOCK))
        downloads = [f'  Downloaded {name} v{version}' for name, version, _ in packages]
        hashes = [f'{sha}  {review.CACHE}{name}' for name, sha in review.archives().items()]
        review.check_downloads(downloads[::-1] + hashes)
        for changed in (downloads + hashes[1:], downloads[1:] + hashes,
                        downloads + hashes + hashes[:1], downloads + downloads[:1] + hashes,
                        downloads + [hashes[0].replace('/opt/', '/other/')] + hashes[1:],
                        downloads + ['0' * 64 + hashes[0][64:]] + hashes[1:]):
            with self.assertRaises(ValueError):
                review.check_downloads(changed)

    def test_network_mode_must_be_explicit_and_only_applies_to_builds(self):
        for stage in review.STAGES:
            plain = review.commands(stage, FIRST['revision'], 'all')
            cold = review.commands(stage, FIRST['revision'], 'all', cold=True)
            if stage == 'boot':
                self.assertEqual(cold, plain)
            else:
                self.assertEqual(cold, [plain[0] + ' --cold ' + fixture.digest(review.LOCK)])
                self.assertLess(len(cold[0]) + len(run.PROMPT), 160)


class Inputs(unittest.TestCase):
    def test_private_disk_copy_never_replaces_an_input_or_existing_file(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            source = folder / 'source disk'
            output = folder / 'copy'
            source.write_bytes(b'initial data')
            source.chmod(0o400)
            run.copy_disk(source, output)
            self.assertEqual(output.read_bytes(), source.read_bytes())
            self.assertEqual(output.stat().st_mode & 0o777, 0o600)
            output.write_bytes(b'later writes')
            self.assertEqual(source.read_bytes(), b'initial data')
            for target in (source, output):
                with self.assertRaises(FileExistsError):
                    run.copy_disk(source, target)
            output.unlink()
            output.symlink_to('missing')
            with self.assertRaises(FileExistsError):
                run.copy_disk(source, output)
            self.assertFalse((folder / 'missing').exists())

    def test_cargo_copies_only_the_selected_archives_and_checksums(self):
        with TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = base / 'registry'
            name = Path('cache') / fixture.INDEX / 'abc-1.0.0.crate'
            info = Path('index') / fixture.INDEX
            for file in (name, info / 'config.json', info / '.cache/3/a/abc', Path('unused')):
                (source / file).parent.mkdir(parents=True, exist_ok=True)
                (source / file).write_text('test input')
            lock = base / 'Cargo.lock'
            lock.write_text('[[package]]\nname="abc"\nversion="1.0.0"\n'
                            'source="registry+https://github.com/rust-lang/crates.io-index"\n'
                            f'checksum="{fixture.digest(source / name)}"\n')
            dest = base / 'root'
            fixture.install_registry(dest, source, lock)
            self.assertTrue((dest / 'opt/cargo/registry' / name).exists())
            self.assertFalse((dest / 'opt/cargo/registry/unused').exists())
            (source / name).write_text('changed')
            with self.assertRaisesRegex(ValueError, 'checksum'):
                fixture.install_registry(base / 'other', source, lock)

    def test_image_format_follows_architecture(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / 'kernel'
            header = bytearray(64)
            header[:6] = b'\x7fELF\x02\x01'
            header[16:20] = b'\x02\x00\x3e\x00'
            header[24:32] = (0x100000).to_bytes(8, 'little')
            path.write_bytes(header)
            cycle.check_image(path, 'x86_64')
            with self.assertRaises(ValueError):
                cycle.check_image(path, 'aarch64')
            path.write_bytes(header[:18])
            with self.assertRaises(ValueError):
                cycle.check_image(path, 'x86_64')

class CycleTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name) / 'copy'
        shutil.copytree(SAVED / 'x86_64/cycle', self.folder)
        self.path = self.folder / 'record.json'
        self.original = json.loads(self.path.read_text())

    def check(self, record):
        self.path.write_text(json.dumps(record))
        return review.review(self.folder, self.original['commit'], self.original['tree'],
                             self.original['kernel'], expected_arch='x86_64', expected_proofs='all')

    def test_rejects_broken_build_or_boot_chain(self):
        for stage, key in (
            ('linux', 'target'), ('first', 'input'), ('first', 'disk_before'),
            ('second', 'output'), ('second', 'disk_after'), ('boot', 'disk_before'),
            ('boot', 'input'), ('boot', 'serial'), ('boot', 'e2fsck'),
        ):
            record = deepcopy(self.original)
            record['runs'][stage][key] = '0' * 64
            with self.subTest(stage=stage, key=key), self.assertRaises(ValueError):
                self.check(record)

    def test_each_build_and_sample_program_write_the_guest_disk(self):
        for stage in review.STAGES:
            record = deepcopy(self.original)
            data = record['runs'][stage]
            data['disk_after'] = data['disk_before']
            with self.subTest(stage=stage), self.assertRaisesRegex(ValueError, 'unchanged disk'):
                self.check(record)

    def test_rejects_an_online_final_boot_or_missing_proof(self):
        record = deepcopy(self.original)
        boot = record['runs']['boot']
        argv = boot['launch']['argv']
        argv[argv.index('-netdev') + 1] = 'user,id=net0,ipv6=off'
        with self.assertRaisesRegex(ValueError, 'unexpected boot machine'):
            self.check(record)
        record = deepcopy(self.original)
        record['runs']['boot']['verified'].pop('range/bootstrap')
        with self.assertRaisesRegex(ValueError, 'solver counts'):
            self.check(record)

    def test_rejects_a_rehashed_wrong_verifier(self):
        path = self.folder / 'tools.json'
        tools = json.loads(path.read_text())
        tools['verus'] = '0' * 64
        path.write_text(json.dumps(tools))
        self.original['manifest'] = fixture.digest(path)
        with self.assertRaisesRegex(ValueError, 'verifier pin'):
            self.check(self.original)


class LinkedTests(unittest.TestCase):
    def setUp(self):
        self.folder = SAVED / 'x86_64/memory'
        self.source = json.loads((self.folder.parent / 'cycle/record.json').read_text())
        self.linux = json.loads((self.folder / 'linux.json').read_text())

    def test_real_guest_matches_each_linux_case(self):
        data = linked.check(self.folder, self.source, linked.FOCUS, self.linux)
        self.assertEqual(sum(d['mutations_rejected'] for d in data.values()), 35)
        self.assertEqual(sum(d['host_tests_passed'] for d in data.values()), 147)

    def test_parallel_checkpoints_are_revalidated_and_disks_are_private(self):
        # Replay the recorded VM output on private, tiny media. Requiring
        # both workers to meet catches accidental sequential dispatch.
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        base = root / 'second'
        base.mkdir()
        (base / 'kernel').write_bytes(b'kernel')
        (base / 'root.img').write_bytes(b'checkout')
        self.source['kernel'] = fixture.digest(base / 'kernel')
        self.source['runs']['second']['disk_after'] = fixture.digest(base / 'root.img')
        args = SimpleNamespace(cycle=root, output=root / 'suites', accel='kvm', qemu='qemu',
                               resume=False, jobs=2, timeout=10, verus_timeout=None, discard_images=True)
        names = ['range', 'space']
        meet = Barrier(2, timeout=5)

        def replay(qemu, kernel, image, target, steps, **options):
            self.assertFalse(options['linux'] or options['network'])
            self.assertEqual(steps, linked.commands(target.name, 'x86_64'))
            target.mkdir()
            shutil.copyfile(image, target / 'root.img')
            launch = linked.launch(target.name, 'x86_64', 'kvm', None)
            argv = launch['argv']
            argv[argv.index('-kernel') + 1] = str(kernel)
            (target / 'launch.json').write_text(json.dumps(launch))
            for kind in ('serial', 'e2fsck'):
                shutil.copyfile(self.folder / f'{target.name}.{kind}.txt', target / f'{kind}.log')
            meet.wait()

        with patch.object(linked, 'boot', side_effect=replay), patch('builtins.print'):
            out = linked.execute(args, names, self.source, self.linux)
        self.assertEqual(list(linked.check(out, self.source, names, self.linux)), names)
        self.assertEqual((base / 'root.img').read_bytes(), b'checkout')
        for name in names:
            self.assertFalse((args.output / name / 'root.img').exists())
        out.rename(root / 'first-summary')
        args.resume = True
        prior = args.output / 'range'
        (prior / 'root.img').write_bytes(b'leave existing images alone')
        with patch.object(linked, 'boot') as start, patch('builtins.print'):
            args.verus_timeout = 301
            with self.assertRaisesRegex(ValueError, 'execution settings'):
                linked.execute(args, names, self.source, self.linux)
            args.verus_timeout = None
            out = linked.execute(args, names, self.source, self.linux)
            self.assertEqual((prior / 'root.img').read_bytes(), b'leave existing images alone')
            self.assertEqual((out / 'record.json').read_bytes(), (root / 'first-summary/record.json').read_bytes())
            out.rename(root / 'second-summary')
            (prior / 'evidence/range.serial.txt').write_text('changed')
            with self.assertRaisesRegex(ValueError, 'serial changed'):
                linked.execute(args, names, self.source, self.linux)
            (prior / 'evidence/record.json').unlink()
            with self.assertRaisesRegex(ValueError, 'incomplete'):
                linked.execute(args, names, self.source, self.linux)
            start.assert_not_called()

    def test_rejects_a_skipped_or_substituted_case(self):
        with self.assertRaisesRegex(ValueError, 'suite list'):
            linked.check(self.folder, self.source, linked.FOCUS[1:], self.linux)
        for key in ('tests', 'rejections'):
            control = deepcopy(self.linux)
            control[key]['arm-bootstrap'][0] = 'different case'
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'different cases'):
                linked.check(self.folder, self.source, linked.FOCUS, control)

    def test_standalone_matches_the_repository_probes(self):
        directory = self.folder.parent / 'standalone'
        data = linked.check(directory, self.source, ['standalone'])['standalone']
        self.assertEqual(data['tool_tests_passed'], 33)
        self.assertEqual(data['authority']['host_tests_passed'], 28)
        self.assertEqual(data['memory_plan']['host_tests_passed'], 24)
        serial = (directory / 'standalone.serial.txt').read_text()
        tests, probes = linked.cases(serial, data, True)
        self.assertEqual(len(tests), 52)
        self.assertEqual(len(probes), 13)
        control = {'source_revision': self.source['commit'], 'standalone': data,
                   'tests': {'standalone': tests}, 'rejections': {'standalone': probes}}
        linked.check(directory, self.source, ['standalone'], control)
        probes[0] = 'rejected same_name.rs (E0603)'
        with self.assertRaisesRegex(ValueError, 'different cases'):
            linked.check(directory, self.source, ['standalone'], control)

    def test_standalone_checks_each_command_and_each_test(self):
        serial = (self.folder.parent / 'standalone/standalone.serial.txt').read_text()
        for old, new in [('217 verified', '216 verified'), ('28 passed', '27 passed'),
                         ('rejected forge_handle.rs (E0451)', 'rejected forge_handle.rs (missing)'),
                         ('1 verified, 0 errors', '1 verified, 1 errors'),
                         ('scripts/rust_tools_test.py', 'scripts/other.py'),
                         ('== structural probe\nok:', '== structural probe\nfailed:')]:
            changed = serial.replace(old, new, 1)
            self.assertNotEqual(changed, serial)
            with self.subTest(old=old), self.assertRaises(ValueError):
                linked.results(changed, 'standalone', self.source)

    def test_slow_guest_timeout_is_explicit_and_bounded(self):
        self.assertEqual(linked_checks.verus_timeout({}), 60)
        self.assertEqual(linked_checks.verus_timeout({}, default=30), 30)
        self.assertEqual(linked_checks.verus_timeout({'KERUBA_VERUS_TIMEOUT': '300'}, default=30), 300)
        self.assertEqual(linked_checks.verus_timeout({'KERUBA_VERUS_TIMEOUT': '300'}), 300)
        suite = 'futex-wake'
        steps = linked.commands(suite, 'x86_64')
        slow = linked.commands(suite, 'x86_64', 300)
        self.assertEqual(slow[:-2], steps[:-2])
        self.assertEqual(slow[-2], 'KERUBA_VERUS_TIMEOUT=300 ' + steps[-2])
        for bad in ('0', '-3', 'abc', ''):
            with self.assertRaises(ValueError):
                linked_checks.verus_timeout({'KERUBA_VERUS_TIMEOUT': bad})
            with self.assertRaises(ValueError):
                linked.commands(suite, 'x86_64', bad)

    def test_requires_a_clean_checkout(self):
        text = (self.folder / 'range.serial.txt').read_text()
        dirty = text.replace('builder# git status --porcelain\n',
                             'builder# git status --porcelain\n M verification/range/proof.rs\n')
        with self.assertRaisesRegex(ValueError, 'checkout changed'):
            linked.results(dirty, 'range', self.source)


class NativeTests(unittest.TestCase):
    def setUp(self):
        saved = SAVED / 'x86_64/native'
        self.record = json.loads((saved / 'record.json').read_text())
        self.source = json.loads((saved.parent / 'cycle/record.json').read_text())
        self.source.setdefault('arch', 'x86_64')
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        for path in saved.glob('*.txt'):
            (self.folder / path.name).write_bytes(path.read_bytes())

    def check(self, record):
        (self.folder / 'record.json').write_text(json.dumps(record))
        return native.check_record(self.folder, self.source)

    def test_two_real_unfiltered_suites(self):
        rows = self.check(self.record)
        self.assertEqual(sum(row['passed'] for row in rows.values()), 568)
        self.assertEqual(sum(row['ignored'] for row in rows.values()), 15)

    def test_names_are_complete_unique_and_include_each_outcome(self):
        cases = ['test lib::a ... ok', 'test b - should panic ... ok',
                 'test c ... ignored, needs a formatted disk']
        def record(rows):
            return native.identities('\n'.join(rows), 2, 1)

        expected = record(cases)
        self.assertEqual(expected['ignored_names'], ['c'])
        self.assertEqual(record(cases[::-1]), expected)
        for swap in ('test d ... ok', 'test b ... ok'):
            self.assertNotEqual(record([cases[0], swap, cases[2]]), expected)
        for rows in (cases[:-1], cases[1:], cases + cases[:1], [cases[1], *cases[1:]],
                     cases[:2] + ['test lib::a ... ignored'], cases[:2] + ['test c ... FAILED'],
                     cases[:2] + ['test c ... ok']):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                record(rows)

    def test_legacy_records_cannot_claim_case_evidence(self):
        self.check(self.record)
        with self.assertRaisesRegex(ValueError, 'named test evidence'):
            native.check_record(self.folder, self.source, require_names=True)
        self.record['schema'] = 2
        with self.assertRaisesRegex(ValueError, 'machine or commands'):
            self.check(self.record)

    def test_two_named_runs_must_agree_even_after_updating_all_digests(self):
        # Turn a copy of the old quiet log into two artificial named runs.
        self.record['schema'] = 2
        for role, row in self.record['runs'].items():
            file = self.folder / f'{role}.serial.txt'
            row['launch']['lines'] = run.dialogue(native.commands('x86_64', explicit_format=True))
            text = file.read_text().replace('--test-threads=1 --quiet',
                                            '--test-threads=1 --format pretty --color never')
            for suite, data in row['tests'].items():
                passed, ignored = data['passed'], data['ignored']
                names = [f'test {suite}::case{n} ... ok' for n in range(passed)]
                names.extend(f'test {suite}::fixture{n} ... ignored' for n in range(ignored))
                body = '\n'.join(names)
                header = f'running {len(names)} tests\n'
                text, n = re.subn(header + r'.*?(?=test result:)', header + body + '\n',
                                  text, count=1, flags=re.S)
                self.assertEqual(n, 1)
                data.update(native.identities(body, passed, ignored))
            file.write_text(text)
            row['serial'] = fixture.digest(file)
        self.check(self.record)
        with self.assertRaisesRegex(ValueError, 'missing stopped test disk'):
            native.checked_run(self.folder, self.source, require_disks=True)
        self.record['schema'] = 3
        for role, row in self.record['runs'].items():
            row['disk_after'] = row['disk']
            row['launch']['lines'] = run.dialogue(native.commands('x86_64'))
            file = self.folder / f'{role}.serial.txt'
            file.write_text(file.read_text().replace('--format pretty --color never', '--color never'))
            row['serial'] = fixture.digest(file)
        with self.assertRaisesRegex(ValueError, 'invalid stopped test disk'):
            self.check(self.record)
        for role, row in self.record['runs'].items():
            row['disk_after'] = ('a' if role == 'linux' else 'b') * 64
        self.check(self.record)
        self.assertEqual(native.checked_run(self.folder, self.source, require_disks=True),
                         self.record)
        file = self.folder / 'second.serial.txt'
        text = file.read_text().replace('test lib::case0 ... ok', 'test lib::replacement ... ok')
        file.write_text(text)
        row = self.record['runs']['second']
        row['serial'] = fixture.digest(file)
        row['tests']['lib'].update(native.check_log(text, 'second', self.source)['lib'])
        with self.assertRaisesRegex(ValueError, 'results or executables differ'):
            self.check(self.record)

    def test_rejects_wrong_disk_network_and_executable(self):
        for change in ('disk', 'kernel', 'network', 'sha256', 'bytes', 'counts'):
            record = deepcopy(self.record)
            row = record['runs']['second']
            if change in ('disk', 'kernel'):
                row[change] = '0' * 64
            elif change == 'network':
                argv = row['launch']['argv']
                argv[argv.index('-netdev') + 1] = 'user,id=net0,ipv6=off'
            elif change == 'counts':
                row['tests']['lib']['ignored'] = 0
            elif change == 'sha256':
                row['tests']['lib'][change] = '0' * 64
            else:
                row['tests']['main'][change] += 1
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.check(record)

    def test_native_command_echo_fits_the_builder_terminal(self):
        for arch in run.ARCHES:
            steps = native.commands(arch)
            for step in steps:
                self.assertLess(len(run.PROMPT) + len(step.encode()), 160)
            self.assertTrue(steps[9].endswith('--test-threads=1 --color never'))
            self.assertIn('--format pretty', native.commands(arch, explicit_format=True)[9])

    def test_cargo_must_report_the_build_before_execution(self):
        path = self.folder / 'second.serial.txt'
        lines = path.read_text().splitlines(keepends=True)
        compiled = [line for line in lines if 'Executable unittests' in line]
        self.assertEqual(len(compiled), 2)
        lines = [line for line in lines if line not in compiled]
        run_at = next(i for i, line in enumerate(lines) if 'Running unittests' in line)
        lines[run_at:run_at] = compiled
        path.write_text(''.join(lines))
        self.record['runs']['second']['serial'] = fixture.digest(path)
        with self.assertRaisesRegex(ValueError, 'different test executables'):
            self.check(self.record)

    def test_rehashing_a_bad_transcript_does_not_make_it_pass(self):
        path = self.folder / 'second.serial.txt'
        text = path.read_text()
        for before, after in (
            ('0 filtered out', '1 filtered out'), ('0 failed', '1 failed'),
            ('running 322 tests', 'running 321 tests'),
            ('/out/keruba_linux-', '/out/other-'), ('Guest status 0', 'Guest status 101'),
            ('Running unittests ../linux/src/main.rs', 'Running unittests ../linux/src/lib.rs'),
        ):
            self.assertIn(before, text)
            path.write_text(text.replace(before, after, 1))
            self.record['runs']['second']['serial'] = fixture.digest(path)
            with self.subTest(change=before), self.assertRaises(ValueError):
                self.check(self.record)


if __name__ == '__main__':
    unittest.main()
