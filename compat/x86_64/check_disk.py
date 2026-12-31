#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run and review all x86-64 ext4 guest cases from the shared disk plan."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
REVIEW = runpy.run_path(str(ROOT / 'compat/review-disk-check.py'))
GATE = REVIEW['GATE']
X86 = REVIEW['DRIVER']['X86']
sha, require = GATE['sha'], REVIEW['require']
SCHEMA = 'keruba-x86-disk/2'
NATIVE = sys.platform == 'linux'


def guest_plan(cpus, timeout):
    # The shared plan also contains native Rust and formatter tests. This
    # runner counts guest boots only and uses the same case eligibility.
    for item in GATE['plan'](GATE['PROFILES'], cpus, timeout):
        if item['status'] == 'planned' and '--kernel' in item.get('command', []):
            yield item


def inputs():
    harness = GATE['harness_inputs']()
    harness.update(GATE['fingerprint'](['compat/x86_64/check_disk.py', 'compat/x86_64/ext4/*',
                                        'compat/review-disk-check.py']))
    return {'kernel_sources': GATE['mapping_hash'](GATE['source_inputs']()),
            'test_sources': GATE['mapping_hash'](harness)}


def save(out, report):
    tmp = out / 'manifest.tmp'
    tmp.write_text(json.dumps(report, sort_keys=True, indent=2) + '\n')
    tmp.replace(out / 'manifest.json')


def review(out, report):
    require(report['schema'] == SCHEMA and report['result'] == 'pass', 'incomplete disk run')
    cpus = report['cpus']
    require(type(cpus) is int and 1 <= cpus <= 4 and report['accel'] in ('kvm', 'tcg'), 'profile')
    require(type(report['native_tools']) is bool, 'formatter profile')
    require(type(report['timeout']) is int and report['timeout'] > 0, 'invalid guest timeout')
    profile = REVIEW['X86Profile'](report['accel'], report['native_tools'])
    require(isinstance(report['clang'], str) and report['clang'], 'compiler name')
    tools = report['tools']
    needed = {'qemu', 'python', 'rustc', 'e2fsck' if profile.native_tools else 'docker'}
    if report['probes'] is None:
        needed.add('clang')
    require(set(tools) == needed, 'tool set')
    for tool, info in tools.items():
        require(set(info) == {'version', 'sha256'} and isinstance(info['version'], str)
                and info['version'].strip() and re.fullmatch(r'[0-9a-f]{64}', info['sha256']),
                f'{tool} metadata')
    require(sha(Path(sys.executable)) == tools['python']['sha256'], 'Python executable changed')
    require(report['sources'] == inputs(), 'disk runner or sources changed')
    hashes = report['images']
    require(hashes['linux.Image'] == X86['LINUX_SHA'] and hashes['busybox'] == X86['BUSYBOX_SHA'],
            'unexpected x86-64 reference inputs')
    require(set(hashes) == {'kernel.Image', 'linux.Image', 'busybox'}, 'image set')
    for file, digest in hashes.items():
        require(sha(out / file) == digest, f'{file} changed')
    expected = {item['name']: item for item in guest_plan(cpus, report['timeout'])}
    require(sorted(expected) == sorted(report['suites']), 'disk suite set')
    probe_dir = out / 'probes'
    require(report['probes'] == (GATE['artifact_hash'](probe_dir) if probe_dir.is_dir() else None),
            'probe artifacts changed')
    counts = Counter()
    facts = {}
    origins = set()
    for name in expected:
        suite = report['suites'][name]
        require(suite['status'] == 0 and suite['log'] == sha(out / 'logs' / (name + '.log')),
                f'{name} did not complete')
        require(suite['artifacts'] == GATE['artifact_hash'](out / name), f'{name} evidence changed')
        observed, facts[name] = REVIEW['review_suite'](
            out / name, cpus, (out / 'busybox').stat().st_size, origins, x86=profile)
        counts.update(observed)
    require(counts == Counter(clean=190, recovery_required=4, keruba=100, linux=94),
            'unexpected ext4 boot coverage')
    # Use the original paths from the nested QEMU records so an evidence
    # directory can be moved without rewriting the recorded commands.
    require(len(origins) == 1, 'missing or inconsistent boot origins')
    base, qemu = origins.pop()
    require(sha(Path(qemu)) == tools['qemu']['sha256'], 'QEMU executable changed')
    args = argparse.Namespace(clang=report['clang'], accel=profile.accel, probes=report['probes'] is not None)
    for name, item in expected.items():
        require(report['suites'][name]['argv'] == command(item, args, Path(base), qemu),
                f'{name} suite command changed')
    return {'schema': SCHEMA, 'cpus': cpus, 'accel': profile.accel, 'tools': report['tools'],
            'hashes': hashes, 'sources': report['sources'], 'boots': dict(counts), 'suites': facts}


