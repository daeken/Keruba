#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Publish or replay lossless, path-independent records of paired LTP guest boots."""
import argparse
import base64
from collections import Counter
import csv
import hashlib
import io
import json
import lzma
from pathlib import Path
import re
import runpy
import sys
import tempfile

HERE = Path(__file__).resolve().parent
RUN = runpy.run_path(str(HERE / 'run.py'))
F, require, sha, read = (RUN[name] for name in ('F', 'require', 'sha', 'read'))
ARCHES, SYSTEMS = tuple(F['ARCHES']), RUN['SYSTEMS']
SCHEMA = 'keruba-ltp-pair/1'
SLOTS = tuple((a, s) for a in ARCHES for s in SYSTEMS)
OUTCOMES = ('pass', 'fail', 'broken', 'skip', 'partial', 'warning', 'signal', 'timeout', 'guest', 'harness')
TESTS = F['catalog']()


def dump(data):
    return (json.dumps(data, sort_keys=True, indent=2) + '\n').encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def pack(data):
    return base64.b64encode(data).decode('ascii')


def unpack(data):
    return base64.b64decode(data, validate=True)


def messages(raw, key):
    log = RUN['clean'](raw)
    before, started, tail = log.partition('K-LTP begin ' + key + '\n')
    if not started:
        return before.strip().splitlines()[-1:] or ['no serial output']
    return tail.partition('K-LTP end ' + key + ' ')[0].strip().splitlines()


def detail(raw, obs):
    if obs['outcome'] == 'pass':
        return ''
    lines = messages(raw, obs['id'])
    for line in lines:
        if re.search(r'\b(TBROK|TFAIL|TWARN|TCONF)\b', line):
            return line
    return lines[-1] if lines else '(no test output)'


def template(arch, name):
    # Launches in the private capture were checked against the exact local
    # argv. Replace only the three host paths in the public command.
    return RUN['command'](arch, '<qemu>', '<kernel>', Path('/guest/root.img'), name)


def portable(source, arch, system):
    machine = read(source / 'machine.json')
    require((machine['arch'], machine['system']) == (arch, system), f'wrong run for {arch} {system}')
    require(RUN['inspect'](source) == read(source / 'result.json'), f'changed result in {source}')
    require(machine['cpus'] == 1 and machine['memory_mib'] == 512, 'unexpected machine')
    meta = {key: machine[key] for key in ('arch', 'system', 'revision', 'kernel_sha256', 'qemu_version',
                                         'qemu_sha256', 'cpus', 'memory_mib', 'timeout')}
    meta['raw_result_sha256'] = sha(source / 'result.json')
    meta['raw_manifest_sha256'] = sha(source / 'machine.json')
    captures = []
    for name in TESTS:
        case = source / name
        data = read(case / 'capture.json')
        captures.append({'capture': data, 'command': template(arch, name),
                         'serial': pack((case / 'serial.bin').read_bytes()),
                         'stderr': pack((case / 'stderr.bin').read_bytes())})
    return meta, machine['fixture'], lzma.compress(dump(captures), preset=6)


def replay(machine, fixture, captures):
    arch, system = machine['arch'], machine['system']
    require([row['capture']['id'] for row in captures] == list(TESTS), 'missing, duplicated or reordered boot')
    if system == 'linux':
        require(machine['kernel_sha256'] == RUN['REFERENCE_SHA'][arch], 'unexpected Linux digest')
    results = {}
    for row in captures:
        capture = row['capture']
        key = capture['id']
        require(capture['before'] == fixture['disk_sha256'], f'wrong input disk for {key}')
        require(row['command'] == template(arch, key), f'wrong launch for {key}')
        raw = unpack(row['serial'])
        obs = RUN['observe'](raw, unpack(row['stderr']), capture['status'], capture['timeout'], system, arch, key)
        require(capture['observation'] == obs, f'changed evidence for {key}')
        results[key] = {**obs, 'diagnostic': detail(raw, obs)}
    return results


def totals(observations):
    counts = Counter(row['outcome'] for row in observations.values())
    return {k: counts[k] for k in OUTCOMES}


def comparison(linux, keruba):
    if linux['outcome'] != 'pass':
        return 'reference-' + linux['outcome']
    if keruba['outcome'] != 'pass':
        return 'keruba-' + keruba['outcome']
    if linux['counts'] != keruba['counts']:
        return 'different-counts'
    return 'both-pass'


def report(results):
    summary = {}
    stream = io.StringIO()
    writer = csv.writer(stream, lineterminator='\n')
    details = ['outcome', 'exit', *RUN['COUNTERS'], 'diagnostic']
    writer.writerow(['architecture', 'id', 'surface', 'comparison',
                     *(s + '_' + k for s in SYSTEMS for k in details)])
    for arch in ARCHES:
        linux, keruba = (results[arch, system] for system in SYSTEMS)
        groups = Counter()
        for name, test in TESTS.items():
            label = comparison(linux[name], keruba[name])
            groups[label] += 1
            values = [arch, name, test['surface'], label]
            for row in (linux[name], keruba[name]):
                values.extend([row['outcome'], row['exit'], *(row['counts'].get(k) for k in RUN['COUNTERS']),
                               row['diagnostic']])
            writer.writerow(values)
        summary[arch] = {'linux': totals(linux), 'keruba': totals(keruba), 'comparison': dict(groups)}
    return summary, stream.getvalue().encode('utf-8')


