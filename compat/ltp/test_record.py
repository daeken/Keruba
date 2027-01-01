# SPDX-License-Identifier: MIT
"""The first run is a historical record. Test it without starting QEMU."""
import json
import lzma
from pathlib import Path
import runpy
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
H = runpy.run_path(str(HERE / 'history.py'))
R = H['R']
FIRST = HERE.parent / 'results/ltp-20260930/first'


class Record(unittest.TestCase):
    def test_saved_attempts_are_replayable(self):
        summary = R['review'](FIRST)
        self.assertEqual(summary['aarch64']['comparison'],
                         {'both-pass': 6, 'keruba-broken': 75, 'reference-skip': 1})
        self.assertEqual(summary['x86_64']['comparison'], {'both-pass': 7, 'keruba-broken': 75})
        for group in summary.values():
            for system in R['SYSTEMS']:
                self.assertEqual(sum(group[system].values()), 82)

    def test_refuse_overwrite(self):
        with self.assertRaisesRegex(ValueError, 'will not replace'):
            R['save'](FIRST, ())

    def test_replay_rejects_missing_or_changed_attempts(self):
        group = R['read'](FIRST / 'manifest.json')['platforms']['aarch64']
        cases = json.loads(lzma.decompress((FIRST / 'aarch64-keruba.json.xz').read_bytes()))

        def replay(rows):
            return R['replay'](group['kernels']['keruba'], group['fixture'], rows)

        with self.assertRaisesRegex(ValueError, 'missing'):
            replay(cases[:-1])
        with self.assertRaisesRegex(ValueError, 'duplicated'):
            replay([cases[1], *cases[1:]])
        with self.assertRaisesRegex(ValueError, 'wrong launch'):
            replay([dict(cases[0], command=cases[1]['command']), *cases[1:]])
        for key in ('serial', 'stderr'):
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, 'changed evidence'):
                replay([{**cases[0], key: R['pack'](b'changed')}, *cases[1:]])
        cases[0]['capture']['observation']['outcome'] = 'pass'
        with self.assertRaisesRegex(ValueError, 'changed evidence'):
            replay(cases)


