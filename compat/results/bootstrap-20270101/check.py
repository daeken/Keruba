#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check the 1 January 2027 bootstrap results using only the saved records."""
import argparse
import json
import re
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / 'bootstrap'))
import edit
import ext4_cases
import gate
import history
from fixture import digest
import linked
import native
import provenance
from review import proof_results, require, review

COMMIT = '4f701da821f7d87465d166659cbff473e9bace20'
TREE = 'c5709236c2a141b0e87711b3042dc5df50fd7cee'
CONTROL = 'c5b9d1de31a4c299f0ede9ebe74a1c613b4b7c638168839f504ea2953996d326'
MEMORY = 'bf1092925733e6f1c5266ab77b7634e64074c46129d61f4c14c6494030478d0e'
STANDALONE = 'db5a6f4d3c7c7220919cf482eba14be7eead41d073662d8fda0786038ff447e0'
# The first two builds used scripts published just after the source revision.
FIRST_BUILDER = '86a2db5222f38dbb92139017c26bcfd42e4afe58'
MACHINES = {
    'aarch64': ('2b036c3e598c2d2ad5acadb5abd5de7ec6ef3a64d100beff24cf8015ea8056b2', 560),
    'x86_64': ('e94813cc8ddc491a13f65176fd3fa3804b08f83d42021dcd7e6d3ebb25a22b53', 568),
}


HISTORY_COMMIT = 'e1bfe321df043c03b9ab89a53aed4be0563567ff'
HISTORY_TREE = '17b8cd64743b0a58dc54bcad275165323c6beba9'
HISTORY_CONTROL = 'afd0821857522d43acba6197b611a5ed5c773292c3d887a91cd1630d36e8ae81'
HISTORY_RECORDS = {
    'aarch64': '8746fbabafc0f463451864ee3e6a175e0933f9f847b69a3b9d3df901e075ac74',
    'x86_64': '78c55017990606a82dc4b897621c06bcf890e6922dd31385562010ac2e429d36',
}


def check_history(directory, source, git):
    arch = source['arch']
    require(digest(directory / 'linux.txt') == HISTORY_CONTROL, 'changed Linux Git report')
    require(digest(directory / arch / 'record.json') == HISTORY_RECORDS[arch], 'changed history record')
    control = (directory / 'linux.txt').read_text()
    history.check(directory / arch, source, HISTORY_COMMIT, HISTORY_TREE, 822, control)
    if git:
        provenance.check_revision(HISTORY_COMMIT, HISTORY_TREE, count=822)
    print(arch, HISTORY_COMMIT[:7], 'full 822-commit clone, identical kernel, guest Git review matches Linux')


def linux_suites(directory, commit, expected_digest):
    """Bind the detailed case list to the published summary for the same raw log."""
    linux = directory / 'linux.json'
    require(digest(linux) == expected_digest, 'changed Linux suite control')
    detail = json.loads(linux.read_text())
    requested = linked.available(commit)
    require(detail['source_revision'] == commit and
            set(detail['tests']) == set(detail['rejections']) == set(requested) and
            set(detail['linked']) == set(requested) - {'standalone'}, 'missing or different Linux suites')
    summary = HERE.parents[2] / 'verification/results' / f'{commit[:7]}.json'
    require({k: v for k, v in detail.items() if k not in ('tests', 'rejections')}
            == json.loads(summary.read_text()), 'different Linux verification run')
    for name, data in detail['linked'].items():
        require(len(detail['tests'][name]) == data['host_tests_passed'] and
                len(detail['rejections'][name]) == data['mutations_rejected'], 'incomplete case lists')
    extra = detail['standalone']
    require(len(detail['tests']['standalone']) ==
            sum(extra[k]['host_tests_passed'] for k in ('authority', 'memory_plan')) and
            len(detail['rejections']['standalone']) == 13, 'incomplete standalone cases')
    return detail


def check_positive(source, control):
    """Every positive invocation in verify.py also ran on the rebuilt kernel."""
    for name, data in control['linked'].items():
        linked.check_counts(name, data, source)
    linked.check_counts('standalone', control['standalone'], source)