def validate(header, results):
    require(header['schema'] == SCHEMA and header['tests'] == list(TESTS.values()), 'changed test list')
    revisions = set()
    for arch in ARCHES:
        group = header['platforms'][arch]
        require(all(group['fixture'][key] == value for key, value in F['recipe'](arch).items()),
                f'{arch} input provenance changed')
        artifacts = group['fixture']['artifacts']
        require(set(artifacts) == {'config.h', *('bin/' + name for name in TESTS)}, 'wrong list of binaries')
        images = group['kernels']
        require(images['linux']['revision'] == RUN['VERSION']['linux'], 'unexpected Linux revision')
        revisions.add(images['keruba']['revision'])
        for key in ['qemu_version', 'qemu_sha256', 'cpus', 'memory_mib', 'timeout']:
            require(images['linux'][key] == images['keruba'][key], f'mismatched {key} for {arch}')
        for system in SYSTEMS:
            machine = images[system]
            for key in ['kernel_sha256', 'qemu_sha256', 'raw_result_sha256', 'raw_manifest_sha256']:
                require(re.fullmatch('[0-9a-f]{64}', machine[key]), f'invalid digest for {key}')
            require(machine['cpus'] == 1 and machine['memory_mib'] == 512 and machine['timeout'] > 0,
                    'unexpected test environment')
            require((machine['arch'], machine['system']) == (arch, system), 'swapped machine metadata')
            require(len(results[arch, system]) == len(TESTS), 'incomplete capture')
    require(len(revisions) == 1 and re.fullmatch('[0-9a-f]{40}', revisions.pop()), 'different kernel revisions')


def save(out, inputs):
    require(not out.exists(), f'will not replace existing evidence: {out}')
    header = {'schema': SCHEMA, 'tests': list(TESTS.values()), 'platforms': {}}
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        directory = Path(tmp) / 'record'
        directory.mkdir(mode=0o700)
        for (arch, system), source in zip(SLOTS, inputs, strict=True):
            machine, fixture, data = portable(source, arch, system)
            group = header['platforms'].setdefault(arch, {'fixture': fixture, 'kernels': {}})
            require(group['fixture'] == fixture, f'the {arch} kernels used different fixtures')
            machine['capture_sha256'] = digest(data)
            group['kernels'][system] = machine
            (directory / f'{arch}-{system}.json.xz').write_bytes(data)
        results = decode(directory, header)
        summary, cases = report(results)
        header.update(summary=summary, cases_sha256=digest(cases))
        (directory / 'cases.csv').write_bytes(cases)
        (directory / 'manifest.json').write_bytes(dump(header))
        review(directory)
        directory.rename(out)


def decode(out, header):
    results = {}
    for arch, system in SLOTS:
        group = header['platforms'][arch]
        machine = group['kernels'][system]
        data = (out / f'{arch}-{system}.json.xz').read_bytes()
        require(digest(data) == machine['capture_sha256'], f'changed {arch} {system} capture')
        results[arch, system] = replay(machine, group['fixture'], json.loads(lzma.decompress(data)))
    validate(header, results)
    return results


def review(out):
    header = read(out / 'manifest.json')
    results = decode(out, header)
    summary, cases = report(results)
    require(cases == (out / 'cases.csv').read_bytes() and digest(cases) == header['cases_sha256'],
            'changed per-command table')
    require(header['summary'] == summary, 'changed summary')
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path, help='new record directory, or existing record to review')
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument('--review', action='store_true', help='replay all saved serial data and status')
    action.add_argument('--capture', nargs=4, type=Path, metavar=('ARM_LINUX', 'ARM_KERUBA', 'X86_LINUX', 'X86_KERUBA'))
    action.add_argument('--show', nargs=3, metavar=('ARCH', 'SYSTEM', 'TEST'), help='print an original console log')
    args = parser.parse_args()
    try:
        if args.capture:
            save(args.out, args.capture)
        summary = review(args.out)
        if args.show:
            arch, system, name = args.show
            require((arch, system) in SLOTS and name in TESTS, 'unknown architecture, system or ID')
            rows = json.loads(lzma.decompress((args.out / f'{arch}-{system}.json.xz').read_bytes()))
            row = next(r for r in rows if r['capture']['id'] == name)
            sys.stdout.buffer.write(unpack(row['serial']))
            sys.stderr.buffer.write(unpack(row['stderr']))
        else:
            print(json.dumps(summary, sort_keys=True, indent=2))
    except (ValueError, KeyError, TypeError, OSError, lzma.LZMAError) as exc:
        parser.exit(1, f'LTP evidence error: {exc}\n')


if __name__ == '__main__':
    main()
