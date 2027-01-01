#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the 1 January 2027 bootstrap results using only the saved records."""
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / 'bootstrap'))
import ext4_cases
from fixture import digest
import linked
import native
from review import proof_results, require, review

COMMIT = '4f701da821f7d87465d166659cbff473e9bace20'
TREE = 'c5709236c2a141b0e87711b3042dc5df50fd7cee'
CONTROL = 'c5b9d1de31a4c299f0ede9ebe74a1c613b4b7c638168839f504ea2953996d326'
MEMORY = 'bf1092925733e6f1c5266ab77b7634e64074c46129d61f4c14c6494030478d0e'
STANDALONE = 'db5a6f4d3c7c7220919cf482eba14be7eead41d073662d8fda0786038ff447e0'
MACHINES = {
    'aarch64': ('2b036c3e598c2d2ad5acadb5abd5de7ec6ef3a64d100beff24cf8015ea8056b2', 560),
    'x86_64': ('e94813cc8ddc491a13f65176fd3fa3804b08f83d42021dcd7e6d3ebb25a22b53', 568),
}


def check(here=HERE):
    control = here / 'linux-verus.txt'
    require(digest(control) == CONTROL, 'Linux proof control changed')
    expected = proof_results(control.read_text(), 'all', COMMIT)
    print('Linux control,', len(expected), 'proof configurations,', sum(expected.values()), 'verified')
    first_ext4 = None
    for arch, (kernel, passed) in MACHINES.items():
        machine = here / arch
        source = review(machine / 'cycle', COMMIT, TREE, kernel, expected_arch=arch,
                        expected_proofs='all')
        source.setdefault('arch', 'x86_64')
        require(source['runs']['boot']['verified'] == expected, f'{arch} differs from Linux')
        tests = native.check_record(machine / 'native', source)
        require(sum(row['passed'] for row in tests.values()) == passed and
                sum(row['ignored'] for row in tests.values()) == 15, 'unexpected native test counts')
        print(arch, source['bytes'], 'bytes, two matching generations, proofs match,',
              passed, 'tests passed, 15 ignored, both executables match')

        names, images = ext4_cases.check(machine / 'ext4', source, tests['lib'])
        print(arch, len(names), 'additional ext4 tests,', passed + len(names), 'distinct tests passed')
        if first_ext4 is None:
            first_ext4 = names, images
        else:
            require(first_ext4 == (names, images), 'ext4 cases or images differ between architectures')
            print(len(images), 'identical ext4 outputs across both architectures and Linux controls')

        if arch == 'x86_64':
            count = ext4_cases.check_recovery(machine / 'recovery', source, images)
            print(count, 'clean x86-64 recovery boots')
            folder = machine / 'memory'
            control_path = folder / 'linux.json'
            require(digest(control_path) == MEMORY, 'Linux memory suite control changed')
            summary = json.loads(control_path.read_text())
            rows = linked.check(folder, source, linked.FOCUS, summary)
            print(len(rows), 'memory suites,', sum(r['mutations_rejected'] for r in rows.values()),
                  'mutations rejected,', sum(r['host_tests_passed'] for r in rows.values()),
                  'native tests passed, all case names match')
            folder = machine / 'standalone'
            require(digest(folder / 'record.json') == STANDALONE, 'standalone record changed')
            row = linked.check(folder, source, ['standalone'])['standalone']
            tests, probes = linked.cases((folder / 'standalone.serial.txt').read_text(), row, True)
            print(len(tests), 'standalone Rust tests,', row['tool_tests_passed'],
                  'tool tests,', len(probes), 'compiler checks')


if __name__ == '__main__':
    check()
