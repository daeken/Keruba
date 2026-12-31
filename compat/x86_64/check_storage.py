#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build one x86-64 disk kernel and review the ext4 matrix at one to four CPUs."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor, as_completed
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DISK = runpy.run_path(str(HERE / 'check_disk.py'))
REVIEW, GATE, X86 = (DISK[name] for name in ('REVIEW', 'GATE', 'X86'))
require, sha = DISK['require'], DISK['sha']
SCHEMA = 'keruba-x86-storage/1'
CPUS = (1, 2, 3, 4)
GUEST_TIMEOUT = 120
KERNEL_ARTIFACT = Path('target/linux/image,disk/x86_64/x86_64-unknown-none/release/keruba-linux')
BUILD_FILES = ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'scripts/linux_build.sh')
BUILD_DIRS = ('.cargo', 'crates', 'kernel')
BOOT_COUNTS = {'clean': 190, 'recovery_required': 4, 'keruba': 100, 'linux': 94}
HOST_FSCK = ('volume-classic', 'vfs-modern', 'vfs-explicit-seed', 'modern-explicit-seed', 'vfs-three-groups')
HOST_CARGO = ('volume-classic', 'vfs-modern', 'vfs-explicit-seed', 'vfs-three-groups', 'checksum', 'resize')
DISK_CARGO = ('journal-orphan/orphan-interruptions.cargo.log', 'journal-recovery/checkpoint.cargo.log',
              'journal-group-recovery/checkpoint.cargo.log')


def build_inputs(root):
    """List build bytes independent of Git and any existing target directory."""
    files = {name: sha(root / name) for name in BUILD_FILES}
    for directory in BUILD_DIRS:
        for folder, subdirs, names in os.walk(root / directory):
            subdirs[:] = [name for name in subdirs if name not in {'.git', 'target', '__pycache__'}]
            for name in names:
                if name not in {'.git', '.DS_Store'} and not name.endswith('.pyc'):
                    path = Path(folder) / name
                    files[path.relative_to(root).as_posix()] = sha(path)
    return files


def fingerprints(build=None):
    matrix = GATE['fingerprint'](['compat/x86_64/check_storage.py', 'compat/x86_64/test_check_storage.py'])
    return {'build': GATE['mapping_hash'](build if build is not None else build_inputs(ROOT)),
            'disk': DISK['inputs'](), 'matrix': GATE['mapping_hash'](matrix)}


def stage_build(root, tree, inputs):
    for name in inputs:
        path = tree / name
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(root / name, path)
    require(build_inputs(tree) == inputs, 'private build sources differ from the captured inputs')


def plan(out, profile, tools, probes):
    def child(script, *args):
        return [tools['python']['path'], '-B', script, *map(str, args)]

    busybox = out / 'guestbin/busybox'
    commands = {
        'build': [tools['bash']['path'], 'scripts/linux_build.sh', '--x86_64', '--disk'],
        'native-tests': [tools['cargo']['path'], 'test', '--locked', '--offline', '-p', 'keruba-linux',
                         '--lib', '--bins', '--features', 'image,disk', '--target', profile['rust_host']],
        'fixture-tests': child('compat/ext4/test_fixture.py', '--x86_64', '--busybox', busybox, '-v'),
        'host': child('compat/ext4/test_host.py', '--x86_64', '--busybox', busybox, '--out', out / 'host'),
    }
    for cpus in CPUS:
        name = f'disk-{cpus}cpu'
        options = ['--probes', out / 'probes'] if probes else []
        commands[name] = child(
            'compat/x86_64/check_disk.py', '--out', out / name, '--kernel', out / 'kernel.Image',
            '--linux', out / 'guestbin/bzImage', '--busybox', busybox, '--qemu', tools['qemu']['path'],
            '--accel', profile['accel'], '--cpus', cpus, '--timeout', GUEST_TIMEOUT, *options,
        )
    return commands


def compact_tools(tools):
    return {name: {key: info[key] for key in ('version', 'sha256')} for name, info in tools.items()}


def manifest_digest(report):
    return sha256((json.dumps(report, sort_keys=True, indent=2) + '\n').encode()).hexdigest()


