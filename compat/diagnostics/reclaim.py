#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check thread and process resource reuse at the last live sample before shutdown."""

import argparse
from contextlib import nullcontext
import json
import math
import re
from pathlib import Path
import runpy
import stat
import subprocess
import tarfile


HERE = Path(__file__).resolve().parent
SHARED = runpy.run_path(str(HERE.parent / 'shared-anon/record.py'))
BUILD = SHARED['CHECK']
PAIR = SHARED['PAIR']
DIAG = runpy.run_path(str(HERE.parents[1] / 'scripts/linux_diagnostics.py'))
ARM = SHARED['ARM']
require, digest, save = SHARED['require'], PAIR['digest'], PAIR['write_json']
SOURCE = HERE / 'reclaim.c'
CYCLES = (0, 1, 32)
GUESTS = ('linux', 'keruba', 'diagnostic')
CPUS = (1, 4)
SCHEMA = 'keruba-thread-reclamation/1'


def read(path):
    return json.loads(path.read_bytes())


def same(left, right):
    # Distinguish booleans and numbers when checking a saved result.
    return json.dumps(left, sort_keys=True) == json.dumps(right, sort_keys=True)


def suite(cpus, cycles):
    return PAIR['Suite'](__doc__, SOURCE, SCHEMA, b'RECLAIM v1 ',
                         {'cpus': cpus, 'forks': cycles, 'joins': 4 * cycles})


def build(args):
    out = PAIR['fresh'](args.out)
    entries, recipe = BUILD['components'](args, out, SOURCE)
    recipe['sources']['diagnostics/reclaim.py'] = digest(Path(__file__))
    recipe['images'] = {}
    for cycles in CYCLES:
        control = ARM['Entry']('cycles', stat.S_IFREG | 0o444, bytes([cycles]))
        image = out / f'{cycles}.cpio'
        image.write_bytes(ARM['pack_newc']([*entries, control]))
        recipe['images'][str(cycles)] = digest(image)
    save(out / 'build.json', recipe)
    check_images(out, args.arch)
    print(out)


def check_images(root, arch):
    recipe = read(root / 'build.json')
    require(recipe['arch'] == arch and recipe['profile'] == 'initramfs', 'wrong build')
    require(recipe['sources']['diagnostics/reclaim.c'] == digest(SOURCE), 'wrong guest source')
    program, library = [(root / name).read_bytes() for name in ('musl-thread', 'musl.so')]
    require(SHARED['sha'](program) == recipe['init_sha256']
            and SHARED['sha'](library) == recipe['loader_sha256'], 'changed PID 1 or musl loader')
    entries = BUILD['init_entries'](arch, program, library)
    require(set(recipe['images']) == {str(n) for n in CYCLES}, 'missing or extra workload')
    for cycles in CYCLES:
        data = (root / f'{cycles}.cpio').read_bytes()
        control = ARM['Entry']('cycles', stat.S_IFREG | 0o444, bytes([cycles]))
        require(SHARED['sha'](data) == recipe['images'][str(cycles)]
                and data == ARM['pack_newc']([*entries, control]), 'changed control byte or initramfs')
    return recipe


def paths(args):
    x86 = args.arch == 'x86_64'
    oracle = Path.home() / 'keruba-oracle'
    linux = args.linux or oracle / ('x86_64/guestbin/bzImage' if x86 else '6.12.121/out/Image')
    qemu = PAIR['executable'](args.qemu or f'qemu-system-{args.arch}')
    files = {'linux': linux, 'keruba': args.kernel, 'diagnostic': args.diagnostic,
             'qemu': Path(qemu), 'layout': DIAG['sidecar'](args.diagnostic),
             'recipe': args.fixtures / 'build.json'}
    return {name: path.expanduser().resolve(strict=True) for name, path in files.items()}