def compare_acceleration(machine, source, expected):
    """Both Arm bootstrap chains used the same tools, base disk and Linux kernel."""
    folder = machine / 'tcg'
    require(digest(folder / 'record.json') == 'ff44ee75d4bad5bfdaa4f86a0fda9f2733159e54c588a8db20c6e3ff5066e3c5',
            'Arm software emulation record changed')
    other = review(folder, source['commit'], source['tree'], source['kernel'],
                   expected_arch='aarch64', expected_cold=True, expected_proofs='all')
    require((source['accel'], other['accel']) == ('hvf', 'tcg'), 'different Arm accelerators')
    require(source['manifest'] == other['manifest'] and
            source['runs']['linux']['input'] == other['runs']['linux']['input'],
            'different Arm tools, base disk or Linux kernel')
    require(other['runs']['boot']['verified'] == expected, 'emulated Arm proof results differ')
    print('aarch64 on HVF and TCG, six matching builds, both proof runs agree')


def compare(directory, commit, tree, control, machines, *, cold, git=False, totals=None, edits=None):
    """Check a complete chain at a single public revision against native Linux."""
    proof = directory / 'linux-verus.txt'
    require(digest(proof) == control, 'changed Linux proof control')
    expected = proof_results(proof.read_text(), 'all', commit)
    print(commit[:7], 'cold' if cold else 'cached', len(expected), 'configurations,',
          sum(expected.values()), 'verified including repeats')
    require(all(set(group or {}).issubset(machines) for group in (totals, edits)),
            'follow-up references an unknown machine')
    full = None
    if commit == '3f38da8568300604958ed229bc2b85a72cde12af':
        full = linux_suites(directory, commit, '674a1a674986ed4f2a112d5dc213b497e0b3410e7cef96a959e7f6dc9e44ea52')
    elif commit == 'e98c618c523ce6a0142e4c22cc13b94c0eefd1c3':
        full = linux_suites(directory, commit, '4ffa9e98c1f7d5fd29f2e5458b93a980536355e04fb1622f66a25911b424819d')
    coverage = {}
    disks = None
    for arch, (kernel, cycle_digest) in machines.items():
        machine = directory / arch
        require(digest(machine / 'cycle/record.json') == cycle_digest, 'cycle record changed')
        source = review(machine / 'cycle', commit, tree, kernel, expected_arch=arch,
                        expected_cold=cold, expected_proofs='all')
        require(source['runs']['boot']['verified'] == expected, 'guest counts differ from Linux')
        if full is not None:
            check_positive(source, full)
            if commit == 'e98c618c523ce6a0142e4c22cc13b94c0eefd1c3' and arch == 'x86_64':
                proofs = machine / 'linked'
                require(digest(proofs / 'record.json') ==
                        'ef86a79af2814c8d15ed914589bc033a3f031290b0f1a729d1c26fd6dbb6f4ed',
                        'changed x86-64 linked record')
                linked.check(proofs, source, linked.available(commit), full)
                print(arch, 'all 38 linked suites and standalone cases matched Linux')
            if commit == 'e98c618c523ce6a0142e4c22cc13b94c0eefd1c3' and arch == 'aarch64':
                proofs = machine / 'gate'
                for role, sha in (
                    ('linux', 'f8e5f1e8740851624e3cd1db158bb2ba33c5291fa5fc3f73ff4d3d714804ba4b'),
                    ('second', '3843545f7ca8a2b17347edd2459f60d08fd184b8345824ba208760ebf3e2a38c'),
                ):
                    require(digest(proofs / role / 'record.json') == sha, f'changed Arm {role} record')
                gate.check(proofs, source, full)
                print(arch, 'single boot, all 38 linked suites and standalone cases matched Linux')
        if git:
            provenance.check_source(source, json.loads((machine / 'cycle/tools.json').read_text()))
        if commit == 'e98c618c523ce6a0142e4c22cc13b94c0eefd1c3' and arch in HISTORY_RECORDS:
            check_history(directory.parent / 'history', source, git)
            if arch == 'aarch64':
                compare_acceleration(machine, source, expected)
        fetched = len(source['runs']['second'].get('crates', ()))
        print(arch, source['bytes'], 'bytes, two matching rebuilds,', fetched,
              'crates fetched per build, all proof configurations match Linux')
        if edits and arch in edits:
            require(digest(machine / 'edit/record.json') == edits[arch], 'rebuild record changed')
            result = edit.check(machine / 'edit', source)
            if git:
                provenance.check_edit(result, (machine / 'edit/edit.serial.txt').read_text())
            print(arch, edit.label(result['token']), 'booted, restored and booted the original bytes')
        if totals and arch in totals:
            count, native_hash, ext4_hash = totals[arch]
            require(digest(machine / 'native/record.json') == native_hash and
                    digest(machine / 'ext4/record.json') == ext4_hash, 'test records changed')
            report = native.checked_run(machine / 'native', source, require_names=True, require_disks=True)
            tests = report['runs']['second']['tests']
            names, images = ext4_cases.check(machine / 'ext4', source, tests['lib'],
                                             disks=ext4_cases.inputs_for(report))
            passed = sum(t['passed'] for t in tests.values())
            require(len(names) == sum(t['ignored'] for t in tests.values()) == 15 and
                    passed + len(names) == count, 'unexpected test coverage')
            if disks is not None:
                require(disks == (names, images), 'ext4 outputs differ between architectures')
            if arch == 'x86_64' and commit == 'e98c618c523ce6a0142e4c22cc13b94c0eefd1c3':
                recovery = machine / 'recovery'
                require(digest(recovery / 'record.json') == '7855140ff646c8a2924b7b98682cc90a519d0f9a464790f98a63b6eaf97ea76c',
                        'changed recovery record')
                boots = ext4_cases.check_recovery(recovery, source, images)
                print(arch, boots, 'recovery boots using the self-built kernel and Linux')
            disks = names, images
            serial = (machine / 'native/second.serial.txt').read_text()
            passing = set(re.findall(r'^test ([\w:]+)(?: - should panic)? \.\.\. ok$', serial, re.M))
            coverage[arch] = passing | set(names)
            require(len(coverage[arch]) == count, 'duplicate test across runs or binaries')
            print(arch, passed, 'named passes plus', len(names), 'fixture tests,',
                  len(images), 'matching images, both binaries match')
    if set(coverage) == {'aarch64', 'x86_64'}:
        arm, x86 = coverage['aarch64'], coverage['x86_64']
        require((len(arm & x86), len(arm - x86), len(x86 - arm)) == (577, 7, 15),
                'unexpected architecture-specific coverage')
        print(len(arm | x86), 'distinct test names,', len(arm & x86), 'shared,',
              len(arm - x86), 'Arm only,', len(x86 - arm), 'x86-64 only')