def review_host(out):
    native = (out / 'logs/native-tests.log').read_text()
    counts = REVIEW['review_native'](native)
    fixture = (out / 'logs/fixture-tests.log').read_text().replace(
        '(__main__.FixtureTests.', '(test_fixture.FixtureTests.')
    fixtures = REVIEW['review_fixture_suite'](fixture)
    require(fixtures == 7, 'missing fixture test cases')
    host = out / 'host'
    for name in HOST_FSCK:
        REVIEW['check_fsck']((host / f'{name}.e2fsck.log').read_text(), copy='./image')
    logs = tuple(host / f'{name}.cargo.log' for name in HOST_CARGO)
    require(set(host.glob('*.cargo.log')) == set(logs), 'host Cargo evidence set changed')
    return {'native_tests': counts, 'fixture_tests': fixtures, 'clean_host_filesystems': len(HOST_FSCK)}, native, logs


def review(out, report):
    require(report['schema'] == SCHEMA and report['result'] == 'pass', 'incomplete storage run')
    profile, tools = report['profile'], report['tools']
    require(profile['accel'] in ('kvm', 'tcg') and type(profile['jobs']) is int and 1 <= profile['jobs'] <= 4
            and re.fullmatch(r'x86_64-[a-z0-9_-]*linux-[a-z0-9_-]+', profile['rust_host']), 'wrong storage profile')
    release = tomllib.loads((ROOT / 'rust-toolchain.toml').read_text())['toolchain']['channel']
    require(profile['rust_release'] == release and tools['rustc']['version'].split()[:2] == ['rustc', release],
            'unpinned Rust toolchain')
    require(report['sources'] == fingerprints() and report['compiled_sources'] == report['sources']['build'],
            'storage runner or build sources changed')
    origin, build_origin = Path(report['origin']), Path(report['build_origin'])
    require(origin.is_absolute() and build_origin.is_absolute(), 'invalid recorded run paths')
    require(sha(out / 'kernel.Image') == report['kernel_sha256'], 'storage kernel changed')
    require(report['guestbin'] == {'bzImage': X86['LINUX_SHA'], 'busybox': X86['BUSYBOX_SHA']}
            and all(sha(out / 'guestbin' / name) == digest for name, digest in report['guestbin'].items()),
            'pinned storage inputs changed')
    probes = report['probes']
    require(probes == (GATE['artifact_hash'](out / 'probes') if (out / 'probes').is_dir() else None),
            'prebuilt ext4 probes changed')
    expected_tools = {'qemu', 'python', 'bash', 'cargo', 'rustc', 'e2fsck', 'debugfs', 'mke2fs', 'tune2fs'}
    require(set(tools) == expected_tools | (set() if probes else {'clang'}), 'storage tool set changed')
    for name, info in tools.items():
        require(set(info) == {'path', 'version', 'sha256'} and Path(info['path']).is_absolute()
                and info['version'].strip() and re.fullmatch('[0-9a-f]{64}', info['sha256']), f'{name} tool metadata')
    require(sha(tools['qemu']['path']) == tools['qemu']['sha256']
            and sha(sys.executable) == sha(tools['python']['path']) == tools['python']['sha256'],
            'QEMU or Python executable changed')

    commands = plan(origin, profile, tools, probes)
    require(report['checks'].keys() == commands.keys(), 'storage check set changed')
    for name, argv in commands.items():
        check = report['checks'][name]
        require(type(check['status']) is int and check['status'] == 0 and check['argv'] == argv
                and check['log_sha256'] == sha(out / 'logs' / f'{name}.log'), f'{name} execution changed')
    build_log = (out / 'logs/build.log').read_text().splitlines()
    require(build_log and build_log[-1] == str(build_origin / KERNEL_ARTIFACT), 'unexpected build artifact path')
    require(report['checks']['host']['artifacts'] == GATE['artifact_hash'](out / 'host'), 'host artifacts changed')
    host, native, shared_logs = review_host(out)

    profiles, totals = {}, Counter()
    images = {'kernel.Image': report['kernel_sha256'], 'linux.Image': X86['LINUX_SHA'], 'busybox': X86['BUSYBOX_SHA']}
    inner_tools = {name: value for name, value in compact_tools(tools).items()
                   if name in ('qemu', 'python', 'rustc', 'e2fsck', 'clang')}
    for cpus in CPUS:
        name = f'disk-{cpus}cpu'
        folder = out / name
        check = report['checks'][name]
        require(check['manifest_sha256'] == sha(folder / 'manifest.json')
                and check['review_sha256'] == sha(folder / 'review.json'), f'{name} evidence changed')
        nested = REVIEW['load'](folder / 'manifest.json')
        require(nested['cpus'] == cpus and nested['accel'] == profile['accel'] and nested['native_tools'] is True
                and nested['timeout'] == GUEST_TIMEOUT and nested['images'] == images and nested['probes'] == probes
                and nested['tools'] == inner_tools and nested['sources'] == report['sources']['disk'],
                f'{name} inputs or CPU profile changed')
        summary = DISK['review'](folder, nested)
        require(summary == REVIEW['load'](folder / 'review.json') and summary['boots'] == BOOT_COUNTS,
                f'{name} review or boot counts changed')
        logs = (*shared_logs, *(folder / path for path in DISK_CARGO))
        coverage = REVIEW['review_fixture_tests'](native, (path.read_text() for path in logs))
        totals.update(summary['boots'])
        profiles[str(cpus)] = {'boots': summary['boots'], 'fixture_passes': coverage, 'suites': summary['suites'],
                               'manifest_sha256': check['manifest_sha256'], 'review_sha256': check['review_sha256']}
    return {'schema': SCHEMA, 'sources': report['sources'], 'kernel_sha256': report['kernel_sha256'],
            'guestbin': report['guestbin'], 'probes': probes, 'accel': profile['accel'],
            'rust_host': profile['rust_host'], 'rust_release': profile['rust_release'],
            'tools': compact_tools(tools), 'host': host, 'profiles': profiles, 'totals': dict(totals),
            'manifest_sha256': manifest_digest(report)}


