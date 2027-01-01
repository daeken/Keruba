#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Summarize a completed verify.py run. The original log remains local."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

if __package__:
    from .verify import linked_at
else:
    from verify import linked_at


def require(ok, message):
    if not ok:
        raise ValueError(message)


RESULT = re.compile(r'^verification results:: (\d+) verified, 0 errors$', re.M)
HOST = re.compile(r'^test result: ok\. (\d+) passed; 0 failed;', re.M)
REJECTIONS = ('proof rejected ', 'rejected leaf mutation: ', 'rejected copy mutation: ')


def counts(log):
    """Count invocations separately, including repeated feature profiles."""
    verified = [int(n) for n in RESULT.findall(log)]
    tests = [int(n) for n in HOST.findall(log)]
    require(verified and min(verified) > 0 and log.count('verification results::') == len(verified),
            'missing or failed verifier result')
    require(sum(tests) > 0 and log.count('test result:') == len(tests), 'missing or failed host tests')
    changes = [line for line in log.splitlines() if line.startswith(REJECTIONS)]
    return {'verified_per_run': verified, 'host_tests_passed': sum(tests), 'mutations_rejected': len(changes)}


def standalone_counts(rest):
    """Review the standalone proof, tool and host-test output."""
    authority = '== verify crates/authority/src/lib.rs\n'
    planner = '== verify crates/memory-plan/src/lib.rs\n'
    require(rest.count(authority) == 1 and rest.count(planner) == 1, 'missing standalone suite')
    tools, proof = rest.split(authority)
    auth, plan = proof.split(planner)
    require('ok: authority slice verified and tested' in auth and
            plan.rstrip().endswith('ok: M2b planner verified and host-tested'), 'incomplete standalone checks')
    tool_count = re.findall(r'^Ran (\d+) tests? in .+$', tools, re.M)
    require(RESULT.findall(tools) == ['1'] and re.search('^OK$', tools, re.M)
            and len(tool_count) == 1 and int(tool_count[0]) > 0, 'missing tool tests or byte-end check')
    return {'authority': counts(auth), 'memory_plan': counts(plan),
            'tool_tests_passed': int(tool_count[0]), 'byte_end_verified': 1}


def cases(log, counts, standalone=False):
    """Native test names can be reordered by the test runner. Keep repeats."""
    tests = sorted(re.findall(r'^test (.*) \.\.\. ok$', log, re.M))
    if standalone:
        expected = sum(counts[k]['host_tests_passed'] for k in ('authority', 'memory_plan'))
        rejections = [line for line in log.splitlines() if line.startswith('rejected ')]
        require(rejections and len(rejections) == len(set(rejections)) and
                all(re.fullmatch(r'rejected \w+\.rs \(E\d{4}\)', line) for line in rejections),
                'missing or invalid compiler probes')
    else:
        expected = counts['host_tests_passed']
        rejections = [line for line in log.splitlines() if line.startswith(REJECTIONS)]
    require(len(tests) == expected, 'missing native test names')
    return tests, rejections


def summarize(raw, revision, *, include_cases=False):
    require(re.fullmatch('[0-9a-f]{40}', revision), 'supply a full source revision')
    log = raw.decode()
    require(not re.search(r'^(error(?:\[.*?\])?:|FAILED\b|test result: FAILED)', log, re.M), 'failed run')
    standalone = '== standalone proofs and tool checks\n'
    require(log.count(standalone) == 1, 'expected one complete run including standalone checks')
    linked, rest = log.split(standalone)
    parts = re.split(r'^== linked: (\S+)\n', linked, flags=re.M)
    require(tuple(parts[1::2]) == linked_at(revision), 'missing, duplicated or reordered linked suite')
    suites = {name: counts(text) for name, text in zip(parts[1::2], parts[2::2], strict=True)}
    report = {
        'schema': 'keruba-verification-run/1',
        'source_revision': revision,
        'log_sha256': sha256(raw).hexdigest(),
        'linked': suites,
        'totals': {
            'linked_suites': len(suites),
            'linked_verified': sum(sum(s['verified_per_run']) for s in suites.values()),
            'linked_mutations_rejected': sum(s['mutations_rejected'] for s in suites.values()),
            'linked_host_tests_passed': sum(s['host_tests_passed'] for s in suites.values()),
        },
        'standalone': standalone_counts(rest),
    }
    if include_cases:
        tests, rejections = {}, {}
        for name, text in zip(parts[1::2], parts[2::2], strict=True):
            tests[name], rejections[name] = cases(text, suites[name])
        tests['standalone'], rejections['standalone'] = cases(rest, report['standalone'], True)
        report.update(tests=tests, rejections=rejections)
    return report


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('log', type=Path, help='combined stdout and stderr after a successful full run')
    cli.add_argument('--revision', required=True, help='full commit ID of the clean checkout used for the run')
    cli.add_argument('--cases', action='store_true', help='include test names and rejection labels')
    args = cli.parse_args()
    try:
        print(json.dumps(summarize(args.log.read_bytes(), args.revision, include_cases=args.cases), indent=2))
    except (OSError, ValueError) as error:
        cli.error(str(error))


if __name__ == '__main__':
    main()