def identity(args, files):
    layout = DIAG['load_layout'](files['diagnostic'])
    require(layout['arch'] == args.arch, 'wrong diagnostic architecture')
    recipe = check_images(args.fixtures, args.arch)
    hashes = {name: digest(path) for name, path in files.items()}
    require(hashes['linux'] == SHARED['PINS'][args.arch]['linux'], 'wrong Linux reference')
    require(hashes['keruba'] != hashes['diagnostic'] and not DIAG['sidecar'](files['keruba']).exists(),
            'expected separate standard and diagnostic images')
    return {'sha256': hashes, 'payloads': recipe['images'], 'init_sha256': recipe['init_sha256'],
            'loader_sha256': recipe['loader_sha256'], 'source_sha256': digest(SOURCE),
            'runner_sha256': digest(Path(__file__)), 'decoder_sha256': digest(Path(DIAG['__file__']))}


def run_boot(directory, command, guest, timeout, probe):
    directory.mkdir()
    recorder = DIAG['recording'](command, directory) if guest == 'diagnostic' else nullcontext(command)
    with recorder as actual:
        PAIR['boot'](directory / 'guest', actual, 'linux' if guest == 'linux' else 'keruba',
                     timeout, suite=probe)


def inspect_boot(directory, command, arch, cpus, cycles, guest, inputs):
    system = 'linux' if guest == 'linux' else 'keruba'
    folder = directory / 'guest'
    probe = suite(cpus, cycles)
    result = read(folder / 'result.json')
    serial = (folder / 'serial.log').read_bytes()
    require(not (folder / 'qemu-stderr.log').read_bytes(), 'nonempty QEMU stderr')
    logs = {'serial.log': SHARED['sha'](serial), 'qemu-stderr.log': SHARED['sha'](b'')}
    diag = directory / 'diagnostics.json'
    if guest == 'diagnostic':
        ram = Path(json.loads(result['command'][2])['mem-path'])
        require(ram.parent.parent == directory and ram.parent.name.startswith('private-ram-')
                and ram.name == 'memory' and not ram.parent.exists(), 'wrong backing or pending cleanup')
        command = DIAG['annotate'](command, ram)
    else:
        require(not diag.exists(), 'unexpected diagnostic record')
    require(same(result, dict(guest=system, command=command, qemu_status=0, cases=probe.cases, logs=logs)),
            f'{directory.name} launch, status, log digest or cases changed')
    if arch == 'aarch64' and system == 'linux':
        serial = SHARED['REC']['shareable_serial'](serial, system)
    # The no-fork, no-thread control may finish entirely on CPU 0.
    # Still check the online CPU count, all counters and parked workers.
    observed = SHARED['observe'](serial, arch, cpus, system, suite=probe, require_worker=cycles > 0)
    record = dict(cpus=cpus, cycles=cycles, guest=guest, serial_sha256=logs['serial.log'],
                  qemu_status=result['qemu_status'], stderr_sha256=logs['qemu-stderr.log'], **observed)
    if guest == 'diagnostic':
        data = read(diag)
        require(data['arch'] == arch and data['kernel_sha256'] == inputs['sha256'][guest]
                and data['cpus'] == cpus and data['slots'] == 16, 'wrong diagnostic identity')
        record['diagnostics_sha256'] = digest(diag)
        record['resources'] = measurements(data)
    return record


def measurements(data):
    counters = data['counters']
    require(data['schema'] == 'keruba-diagnostics/1' and data['state'] == 'powered-off'
            and data['pool_stage'] == 'drained' and not data['incomplete'], 'incomplete drain')
    require(not any(t['outstanding'] for t in data['tickets']) and not counters['outstanding']
            and counters['issued'] == counters['collected'], 'worker ticket outstanding')
    require(not counters['device_timeouts'] and not counters['writeback_errors'], 'device error')
    # reboot does not return. Every other syscall must already be gone.
    active = data['active']
    require(len(active) == 1 and active[0]['operation'] == 142 and active[0]['tid'] == 1
            and active[0]['phase'] == 'dispatch' and active[0]['call'] == counters['serving']
            and counters['calls'] == counters['returned'] + 1 == counters['serving']
            and data['history'][-1] == active[0], 'wrong final syscall or live wait')
    limits = {k: counters[k] for k in ('limit_errors', 'first_limit_call', 'first_limit_errno')}
    require(not counters['fd_limit_errors'], 'unexpected file limit')
    return {'pools': data['pools'], 'issued': counters['issued'], 'collected': counters['collected'],
            'blocked': counters['blocked'], 'pool_stage': data['pool_stage'], 'limits': limits,
            'calls': counters['calls'], 'returned': counters['returned'], 'state': data['state']}


