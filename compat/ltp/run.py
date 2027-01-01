#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run one reviewed LTP command per fresh offline Ubuntu VM and retain every attempt."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from collections import Counter
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
F = runpy.run_path(str(HERE / 'fixture.py'))
sha, require, write_json = (F[x] for x in ('sha', 'require', 'write_json'))
ARM = runpy.run_path(str(HERE.parent / 'ubuntu/console.py'))
X86 = runpy.run_path(str(HERE.parent / 'x86_64/ubuntu/boot.py'))
SCHEMA = 'keruba-ltp-capture/1'
ARCHES = F['ARCHES']
SYSTEMS = ('linux', 'keruba')
REFERENCE_SHA = {'aarch64': ARM['REF'].LINUX_IMAGE_SHA, 'x86_64': X86['BASE']['LINUX_SHA']}
VERSION = {'linux': ARM['REF'].LINUX_VERSION, 'keruba': ARM['KERUBA_RELEASE']}
COUNTERS = ('passed', 'failed', 'broken', 'skipped', 'warnings')
# The independent exit flags are defined in LTP include/tst_res_flags.h.
FAIL, BROK, WARN, CONF = 1, 2, 4, 32
SUMMARY = re.compile(r'(?m)^Summary:\n' + '\n'.join(field + r'\s+(\d+)' for field in COUNTERS) + '$')
SIGNAL = re.compile(r'\b(TPASS|TFAIL|TBROK|TWARN|TCONF)\b')
PANIC = ('Kernel panic', 'panicked at', 'Keruba boot refused', 'Keruba disk shutdown errno', 'Keruba block timeout',
         'Oops:', ' BUG: ', 'EXT4-fs error')


def clean(raw):
    return raw.decode('utf-8', errors='replace').replace('\r', '')


def classify(body, rc):
    """Preserve subtest totals independently of the per-command verdict."""
    summaries = SUMMARY.findall(body)
    counts = dict(zip(COUNTERS, map(int, summaries[0]))) if len(summaries) == 1 else {}
    labels = set(SIGNAL.findall(body))
    if rc is None or len(summaries) > 1 or ('Summary:' in body and not counts):
        return 'harness', counts
    if rc >= 128 or rc in (126, 127):
        return ('signal' if rc >= 128 else 'harness'), counts
    if rc & ~(FAIL | BROK | WARN | CONF):
        return 'harness', counts
    if rc & BROK or counts.get('broken') or 'TBROK' in labels:
        return 'broken', counts
    if rc & FAIL or counts.get('failed') or 'TFAIL' in labels:
        return 'fail', counts
    if rc & WARN or counts.get('warnings') or 'TWARN' in labels:
        return 'warning', counts
    passed = counts.get('passed', 0) if counts else 'TPASS' in labels
    if rc & CONF or counts.get('skipped') or 'TCONF' in labels:
        return ('partial' if passed else 'skip'), counts
    if rc == 0 and passed:
        return 'pass', counts
    return 'harness', counts


def observe(raw, err, status, timeout, system, arch, name):
    log = clean(raw)
    start = f'K-LTP begin {name}\n'
    end = rf'(?m)^K-LTP end {name} (\d+)$'
    before, found, rest = log.partition(start)
    matches = list(re.finditer(end, rest))
    code = int(matches[0][1]) if len(matches) == 1 else None
    body = rest[:matches[0].start()] if matches else rest
    outcome, counts = classify(body, code)
    if timeout:
        outcome = 'timeout'
    elif status != 0 or err:
        outcome = 'harness'
    elif any(marker in log for marker in PANIC):
        outcome = 'guest'
    elif not found or log.count(start) != 1 or len(matches) != 1:
        outcome = 'harness'
    else:
        after = rest[matches[0].end():]
        identity = f'K-LTP system Linux {VERSION[system]} {arch}'
        if system == 'linux':
            trusted = (f'Linux version {VERSION[system]} ' in before and
                       'Run /sbin/init as init process' in before and 'reboot: Power down' in after)
        else:
            level = 'CPL3' if arch == 'x86_64' else 'EL0'
            trusted = (f'Keruba {level} /sbin/init entry=' in before and
                       'Keruba power down' in after and 'Keruba SMP online=' not in before)
        if not (trusted and before.splitlines().count(identity) == 1 and
                before.splitlines().count('K-LTP mounts proc tmpfs') == 1):
            outcome = 'harness'
    return {'id': name, 'outcome': outcome, 'exit': code, 'counts': counts,
            'serial_sha256': hashlib.sha256(raw).hexdigest(), 'stderr_sha256': hashlib.sha256(err).hexdigest()}