def check(here=HERE, *, git=False):
    if git:
        provenance.fsck()
    control = here / 'linux-verus.txt'
    require(digest(control) == CONTROL, 'Linux proof control changed')
    expected = proof_results(control.read_text(), 'all', COMMIT)
    print('Linux control,', len(expected), 'proof configurations,', sum(expected.values()), 'verified')
    native_run = linux_suites(here, COMMIT, '240a4d88802fdd4d41556d7fd23ac67ed2b10c0f5e9ae8fdb2bf1ca8f999bae2')
    first_ext4 = None
    for arch, (kernel, passed) in MACHINES.items():
        machine = here / arch
        source = review(machine / 'cycle', COMMIT, TREE, kernel, expected_arch=arch,
                        expected_proofs='all')
        source.setdefault('arch', 'x86_64')
        if git:
            provenance.check_source(source, json.loads((machine / 'cycle/tools.json').read_text()),
                                    builder=FIRST_BUILDER)
        require(source['runs']['boot']['verified'] == expected, f'{arch} differs from Linux')
        check_positive(source, native_run)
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
            require(rows == linked.check(folder, source, linked.FOCUS, native_run),
                    'memory suites differ from full Linux run')
            print(len(rows), 'memory suites,', sum(r['mutations_rejected'] for r in rows.values()),
                  'mutations rejected,', sum(r['host_tests_passed'] for r in rows.values()),
                  'native tests passed, all case names match')
            folder = machine / 'standalone'
            require(digest(folder / 'record.json') == STANDALONE, 'standalone record changed')
            row = linked.check(folder, source, ['standalone'], native_run)['standalone']
            tests, probes = linked.cases((folder / 'standalone.serial.txt').read_text(), row, True)
            print(len(tests), 'standalone Rust tests,', row['tool_tests_passed'],
                  'tool tests,', len(probes), 'compiler checks match Linux')

    compare(here / 'full',
            '3f38da8568300604958ed229bc2b85a72cde12af',
            'bfbfa137dce9f069faa6f9c6055c19337b1d5902',
            '2d0bdd0386006f0f9700b059e4f59888d55a86e7f3d22692fa75645653b8f420', {
                'x86_64': (
                    'e94813cc8ddc491a13f65176fd3fa3804b08f83d42021dcd7e6d3ebb25a22b53',
                    'f0984423a442a546db1be2b677af49de771ab6ee6f61180119bf731b26086d85',
                ),
            }, cold=False, git=git,
            edits={'x86_64': '282b01256dfe553faa4abac201be1230493987d848c708023fa25644be08ab8c'})

    compare(here / 'cold-first',
            'd2cdfb4666c9959d694da84851c71a313d7e9980',
            '535785a486bc36f633431b8fc3fd34b0db33eb22',
            'eee5c98a3d6d4f429d9f13a81b59cd8e93988e90f86db6fce4c5a8fb0991d862', {
                'aarch64': (
                    'f49042abc76385337c6b683dbfee84c8f24be9dc4352141604ef1852d84db4fc',
                    'f9c551419258950062ec983e92db8aa842a3f1b3d5675f2c38a7569a5b8207e7',
                ),
                'x86_64': (
                    '4132eeb581440f8b0c8316228156bd6d811826ca05fb2198a6908fbf63215ad0',
                    '78848563b921b9651d04492c547da37be63fe15e256e4deaa3f94b11b12390d5',
                ),
            }, cold=True, git=git)

    compare(here / 'cold',
            'e98c618c523ce6a0142e4c22cc13b94c0eefd1c3',
            '65c40e2589c0eeb5c89ceb254d186116703b1b11',
            'c34c07d050eb8ff7f934ed54290abadc3bc05da1a9c4c1ea9a8a00d6dc2bf2c4', {
                'aarch64': (
                    'f4e618af31a88fadd6353eed47d9048b380a1f3d77560c3790f961e3b142ef5b',
                    '0e599e3105884cbbce05013840ccafb232f85e0ba3cfe7613a1ed30e4241aa67',
                ),
                'x86_64': (
                    'a45e60155077b74a18802e40bf9a5abe036a4fc834ee0d3bb3d5071e503937c2',
                    '2ddfe8ce7f8fe9f3c0303aba20b49e16349c5aa239e8fe4903c15db9d5cd0540',
                ),
            }, cold=True, git=git,
            totals={
                'aarch64': (
                    584,
                    '8b57c160ddb351223e1794570e9cd138b9d778fe480dfddf5a3012f77c52eaba',
                    '150487de641484edf7f06ff54dfa477e58a07368fc2e53e2e7fcaf435af3e1b7',
                ),
                'x86_64': (
                    592,
                    '0820204d7658adff4dc2c6ac598dea12f51f96fa327244356791352f20cb2cb2',
                    'e7632fda279c7f589281261735bb381a660fd18a7cd231d10c2f00d8d1975b20',
                ),
            },
            edits={
                'aarch64': '8bc8fddc0b4ac42496be29e314e0dc5947e0f66d3a3303a93dd5912ca55d6f4e',
                'x86_64': '4ad7b8a8b1900352f9d90370ebd5408c4615486f4bc3502bca23650c142e507b',
            })

    if git:
        print('Git objects, source trees, locked inputs and version edits match the recorded builds')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--git', action='store_true',
                        help='also check the source trees and version edits against a full local clone')
    check(git=parser.parse_args().git)
