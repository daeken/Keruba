#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Rebuild the first LTP profile's side-by-side history from the original consoles."""
import argparse
from collections import Counter
import csv
from datetime import datetime
import io
import json
import lzma
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
R = runpy.run_path(str(HERE / 'record.py'))
require, read, sha = (R[key] for key in ('require', 'read', 'sha'))
ARCHES, SLOTS, TESTS = (R[key] for key in ('ARCHES', 'SLOTS', 'TESTS'))
ROOT = HERE.parent / 'results/ltp-20260930'
PHASES = ('first', 'meminfo', 'after', 'repeat')
FIRST_SHA = '52763551001265c5f6ada460908d6f9fdf269eee28cf800f75686ac0d67d0a48'


def observations(directory, arch, system):
    # The old API emits individual results but no Summary. Count its TPASS
    # lines too, without fabricating five counters for those programs.
    data = lzma.decompress((directory / f'{arch}-{system}.json.xz').read_bytes())
    result, starts = {}, {}
    for row in json.loads(data):
        obs = row['capture']['observation']
        name = obs['id']
        starts[name] = datetime.fromisoformat(row['capture']['started'])
        lines = R['messages'](R['unpack'](row['serial']), name)
        # Compare the source line (old API: test and subtest number)
        # as well as the verdict. The message body can contain a PID,
        # inode, temporary directory name or timestamp from this boot.
        sites = tuple(hit[0] for line in lines
                      if (hit := re.match(r'^.*?\b(?:TPASS|TCONF)\b', line)))
        passed = sum(site.endswith('TPASS') for site in sites)
        result[name] = (obs['outcome'], obs['exit'], obs['counts'], passed, sites)
    return result, starts


def inputs(directory):
    manifest = directory / 'manifest.json'
    if directory.name == 'first':
        require(sha(manifest) == FIRST_SHA, 'first-run manifest changed')
    R['review'](directory)
    header = read(manifest)
    cases, starts = {}, {}
    for pair in SLOTS:
        cases[pair], starts[pair] = observations(directory, *pair)
    return header['platforms'], cases, starts


def check_pair(runs, arch):
    original = runs['first'][0][arch]
    reference = runs['first'][1][arch, 'linux']
    settings = ('cpus', 'memory_mib', 'qemu_sha256', 'qemu_version', 'timeout')
    for phase, (machines, cases, _) in runs.items():
        machine = machines[arch]
        require(machine['fixture'] == original['fixture'], f'{phase}: changed {arch} fixture')
        for key in settings:
            require(machine['kernels']['linux'][key] == original['kernels']['linux'][key],
                    f'{phase}: changed {arch} {key}')
        require(cases[arch, 'linux'] == reference, f'{phase}: changed {arch} Linux behavior')
    if 'repeat' in runs:
        check_repeat(runs['after'], runs['repeat'], arch)


def check_repeat(original, repeated, arch):
    for system in R['SYSTEMS']:
        kernels = [r[0][arch]['kernels'][system] for r in (original, repeated)]
        require(all(kernels[0][k] == kernels[1][k] for k in ('kernel_sha256', 'revision')),
                f'{arch} {system}: different repeat kernel')
        before, after = (r[2][arch, system] for r in (original, repeated))
        for name in TESTS:
            require(after[name] > before[name], f'{arch} {system} {name}: reused attempt in repeat')


def check_baseline(path):
    """Verify a new capture of the pre-fix kernels, including the old setup errors."""
    first = ROOT / 'first'
    runs = {'first': inputs(first), 'rebuilt': inputs(path)}
    for arch in ARCHES:
        check_pair(runs, arch)
        check_repeat(runs['first'], runs['rebuilt'], arch)
        pair = arch, 'keruba'
        for name in TESTS:
            require(runs['first'][1][pair][name] == runs['rebuilt'][1][pair][name],
                    f'{arch} {name}: different baseline result')
    # The replayed table includes the original diagnostic text for broken cases.
    require((first / 'cases.csv').read_bytes() == (path / 'cases.csv').read_bytes(),
            'changed first-run diagnostics')