def prepare_tools(args, env):
    toolchain, release, host = GATE['installed_toolchain'](env)
    # Use the compiler itself for Cargo and the child reporter's executable checks.
    env['PATH'] = str(toolchain / 'bin') + os.pathsep + env['PATH']
    requested = {'qemu': (args.qemu, '--version'), 'python': (sys.executable, '-V'), 'bash': ('bash', '--version'),
                 'cargo': (str(toolchain / 'bin/cargo'), '-V'), 'rustc': (str(toolchain / 'bin/rustc'), '-V'),
                 'e2fsck': ('e2fsck', '-V'), 'mke2fs': ('mke2fs', '-V'),
                 'tune2fs': ('tune2fs', '-l'), 'debugfs': ('debugfs', '-V')}
    if not args.probes:
        requested['clang'] = ('clang', '--version')
    tools = {}
    for name, (program, flag) in requested.items():
        path = GATE['require_tool'](program, env)
        if name == 'tune2fs':
            # tune2fs has no version switch. Its banner precedes the usage line.
            result = subprocess.run([str(path), flag], env=env, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True, timeout=20)
            lines = [line for line in result.stdout.splitlines() if line.startswith('tune2fs ')]
            require(lines, 'tune2fs did not report its version')
        else:
            lines = GATE['output']([str(path), flag], env).splitlines()
            require(lines, f'{name} did not report a version')
        tools[name] = {'path': sys.executable if name == 'python' else str(path),
                       'version': lines[0], 'sha256': sha(path)}
    return tools, release, host


def capture(name, argv, cwd, out, env):
    log = out / 'logs' / f'{name}.log'
    with log.open('xb') as stream:
        status = subprocess.run(argv, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                stdout=stream, stderr=subprocess.STDOUT).returncode
    evidence = {'argv': argv, 'status': status, 'log_sha256': sha(log)}
    if status == 0 and name == 'host':
        evidence['artifacts'] = GATE['artifact_hash'](out / 'host')
    if status == 0 and name.startswith('disk-'):
        evidence.update(manifest_sha256=sha(out / name / 'manifest.json'), review_sha256=sha(out / name / 'review.json'))
    return evidence