class History(unittest.TestCase):
    def test_thread_regressions_replay_the_original_profile_independently(self):
        revisions = {'threads': '09fd0646430d6cd5c80319e08faba055bdd44765',
                     'membership': '43a679c9db6ae870fc474aa3a1721d82cb7ab752',
                     'heap': 'cba3a93f975fdd7baa93929e38b53fe5f0c29d40',
                     'paired': '4860947babcf47c978ee11b8b6990b7c6932802d',
                     'typed': 'bee1222bdc0f81fa169a4288b6f8584f135b2d58',
                     'interrupt': 'b216ca653d723b669ceb95b967569652843e1aa5'}
        runs = {'first': H['inputs'](FIRST)}
        for phase, revision in revisions.items():
            runs[phase] = H['inputs'](FIRST.parent / phase)
            for arch, expected in (('aarch64', 81), ('x86_64', 82)):
                with self.subTest(phase=phase, arch=arch):
                    H['check_pair'](runs, arch)
                    kernel = runs[phase][0][arch]['kernels']['keruba']
                    self.assertEqual(kernel['revision'], revision)
                    observation = H['summary'](runs, arch)['keruba'][phase]
                    self.assertEqual(observation['match'], expected)
                    self.assertFalse(observation['different'])
                    self.assertFalse(observation['skips_differ'])
        # The same standard Server kernels also ran the measured workload's controls.
        index = FIRST.parent.parent / 'thread-compression-20270101/index.json'
        comparisons = json.loads(index.read_bytes())['comparisons']
        for arch in ('aarch64', 'x86_64'):
            for phase in ('typed', 'interrupt'):
                kernel = runs[phase][0][arch]['kernels']['keruba']
                path = FIRST.parent.parent / f'thread-gate-{revisions[phase][:7]}/{arch}.json'
                report = json.loads(path.read_bytes())
                self.assertEqual(kernel['cpus'], 1)
                self.assertEqual(kernel['revision'], report['build']['git_commit'])
                self.assertEqual(kernel['kernel_sha256'], report['build']['kernel_sha256'])
                self.assertEqual(kernel['kernel_sha256'], report['inputs']['kernels']['keruba'])
            kernel = runs['paired'][0][arch]['kernels']['keruba']
            self.assertEqual(kernel['cpus'], 1)
            for cpus in (1, 4):
                control = comparisons[f'traps-{arch}-{cpus}.json.gz']
                self.assertEqual(kernel['kernel_sha256'], control['standard'])
        self.assertEqual((FIRST.parent / 'paired/cases.csv').read_bytes(),
                         (FIRST.parent / 'repeat/cases.csv').read_bytes())
        self.assertEqual((FIRST.parent / 'typed/cases.csv').read_bytes(),
                         (FIRST.parent / 'paired/cases.csv').read_bytes())
        self.assertEqual((FIRST.parent / 'interrupt/cases.csv').read_bytes(),
                         (FIRST.parent / 'typed/cases.csv').read_bytes())
        for arch, digest in (
                ('aarch64', 'bd97e2598530e4fa439c74eb54e8d391bce222e6469a8c68641aec3b13b54c68'),
                ('x86_64', '3be0dd5e73723bdf206997e386507829b58da3654d623667c64f67359e377c5b')):
            kernel = runs['typed'][0][arch]['kernels']['keruba']
            self.assertEqual(kernel['cpus'], 1)
            self.assertEqual(kernel['kernel_sha256'], digest)
        # These are fresh runs of the same profile on different Keruba builds.
        for before, after in zip(runs, tuple(runs)[1:]):
            for pair in H['SLOTS']:
                prior = runs[before][2][pair]
                current = runs[after][2][pair]
                for name in H['TESTS']:
                    self.assertGreater(current[name], prior[name], (before, after, pair, name))

    def test_replay_frozen_history(self):
        report = H['publish'](FIRST.parent)
        self.assertEqual(report['manifests']['first'], H['FIRST_SHA'])
        for arch, counts in [('aarch64', [6, 74, 81, 81]), ('x86_64', [7, 75, 82, 82])]:
            measures = report['architectures'][arch]['keruba']
            self.assertEqual([measures[key]['match'] for key in H['PHASES']], counts)
            self.assertFalse(any(m['skips_differ'] for m in measures.values()))
            self.assertEqual(measures['repeat'], measures['after'])
        with self.assertRaisesRegex(ValueError, 'refusing to replace'):
            H['publish'](FIRST.parent, save=True)

    def test_changed_first_manifest_is_rejected_before_decoding(self):
        # A different record renamed to first must never become a new baseline.
        with TemporaryDirectory() as tmp:
            root = Path(tmp) / 'first'
            root.mkdir()
            (root / 'manifest.json').write_bytes(b'{}')
            with self.assertRaisesRegex(ValueError, 'first-run manifest changed'):
                H['inputs'](root)

    def test_each_observation_matters_even_if_pass_totals_hold(self):
        first = H['inputs'](FIRST)
        candidate = H['inputs'](FIRST.parent / 'after')
        runs = {'first': first, 'candidate': candidate}
        arch = 'aarch64'
        obs = candidate[1][arch, 'keruba']
        for name, index, value in [('close02', 1, 1), ('close02', 2, {}),
                                   ('fdatasync01', 3, 0), ('dup01', 4, ('dup01.c:999: TPASS',)),
                                   ('futimesat01', 0, 'pass')]:
            with self.subTest(name=name, field=index):
                saved = obs[name]
                obs[name] = (*saved[:index], value, *saved[index + 1:])
                check = H['summary'](runs, arch)['keruba']['candidate']
                self.assertEqual(check['different'] + check['skips_differ'], [name])
                obs[name] = saved

    def test_rebuilt_baseline_retains_the_original_diagnostics(self):
        H['check_baseline'](FIRST.parent / 'rebuilt')

    def test_original_capture_and_fixed_kernel_cannot_replace_the_control(self):
        with self.assertRaisesRegex(ValueError, 'reused attempt'):
            H['check_baseline'](FIRST)
        with self.assertRaisesRegex(ValueError, 'different repeat kernel'):
            H['check_baseline'](FIRST.parent / 'repeat')

    def test_repeat_must_be_fresh_for_every_command(self):
        after = H['inputs'](FIRST.parent / 'after')
        repeat = H['inputs'](FIRST.parent / 'repeat')
        runs = {'first': H['inputs'](FIRST), 'after': after, 'repeat': repeat}
        pair = 'x86_64', 'linux'
        repeat[2][pair]['close02'] = after[2][pair]['close02']
        with self.assertRaisesRegex(ValueError, 'reused attempt'):
            H['check_pair'](runs, pair[0])


if __name__ == '__main__':
    unittest.main()
