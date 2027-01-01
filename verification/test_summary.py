# SPDX-License-Identifier: MIT
"""Count actual runner output independently of named inventory claims."""
import json
from pathlib import Path
import unittest

from verification import summary, verify


class SummaryTests(unittest.TestCase):
    def test_all_three_rejection_messages_count_but_test_names_do_not(self):
        log = """verification results:: 3 verified, 0 errors
verification results:: 5 verified, 0 errors
proof rejected rotate a queue
rejected copy mutation: drop the last page
rejected leaf mutation: wrong frame
test rejection::invalid_input_rejected ... ok
test result: ok. 2 passed; 0 failed; 0 ignored;
test result: ok. 4 passed; 0 failed; 0 ignored;
"""
        self.assertEqual(summary.counts(log), {
            'verified_per_run': [3, 5], 'host_tests_passed': 6, 'mutations_rejected': 3})
        for corrupt in (log.replace('0 errors', '1 errors', 1), log.replace('0 failed', '1 failed', 1),
                        log.replace('2 passed', '2 failed'), log.split('test result:')[0]):
            with self.assertRaises(ValueError):
                summary.counts(corrupt)

    def test_truncated_or_reordered_runs_are_not_complete(self):
        result = 'verification results:: 1 verified, 0 errors\ntest result: ok. 1 passed; 0 failed;\n'
        blocks = [f'== linked: {section}\n{result}' for section in verify.LINKED]
        end = ('== standalone proofs and tool checks\nverification results:: 1 verified, 0 errors\n'
               'Ran 2 tests in 1s\nOK\n== verify crates/authority/src/lib.rs\n'
               + result + 'ok: authority slice verified and tested\n== verify crates/memory-plan/src/lib.rs\n'
               + result + 'ok: M2b planner verified and host-tested\n')
        whole = ''.join(blocks) + end
        self.assertEqual(summary.summarize(whole.encode(), '1' * 40)['totals']['linked_suites'], len(blocks))
        old = '3f38da8568300604958ed229bc2b85a72cde12af'
        historic = ''.join(blocks[:len(verify.BOOTSTRAP_LINKED)]) + end
        self.assertEqual(summary.summarize(historic.encode(), old)['totals']['linked_suites'], 37)
        for raw, revision in ((historic, '1' * 40), (whole, old)):
            with self.assertRaisesRegex(ValueError, 'linked suite'):
                summary.summarize(raw.encode(), revision)
        for corrupt in (whole[:-10], whole + whole, whole.replace('OK\n', 'FAILED\n'),
                        ''.join(blocks[1:]) + end, ''.join(blocks[::-1]) + end, 'error: failed\n' + whole):
            with self.assertRaises(ValueError):
                summary.summarize(corrupt.encode(), '1' * 40)

    def test_detailed_summary_preserves_repeated_tests_and_probes(self):
        tests = 'test z ... ok\ntest a ... ok\ntest a ... ok\n'
        self.assertEqual(summary.cases(tests + 'proof rejected sample\n', {'host_tests_passed': 3}),
                         (['a', 'a', 'z'], ['proof rejected sample']))
        with self.assertRaisesRegex(ValueError, 'native test names'):
            summary.cases(tests, {'host_tests_passed': 4})
        standalone = {'authority': {'host_tests_passed': 2}, 'memory_plan': {'host_tests_passed': 1}}
        probe = 'rejected private.rs (E0451)'
        self.assertEqual(summary.cases(tests + probe, standalone, True), (['a', 'a', 'z'], [probe]))
        for invalid in ('', probe + '\n' + probe, 'rejected private.rs'):
            with self.subTest(log=invalid), self.assertRaisesRegex(ValueError, 'compiler probes'):
                summary.cases(tests + invalid, standalone, True)

    def test_published_totals_include_leaf_and_copy_checks(self):
        root = Path(__file__).resolve().parent / 'results'
        baseline = {
            '71023b0', '6b25df4', 'a62c714', 'e740d5b', '9e1ddfb', 'e025172',
            '51754dc', '6760b70', 'd05b126', '2ed9379', '1007908', 'e106a85',
            '4b8342e', 'e849168', 'dd8b091', 'c5cb096', '48ce6e6', 'e7c85ad',
            '845e1d8', '4860947', 'bee1222', 'b216ca6',
        }
        bootstraps = {'4f701da', '3f38da8', 'd2cdfb4', 'e98c618'}
        published = {p.stem: p for p in root.glob('*.json')}
        self.assertFalse((baseline | bootstraps) - published.keys(), 'missing a published verification run')
        for name, path in sorted(published.items()):
            self.assertRegex(name, '^[0-9a-f]{7}$')
            data = json.loads(path.read_bytes())
            self.assertRegex(data['source_revision'], '^[0-9a-f]{40}$')
            self.assertTrue(data['source_revision'].startswith(name))
            self.assertRegex(data['log_sha256'], '^[0-9a-f]{64}$')
            self.assertEqual(data['schema'], 'keruba-verification-run/1')
            linked = data['linked']
            if name in bootstraps:
                self.assertEqual(set(linked), set(summary.linked_at(data['source_revision'])))
            # The developer profile added checks for the supervisor gap
            # and the two valid bytes immediately outside it.
            self.assertEqual(linked['space']['mutations_rejected'], 14 if name in baseline else 17)
            self.assertEqual(linked['retirement']['mutations_rejected'], 22)
            self.assertEqual(data['totals'], {
                'linked_suites': len(linked),
                'linked_verified': sum(sum(s['verified_per_run']) for s in linked.values()),
                'linked_mutations_rejected': sum(s['mutations_rejected'] for s in linked.values()),
                'linked_host_tests_passed': sum(s['host_tests_passed'] for s in linked.values()),
            })


if __name__ == '__main__':
    unittest.main()