def run(out, args):
    require(sys.platform == 'linux' and platform.machine() == 'x86_64', 'storage execution requires native x86-64 Linux')
    out.mkdir(parents=True, exist_ok=False)
    (out / 'logs').mkdir()
    report = {'schema': SCHEMA, 'result': 'incomplete', 'origin': str(out), 'checks': {}}
    save = DISK['save']
    save(out, report)
    try:
        env = dict(os.environ, LC_ALL='C', TZ='UTC', PYTHONDONTWRITEBYTECODE='1', CARGO_TERM_COLOR='never',
                   KERUBA_X86_TEST='1', RUST_MIN_STACK=str(16 << 20))
        for name in ('RUSTC', 'CARGO_BUILD_RUSTC', 'RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER',
                     'CARGO_BUILD_RUSTC_WRAPPER', 'CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER',
                     'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS', 'CARGO_BUILD_RUSTFLAGS', 'RUSTC_BOOTSTRAP'):
            require(not env.get(name), f'untracked Rust build override {name}')
        tools, release, host = prepare_tools(args, env)
        inputs = build_inputs(ROOT)
        (out / 'guestbin').mkdir()
        snapshot = GATE['snapshot']
        guests = {name: snapshot(args.guestbin.expanduser() / name, out / 'guestbin' / name, digest)
                  for name, digest in (('bzImage', X86['LINUX_SHA']), ('busybox', X86['BUSYBOX_SHA']))}
        probes = None
        if args.probes:
            (out / 'probes').mkdir()
            for probe in sorted(args.probes.expanduser().glob('*.elf')):
                snapshot(probe, out / 'probes' / probe.name)
            probes = GATE['artifact_hash'](out / 'probes')
        profile = {'accel': args.accel, 'jobs': args.jobs, 'rust_host': host, 'rust_release': release}
        report.update(profile=profile, sources=fingerprints(inputs), tools=tools, guestbin=guests, probes=probes)
        commands = plan(out, profile, tools, probes)

        def record(name, evidence):
            report['checks'][name] = evidence
            print(f'{name} {"PASS" if evidence["status"] == 0 else "FAIL"}', flush=True)
            save(out, report)

        with tempfile.TemporaryDirectory(prefix='keruba-storage-') as temp:
            scratch = Path(temp).resolve()
            tree = scratch / 'source'
            stage_build(ROOT, tree, inputs)
            report['build_origin'] = str(tree)
            report['compiled_sources'] = GATE['mapping_hash'](build_inputs(tree))
            env['CARGO_TARGET_DIR'] = str(scratch / 'host-target')
            for name in ('build', 'native-tests', 'fixture-tests', 'host'):
                evidence = capture(name, commands[name], tree if name == 'build' else ROOT, out, env)
                record(name, evidence)
                require(evidence['status'] == 0, f'{name} failed; see {out / "logs" / (name + ".log")}')
                if name == 'build':
                    report['kernel_sha256'] = snapshot(tree / KERNEL_ARTIFACT, out / 'kernel.Image')
                    require(build_inputs(tree) == inputs, 'private build sources changed during compilation')
            with ThreadPoolExecutor(max_workers=args.jobs) as workers:
                pending = {workers.submit(capture, name, commands[name], ROOT, out, env): name
                           for name in (f'disk-{n}cpu' for n in CPUS)}
                for future in as_completed(pending):
                    record(pending[future], future.result())
        require(all(check['status'] == 0 for check in report['checks'].values()), 'one or more disk profiles failed')
        report['result'] = 'pass'
        summary = review(out, report)
        (out / 'review.json').write_text(json.dumps(summary, sort_keys=True, indent=2) + '\n')
        save(out, report)
        return summary
    except (OSError, ValueError, KeyError, RuntimeError, TypeError, IndexError, subprocess.SubprocessError):
        report['result'] = 'failed'
        save(out, report)
        raise


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--out', type=Path, help='new evidence directory')
    mode.add_argument('--review', type=Path, help='review existing evidence without booting')
    parser.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    parser.add_argument('--accel', choices=('kvm', 'tcg'), default='kvm')
    parser.add_argument('--guestbin', type=Path, default=X86['GUESTBIN'])
    parser.add_argument('--probes', type=Path, help='prebuilt native ext4 ELF directory')
    parser.add_argument('--jobs', type=int, choices=CPUS, default=1, help='simultaneous CPU profiles')
    args = parser.parse_args(argv)
    try:
        out = (args.review or args.out).expanduser().resolve()
        if args.review:
            summary = review(out, REVIEW['load'](out / 'manifest.json'))
            require(summary['manifest_sha256'] == sha(out / 'manifest.json')
                    and summary == REVIEW['load'](out / 'review.json'), 'storage review summary changed')
        else:
            summary = run(out, args)
    except (OSError, ValueError, KeyError, TypeError, IndexError, RuntimeError, subprocess.SubprocessError) as error:
        parser.exit(1, f'x86-64 storage check failed: {error}\n')
    print(json.dumps(summary['totals'], sort_keys=True))


if __name__ == '__main__':
    main()