def command(arch, qemu, kernel, disk, name):
    require(name in F['catalog'](), 'command is outside the reviewed list')
    if arch == 'aarch64':
        argv = ARM['command'](qemu, kernel, disk, 1)
    else:
        argv = X86['BASE']['command'](qemu, kernel, disk, 1)
    option = argv.index('-append') + 1
    argv[option] = argv[option].replace(' quiet ', ' ') + f' keruba.ltp={name}'
    require(any('restrict=on' in arg for arg in argv) and not any('hostfwd' in arg for arg in argv),
            'expected an isolated guest without port forwarding')
    return argv


def time_string():
    return datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='milliseconds')


def read(path):
    return json.loads(path.read_text())


def case_result(case, name, machine):
    meta = read(case / 'capture.json')
    require(meta['id'] == name and meta['before'] == machine['fixture']['disk_sha256'], 'wrong input disk or ID')
    raw = (case / 'serial.bin').read_bytes()
    err = (case / 'stderr.bin').read_bytes()
    result = observe(raw, err, meta['status'], meta['timeout'], machine['system'], machine['arch'], name)
    require(meta['observation'] == result, f'changed observation for {name}')
    require(read(case / 'command.json') == command(machine['arch'], machine['qemu'], machine['kernel'],
            Path(machine['directory']) / name / 'root.img', name), f'changed launch for {name}')
    return result


def launch(out, machine, name, resume):
    case = out / name
    if resume and case.exists():
        require((case / 'capture.json').is_file(), f'incomplete attempt at {case}, refusing to overwrite it')
        return case_result(case, name, machine)
    case.mkdir(mode=0o700)
    disk = case / 'root.img'
    # The runner only boots private copies. The immutable input and terminal
    # transcript remain available after the transient work disk is removed.
    F['CLOUD']['_copy_file'](Path(machine['disk']), disk)
    before = sha(disk)
    require(before == machine['fixture']['disk_sha256'], 'work disk differs from the pinned input')
    argv = command(machine['arch'], machine['qemu'], machine['kernel'], disk, name)
    write_json(case / 'command.json', argv)
    started = time_string()
    begin = time.monotonic()
    timed_out = False
    with (case / 'serial.bin').open('xb') as serial, (case / 'stderr.bin').open('xb') as diagnostics:
        try:
            status = subprocess.run(argv, cwd=case, stdin=subprocess.DEVNULL, stdout=serial, stderr=diagnostics,
                                    timeout=machine['timeout']).returncode
        except subprocess.TimeoutExpired:
            timed_out, status = True, None
    elapsed = round(time.monotonic() - begin, 3)
    raw, err = (case / 'serial.bin').read_bytes(), (case / 'stderr.bin').read_bytes()
    observation = observe(raw, err, status, timed_out, machine['system'], machine['arch'], name)
    write_json(case / 'capture.json', {'id': name, 'started': started, 'duration': elapsed,
               'before': before, 'after': sha(disk), 'timeout': timed_out, 'status': status,
               'observation': observation})
    disk.unlink()
    print(f'{name} {observation["outcome"]} exit={observation["exit"]} {elapsed}s', flush=True)
    return observation


def inspect(out):
    """Reclassify retained captures without booting a guest."""
    machine = read(out / 'machine.json')
    require(machine['schema'] == SCHEMA and machine['arch'] in ARCHES and machine['system'] in SYSTEMS,
            'unexpected capture schema or platform')
    require(machine['cases'] == list(F['catalog']()), 'review list changed')
    require(all(machine['fixture'].get(key) == expected for key, expected in F['recipe'](machine['arch']).items()),
            'changed profile inputs')
    if machine['system'] == 'linux':
        require(machine['kernel_sha256'] == REFERENCE_SHA[machine['arch']], 'wrong Linux reference')
    cases = [case_result(out / name, name, machine) for name in machine['cases']]
    return {'observations': cases, 'totals': dict(Counter(row['outcome'] for row in cases)),
            'machine_sha256': sha(out / 'machine.json')}


