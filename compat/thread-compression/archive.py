#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Replay the preserved Ubuntu compression observations, including the first refusals."""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent / 'results/thread-compression-20270101'
C = runpy.run_path(str(HERE / 'check.py'))
REC = runpy.run_path(str(HERE.parent / 'threads/record.py'))
W, require = C['WORK'], C['require']
CHECK = W['CHECK']
NO_PAIR = 'missing slice for the exact TIDs on CPU 0 and the last CPU'
# A pilot used just one instrumented image. The other comparisons have two controls.
STAGES = {
    'first': ('76094375b2f23663a25338953780f8a75fa683a0', (4,)),
    'pilot': ('203fcd08a27adbc2cc986ff7a5cc0c08fa92cffc', (4,)),
    'weighted': ('203fcd08a27adbc2cc986ff7a5cc0c08fa92cffc', (1, 4)),
    'worker': ('e7c85ad312f77df755de2da8be3e6cc91127acc8', (1, 4)),
    'traps': ('4860947babcf47c978ee11b8b6990b7c6932802d', (1, 4)),
}
INDEX = 'f3c6a9d5acdda49f3779a3fde34aafc0f88dd62afafefaa333c50bda673a6014'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def check_digest(value):
    require(isinstance(value, str) and re.fullmatch('[a-f0-9]{64}', value), 'missing SHA-256')


def first_refusal(raw, cpus):
    """Only the initial zero-pair observation may fail the overlap condition."""
    require(cpus == 4, 'unexpected negative control')
    try:
        C['inspect'](raw, cpus, 'keruba', True)
    except ValueError as error:
        if str(error) != NO_PAIR:
            raise
    else:
        raise ValueError('expected the initial rejection')
    lines = CHECK['serial_lines'](raw)
    trace = C['TRACE']['observe'](raw, {}, cpus, finished=C['EXIT'].encode())
    require(trace == dict(runs=0, tracked=0, omitted=0, pairs=[], cases={})
            and lines[-2:] == ['Keruba pairs runs=0 tracked=0 omitted=0', 'Keruba power down'],
            'expected no paired entries on the first build')
    return dict(zlib=C['observations'](lines, cpus), pair_runs=0, rejection=NO_PAIR,
                smp=C['SERVER']['shutdown'](lines[:-2] + lines[-1:], cpus))


def replay_boot(boot, raw, reference, platform, cpus, stage, label, disk):
    system = 'linux' if label == 'linux' else 'keruba'
    measured = label == 'measured' or stage == 'pilot'
    check_digest(boot['serial_sha256'])
    if system == 'linux':
        matches = REC['BANNER'].findall(raw)
        require(len(matches) == 1 and matches[0][1] == REC['REDACTION'], 'unredacted Linux build identity')
    else:
        require(digest(raw) == boot['serial_sha256'], 'Keruba serial hash changed')
    fields = CHECK['check_serial'](raw, system, cpus, True, platform=platform)
    fields.update(system=system, cpus=cpus, case=label, before=disk,
                  masked_timer=W['timer_observation'](CHECK['serial_lines'](raw)))
    if stage != 'pilot':
        fields['image'] = label
    if measured and stage == 'first':
        fields.update(first_refusal(raw, cpus))
    else:
        fields.update(C['inspect'](raw, cpus, system, measured))
    fields['warning_changes'] = C['SERVICE']['warnings'](
        fields, reference, cpus, guest=C['GUEST'], target=C['TARGET'], raw=raw)
    require(all(boot[key] == value for key, value in fields.items()), 'changed boot observations')
    require(boot.keys() == fields.keys() | {'after', 'serial_sha256', 'e2fsck'}, 'unexpected boot fields')
    check_digest(boot['after'])
    require(boot['after'] != disk and re.fullmatch(
        r'cloudimg-rootfs: \d+/65536 files \(\d+\.\d% non-contiguous\), \d+/524288 blocks', boot['e2fsck']),
        'missing written disk or e2fsck summary')
    require((fields['zlib']['zbytes0'], fields['zlib']['zbytes1']) == (1040862, 1040655),
            'compression sizes differ from the Linux reference')
    return fields


def replay(data, stage, arch, cpus, reference):
    platform = CHECK['ARM'] if arch == 'aarch64' else W['AMD']['NATIVE']
    report, consoles = data['report'], data['consoles']
    pilot = stage == 'pilot'
    labels = ['keruba'] if pilot else ['linux', 'keruba', 'measured']
    require(report['arch'] == arch == platform.machine and report['cpus'] == cpus
            and report['workload'] == ('compression-test' if pilot else 'thread-compression')
            and report['guest_sha256'] == C['sha'](C['GUEST']), 'wrong architecture, workload or guest')
    kernels = report['kernels']
    require(kernels.keys() == {'linux', *labels} and len(set(kernels.values())) == len(kernels),
            'wrong kernel controls')
    for value in (*kernels.values(), report['disk_sha256'], report['qemu_sha256']):
        check_digest(value)
    if not pilot:
        C['validate_build'](report['standard_build'], arch, kernels['keruba'])
        require(report['standard_build']['git_commit'] == STAGES[stage][0], 'wrong Server revision')
    require([b['case'] for b in report['boots']] == labels and set(consoles) == set(labels),
            'missing or repeated boot')
    for boot, label in zip(report['boots'], labels, strict=True):
        observed = replay_boot(boot, consoles[label].encode(), reference, platform, cpus,
                               stage, label, report['disk_sha256'])
    return dict(revision=STAGES[stage][0], boots=len(labels), disk=report['disk_sha256'],
                qemu=report['qemu_sha256'], linux=kernels['linux'],
                standard=None if pilot else kernels['keruba'],
                measured=kernels['keruba' if pilot else 'measured'],
                outcome=observed.get('rejection', 'pass'), pair_runs=observed['pair_runs'],
                work_overlap_ns=observed.get('work_overlap_ns'))


def matrix(root):
    references = (root / 'references.json').read_bytes()
    ref = json.loads(references)
    results = {}
    for arch in ('aarch64', 'x86_64'):
        inputs = set()
        measured = {}
        for stage, (rev, counts) in STAGES.items():
            builds = set()
            for cpus in counts:
                name = f'{stage}-{arch}-{cpus}.json.gz'
                packed = (root / name).read_bytes()
                row = replay(json.loads(gzip.decompress(packed)), stage, arch, cpus, ref[arch])
                inputs.add((row['disk'], row['qemu'], row['linux']))
                builds.add((row['standard'], row['measured']))
                require(measured.setdefault(rev, row['measured']) == row['measured'], 'changed measured image')
                results[name] = dict(sha256=digest(packed), **row)
            require(len(builds) == 1, 'different kernels across CPU counts')
        require(len(inputs) == 1, 'different reference inputs across runs')
    return dict(references_sha256=digest(references), comparisons=results)


def review(root):
    raw = (root / 'index.json').read_bytes()
    require(digest(raw) == INDEX, 'changed compression archive index')
    actual = matrix(root)
    require(json.loads(raw) == actual, 'changed compression archive')
    return actual['comparisons']


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path, nargs='?', default=ROOT)
    args = parser.parse_args()
    try:
        rows = review(args.root)
    except (ValueError, OSError, KeyError, TypeError, EOFError) as exc:
        parser.exit(1, f'compression archive: {exc}\n')
    for name, row in rows.items():
        print(f"{name} {row['outcome']} overlap_ns={row['work_overlap_ns']}")
    print(f"Reviewed {sum(row['boots'] for row in rows.values())} boots")


if __name__ == '__main__':
    main()