def command(item, args, out, qemu):
    subst = {'$KERNEL': out / 'kernel.Image', '$LINUX_IMAGE': out / 'linux.Image',
             '$QEMU': qemu, '$PYTHON': sys.executable, '$CLANG': args.clang}
    cmd = [str(subst.get(arg, arg)) if not arg.startswith('$OUT/') else str(out / arg[5:])
           for arg in item['command']]
    cmd.extend(['--x86_64', '--accel', args.accel, '--busybox', str(out / 'busybox')])
    if args.probes and '--clang' in cmd:
        cmd.extend(['--probes', str(out / 'probes')])
    return cmd


def run(out, args):
    out.mkdir(parents=True, exist_ok=False)
    (out / 'logs').mkdir()
    tools = {}
    programs = [('qemu', args.qemu, '--version'), ('rustc', 'rustc', '-V'), ('python', sys.executable, '-V'),
                ('e2fsck', 'e2fsck', '-V') if NATIVE else ('docker', 'docker', '--version')]
    if not args.probes:
        programs.append(('clang', args.clang, '--version'))
    for name, program, switch in programs:
        path = GATE['require_tool'](program)
        tools[name] = {'sha256': sha(path), 'version': GATE['output']([str(path), switch], os.environ).splitlines()[0]}
    qemu = GATE['require_tool'](args.qemu)
    snapshot = GATE['snapshot']
    images = {'kernel.Image': snapshot(args.kernel, out / 'kernel.Image'),
              'linux.Image': snapshot(args.linux, out / 'linux.Image', X86['LINUX_SHA']),
              'busybox': snapshot(args.busybox, out / 'busybox', X86['BUSYBOX_SHA'])}
    probes = None
    if args.probes:
        folder = out / 'probes'
        folder.mkdir()
        for source in sorted(args.probes.glob('*.elf')):
            snapshot(source, folder / source.name)
        probes = GATE['artifact_hash'](folder)
    report = {'schema': SCHEMA, 'result': 'incomplete', 'cpus': args.cpus, 'accel': args.accel,
              'clang': args.clang, 'native_tools': NATIVE, 'tools': tools, 'sources': inputs(), 'timeout': args.timeout,
              'images': images, 'probes': probes, 'suites': {}}
    save(out, report)
    env = dict(os.environ, KERUBA_X86_TEST='1', LC_ALL='C', TZ='UTC', PYTHONDONTWRITEBYTECODE='1',
               RUST_MIN_STACK=str(16 << 20))
    failures = []
    for item in guest_plan(args.cpus, args.timeout):
        name = item['name']
        cmd = command(item, args, out, qemu)
        log = out / item['log']
        with log.open('xb') as stream:
            status = subprocess.run(cmd, cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                                    stdout=stream, stderr=subprocess.STDOUT).returncode
        record = {'argv': cmd, 'status': status, 'log': sha(log)}
        if status == 0:
            record['artifacts'] = GATE['artifact_hash'](out / name)
        else:
            failures.append(name)
        print(f'{name} {"PASS" if status == 0 else "FAIL"}', flush=True)
        report['suites'][name] = record
        save(out, report)
    if failures:
        report['result'] = 'failed'
        save(out, report)
        raise ValueError('failed suites ' + ', '.join(failures))
    require(sha(qemu) == tools['qemu']['sha256'], 'QEMU executable changed')
    report['result'] = 'pass'
    summary = review(out, report)
    save(out, report)
    (out / 'review.json').write_text(json.dumps(summary, sort_keys=True, indent=2) + '\n')
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--out', type=Path, help='new evidence directory')
    mode.add_argument('--review', type=Path, help='validate an existing run')
    parser.add_argument('--kernel', type=Path, help='Keruba PVH ELF built with --x86_64 --disk')
    parser.add_argument('--linux', type=Path, default=X86['GUESTBIN'] / 'bzImage')
    parser.add_argument('--busybox', type=Path, default=X86['GUESTBIN'] / 'busybox')
    parser.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    parser.add_argument('--accel', choices=('kvm', 'tcg'), default=X86['DEFAULT_ACCEL'])
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--timeout', type=int, default=120, help='seconds per guest')
    parser.add_argument('--clang', default='clang')
    parser.add_argument('--probes', type=Path, help='directory of prebuilt x86-64 ext4 ELFs')
    args = parser.parse_args()
    if args.out and (not args.kernel or args.timeout <= 0):
        parser.error('a run needs --kernel and a positive timeout')
    try:
        if args.review:
            folder = args.review.expanduser().resolve(strict=True)
            summary = review(folder, REVIEW['load'](folder / 'manifest.json'))
            require(summary == REVIEW['load'](folder / 'review.json'), 'review summary changed')
        else:
            summary = run(args.out.expanduser().resolve(), args)
    except (OSError, ValueError, KeyError, IndexError, TypeError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f'x86-64 disk check failed: {error}\n')
    print(json.dumps(summary['boots'], sort_keys=True))


if __name__ == '__main__':
    main()