def profile(args, out):
    arch, system = args.arch, args.system
    fixture = args.fixture.expanduser().resolve(strict=True)
    info = read(fixture / 'manifest.json')
    for key, expected in F['recipe'](arch).items():
        require(info.get(key) == expected, f'fixture mismatch at {key}')
    require(set(info['artifacts']) == {'config.h', *('bin/' + name for name in F['catalog']())},
            'fixture does not contain the reviewed list')
    disk = fixture / 'root.img'
    require(info['disk_sha256'] == sha(disk), 'changed root image')
    if system == 'linux':
        kernel = args.kernel or (ARM['LINUX'] if arch == 'aarch64' else X86['BASE']['LINUX'])
        revision = ARM['REF'].LINUX_VERSION
    else:
        require(args.kernel and args.revision and re.fullmatch('[0-9a-f]{40}', args.revision),
                'provide a frozen Keruba image and its full git revision')
        kernel = args.kernel
        revision = args.revision
    kernel = kernel.expanduser().resolve(strict=True)
    digest = sha(kernel)
    if system == 'linux':
        require(digest == REFERENCE_SHA[arch], 'wrong Linux reference')
    qemu = ARM['SMOKE']['executable'](args.qemu or 'qemu-system-' + arch)
    version = X86['BASE']['qemu_version'](qemu)
    expected_version = '11.1.4' if arch == 'aarch64' else '9.2.1'
    require(version.startswith('QEMU emulator version ' + expected_version), f'unexpected QEMU: {version}')
    return {'schema': SCHEMA, 'arch': arch, 'system': system, 'revision': revision,
            'kernel': str(kernel), 'kernel_sha256': digest, 'qemu': qemu, 'qemu_version': version,
            'qemu_sha256': sha(qemu), 'directory': str(out), 'disk': str(disk), 'fixture': info,
            'cases': list(F['catalog']()), 'cpus': 1, 'memory_mib': 512, 'timeout': args.timeout}


def run(args):
    out = args.out.expanduser().resolve()
    summary = out / 'result.json'
    if args.review:
        result = inspect(out)
        require(read(summary) == result, 'changed observations in retained run')
    else:
        machine = profile(args, out)
        if args.resume:
            require(not summary.exists() and read(out / 'machine.json') == machine,
                    'completed or different run, refusing to replace it')
        else:
            out.mkdir(mode=0o700, parents=True)
            write_json(out / 'machine.json', machine)
        names = machine['cases'][:args.limit]
        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            list(pool.map(lambda name: launch(out, machine, name, args.resume), names))
        if len(names) != len(machine['cases']):
            print('Partial capture saved. Use --resume with the same inputs to finish the list.')
            return
        require(sha(machine['disk']) == machine['fixture']['disk_sha256']
                and sha(machine['kernel']) == machine['kernel_sha256']
                and sha(machine['qemu']) == machine['qemu_sha256'], 'machine inputs changed during capture')
        result = inspect(out)
        write_json(summary, result)
    print(json.dumps(result['totals'], sort_keys=True), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--arch', choices=ARCHES)
    parser.add_argument('--system', choices=SYSTEMS)
    parser.add_argument('--fixture', type=Path)
    parser.add_argument('--kernel', type=Path)
    parser.add_argument('--revision', help='full git revision of the Keruba image')
    parser.add_argument('--qemu')
    parser.add_argument('--jobs', type=int, choices=range(1, 5), default=1, help='number of independent VMs')
    parser.add_argument('--timeout', type=int, default=120, help='seconds per VM')
    parser.add_argument('--limit', type=int, help='stop after the first N commands for an initial Linux check')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--review', action='store_true', help='recheck a completed capture')
    mode.add_argument('--resume', action='store_true', help='skip complete cases, never replace attempts')
    args = parser.parse_args()
    if not args.review and not (args.arch and args.system and args.fixture):
        parser.error('--arch, --system and --fixture are required to boot')
    if not 1 <= args.timeout <= 3600:
        parser.error('--timeout must be 1..3600')
    if args.limit is not None and (args.limit < 1 or args.system != 'linux'):
        parser.error('--limit is for a positive number of Linux reference boots')
    try:
        run(args)
    except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'LTP capture error: {exc}\n')


if __name__ == '__main__':
    main()