def summary(runs, arch):
    reference = runs['first'][1][arch, 'linux']
    eligible = [name for name, obs in reference.items() if obs[0] == 'pass']
    skipped = [name for name, obs in reference.items() if obs[0] == 'skip']
    require(len(eligible) + len(skipped) == len(TESTS), 'unusable reference')
    measures = {}
    for phase, (machines, cases, _) in runs.items():
        current = cases[arch, 'keruba']
        different = [name for name in eligible if current[name] != reference[name]]
        measures[phase] = {
            'revision': machines[arch]['kernels']['keruba']['revision'],
            'commands': dict(Counter(row[0] for row in current.values())),
            'match': len(eligible) - len(different),
            'different': different,
            'skips_differ': [name for name in skipped if current[name] != reference[name]],
            'tpass_lines': sum(row[3] for row in current.values()),
        }
    return {'reference_passed': len(eligible), 'reference_skipped': skipped,
            'reference_tpass_lines': sum(row[3] for row in reference.values()), 'keruba': measures}


def compare(root):
    runs = {p: inputs(root / p) for p in PHASES}
    for arch in ARCHES:
        check_pair(runs, arch)
    stream = io.StringIO()
    writer = csv.writer(stream, lineterminator='\n')
    columns = ('linux', *PHASES)
    writer.writerow(['id', 'surface', *(f'{a}_{p}' for a in ARCHES for p in columns)])
    for name, test in TESTS.items():
        row = [name, test['surface']]
        for arch in ARCHES:
            row.append(runs['first'][1][arch, 'linux'][name][0])
            row.extend(runs[p][1][arch, 'keruba'][name][0] for p in PHASES)
        writer.writerow(row)
    csv_bytes = stream.getvalue().encode('utf-8')
    report = {'schema': 'keruba-ltp-history/1', 'commands': len(TESTS),
              'manifests': {p: sha(root / p / 'manifest.json') for p in PHASES},
              'history_sha256': R['digest'](csv_bytes),
              'architectures': {a: summary(runs, a) for a in ARCHES}}
    return report, csv_bytes


def publish(root, save=False):
    report, table = compare(root)
    artifacts = {root / 'history.csv': table, root / 'history.json': R['dump'](report)}
    if save:
        require(not any(path.exists() for path in artifacts), 'refusing to replace existing history')
        for path, data in artifacts.items():
            with path.open('xb') as stream:
                stream.write(data)
    for path, data in artifacts.items():
        require(path.read_bytes() == data, f'changed history in {path.name}')
    return report


def check_candidate(path):
    """Compare a new Keruba run with the frozen profile's Linux behavior."""
    runs = {'first': inputs(ROOT / 'first'), 'candidate': inputs(path)}
    ok = True
    for arch in ARCHES:
        check_pair(runs, arch)
        record = summary(runs, arch)
        current = record['keruba']['candidate']
        print(f"{arch} {current['match']}/{record['reference_passed']} comparable commands match")
        if current['different']:
            print('  Differences in', ', '.join(current['different']))
            ok = False
        if current['skips_differ']:
            print('  Changed Linux configuration skips in', ', '.join(current['skips_differ']))
            ok = False
    return ok


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument('--save', action='store_true', help='write the comparison once')
    action.add_argument('--check', type=Path, help='compare a new record against the original Linux results')
    action.add_argument('--baseline', type=Path, help='verify a new reproduction of the first run')
    args = parser.parse_args()
    try:
        if args.baseline:
            check_baseline(args.baseline)
            print(f'First run reproduced on both architectures ({len(TESTS)} commands each)')
            return
        if args.check:
            if not check_candidate(args.check):
                parser.exit(1, 'LTP comparison differs from the reference\n')
            return
        report = publish(ROOT, args.save)
    except (ValueError, KeyError, TypeError, OSError, lzma.LZMAError) as exc:
        parser.exit(1, f'LTP comparison error: {exc}\n')
    for arch, record in report['architectures'].items():
        print(arch, 'eligible', record['reference_passed'],
              *(f"{k}={v['match']}" for k, v in record['keruba'].items()))


if __name__ == '__main__':
    main()