CAPACITY = {'tasks': 16, 'spaces': 16, 'processes': 16, 'fd_tables': 16, 'current_fds': 64,
            'open_files': 256, 'pipes': 16, 'private_frames': 16384, 'shared_pages': 512, 'waiting': 16}
INIT = {'tasks': 1, 'spaces': 1, 'processes': 1, 'fd_tables': 1, 'current_fds': 3, 'open_files': 3,
        'pipes': 0, 'shared_pages': 0, 'waiting': 0}
PEAK = {'tasks': 5, 'spaces': 2, 'processes': 2, 'fd_tables': 2,
        'current_fds': 7, 'open_files': 7, 'pipes': 2, 'shared_pages': 1}


def validate(report):
    """Check the compact archive too, independently of raw capture collection."""
    require(report['schema'] == SCHEMA and report['arch'] in SHARED['ARCHES'], 'wrong schema or arch')
    hashes = report['inputs']['sha256']
    require(hashes['linux'] == SHARED['PINS'][report['arch']]['linux']
            and hashes['diagnostic'] != hashes['keruba'], 'wrong kernel identities')
    require(set(hashes) == {'linux', 'keruba', 'diagnostic', 'qemu', 'layout', 'recipe'}
            and set(report['inputs']['payloads']) == {str(n) for n in CYCLES},
            'missing or extra input')
    for value in report['inputs'].values():
        for pin in value.values() if isinstance(value, dict) else [value]:
            require(re.fullmatch('[a-f0-9]{64}', pin), 'invalid input digest')
    boots = report['boots']
    matrix = [(c, n, g) for c in CPUS for n in CYCLES for g in GUESTS]
    require(same([(b['cpus'], b['cycles'], b['guest']) for b in boots], matrix), 'wrong boot matrix')
    baseline = None
    for boot in boots:
        cpus, cycles, guest = boot['cpus'], boot['cycles'], boot['guest']
        require(same(boot['qemu_status'], 0) and boot['stderr_sha256'] == SHARED['sha'](b'')
                and re.fullmatch('[a-f0-9]{64}', boot['serial_sha256']), 'invalid guest exit or logs')
        require(same(boot['cases'], suite(cpus, cycles).cases), 'wrong workload result')
        if guest != 'linux':
            shutdown = boot['shutdown']
            require(shutdown['parked'] == cpus - 1, 'wrong worker count')
            if cpus == 4:
                require(len(shutdown['per_cpu']) == 4 and shutdown['outstanding_at_stop'] == 0
                        and (not cycles or any(row['runs'] > 0 for row in shutdown['per_cpu'][1:])),
                        'unexpected worker use or return')
        if guest != 'diagnostic':
            require('resources' not in boot and 'diagnostics_sha256' not in boot,
                    'measurements on uninstrumented kernel')
            continue
        require(re.fullmatch('[a-f0-9]{64}', boot['diagnostics_sha256']), 'missing diagnostics digest')
        counts = boot['resources']
        require(counts['state'] == 'powered-off' and counts['calls'] == counts['returned'] + 1,
                'shutdown or pending syscall')
        if baseline is None:
            control_limits = counts['limits']
        require(same(counts['limits'], control_limits), 'new resource limit event')
        workers = boot['shutdown'].get('per_cpu', [])[1:]
        require(len(workers) == cpus - 1 and counts['pool_stage'] == 'drained'
                and counts['issued'] == counts['collected'] == sum(row['runs'] for row in workers)
                and (not cycles or cpus == 1 or counts['issued'] > 0), 'incomplete worker drain')
        pools = counts['pools']
        require(set(pools) == set(CAPACITY), 'wrong pool set')
        for key, values in pools.items():
            require(set(values) == {'initial', 'last', 'peak', 'capacity'}
                    and all(type(v) is int and v >= 0 for v in values.values())
                    and max(values['initial'], values['last']) <= values['peak']
                    <= values['capacity'] == CAPACITY[key], f'invalid {key} count')
        for key, held in INIT.items():
            require(pools[key]['initial'] == pools[key]['last'] == held, f'{key} not reclaimed')
        frames = pools['private_frames']
        current = frames['initial'], frames['last']
        if baseline is None:
            baseline = current
        require(current == baseline and 0 < frames['initial'] <= frames['last'],
                'live frame count differs from zero-batch control')
        if cycles:
            for key, peak in PEAK.items():
                require(pools[key]['peak'] == peak, f'{key} peak differs')
            require(frames['peak'] > frames['last'] and pools['waiting']['peak'] > 0
                    and counts['blocked'] > 0, 'expected frame and wait pressure')
        else:
            for key in ('tasks', 'processes', 'spaces', 'fd_tables', 'pipes', 'shared_pages'):
                require(pools[key]['peak'] == INIT[key], f'unexpected {key} in control')
    return baseline


def compare(args):
    require(math.isfinite(args.timeout) and args.timeout > 0, 'invalid timeout')
    files = paths(args)
    inputs = identity(args, files)
    out = args.out.resolve(strict=True) if args.action == 'review' else PAIR['fresh'](args.out)
    report = dict(schema=SCHEMA, arch=args.arch, inputs=inputs, boots=[])
    for cpus in CPUS:
        for cycles in CYCLES:
            image = (args.fixtures / f'{cycles}.cpio').resolve(strict=True)
            for guest in GUESTS:
                folder = out / f'{cpus}cpu-{cycles}-{guest}'
                print(f'Checking {folder.name}', flush=True)
                command = SHARED['command'](args.arch, cpus, str(files['qemu']), str(files[guest]), str(image))
                if args.action == 'run':
                    run_boot(folder, command, guest, args.timeout, suite(cpus, cycles))
                report['boots'].append(inspect_boot(folder, command, args.arch, cpus, cycles, guest, inputs))
    require(identity(args, files) == inputs, 'inputs changed during run')
    initial, held = validate(report)
    result = out / 'result.json'
    if args.action == 'review':
        require(same(read(result), report), 'summary changed')
    else:
        save(result, report)
    print(f'PASS {args.arch} 18 boots, {initial} initial and {held} private frames before shutdown')


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    actions = cli.add_subparsers(dest='action', required=True)
    for action in ('build', 'run', 'review'):
        cmd = actions.add_parser(action)
        cmd.add_argument('--arch', choices=SHARED['ARCHES'], required=True)
        cmd.add_argument('--out', type=Path, required=True)
        if action == 'build':
            cmd.add_argument('--archive', type=Path)
            cmd.add_argument('--headers', type=Path)
            cmd.add_argument('--clang', default='clang')
        else:
            cmd.add_argument('--kernel', type=Path, required=True)
            cmd.add_argument('--diagnostic', type=Path, required=True)
            cmd.add_argument('--fixtures', type=Path, required=True)
            cmd.add_argument('--linux', type=Path)
            cmd.add_argument('--qemu')
            cmd.add_argument('--timeout', type=float, default=120)
    args = cli.parse_args()
    try:
        (build if args.action == 'build' else compare)(args)
    except (OSError, ValueError, KeyError, IndexError, TypeError, RuntimeError,
            subprocess.SubprocessError, tarfile.TarError) as exc:
        cli.exit(1, f'reclamation check failed: {exc}\n')


if __name__ == '__main__':
    main()
