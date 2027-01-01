#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise the optional record on private, disposable QEMU machines."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
DIAG = runpy.run_path(str(ROOT / 'scripts/linux_diagnostics.py'))
LATENCY = runpy.run_path(str(HERE.parent / 'latency/check.py'))
PAIRED, FIXTURE = LATENCY['PAIRED'], LATENCY['FIXTURE']
require, digest = DIAG['require'], DIAG['digest']
WRITE = 'shared-write'
CASES = ('fd-limit', 'blocked-read', WRITE, 'deferred-failure', 'shutdown-failure')
STEPS = {
    'fd-limit': ('begin', 'emfile', 'recovered', 'shutdown'),
    'blocked-read': ('begin', 'ready'),
    WRITE: ('begin', 'mapped', 'dirty', 'unmapped', 'shutdown'),
}


def fail_flush(argv, number):
    """Fail a flush after mount on a new copy of this specific fixture."""
    require(number in (2, 3), 'expected the unmap or shutdown flush')
    args = list(argv)
    idx = args.index('-blockdev') + 1
    raw = json.loads(args[idx])
    require(raw['driver'] == 'raw' and raw['file']['driver'] == 'file'
            and raw['read-only'] is False, 'expected private raw disk')
    raw['file'] = {
        'driver': 'blkdebug', 'image': raw['file'],
        'inject-error': [{'event': 'flush_to_disk', 'state': number, 'iotype': 'flush',
                          'errno': 5, 'immediately': True, 'once': True}],
        'set-state': [{'event': 'flush_to_disk', 'state': i, 'new_state': i + 1}
                      for i in range(1, number)],
    }
    args[idx] = json.dumps(raw)
    return args


def classify(snapshot):
    """No access to launch choices, serial bytes, or the guest fixture."""
    state = snapshot['state']
    counts, devices = snapshot['counters'], snapshot['devices']
    if state == 'panic':
        return 'panic'
    if state == 'shutdown-error' and devices['flush']['errors'] and devices['flush']['last_errno'] == 5:
        if counts['first_writeback_errno'] == 5:
            return 'deferred-failure'
        return 'shutdown-failure'
    if state == 'running' and any(event['category'] == 'pipe-read' and event['phase'] in ('wait', 'retry')
                                  for event in snapshot['active']):
        return 'blocked-read'
    if state == 'powered-off' and counts['first_limit_errno'] == 24:
        return 'fd-limit'
    if state == 'powered-off' and devices['flush']['requests'] and not devices['flush']['errors']:
        return WRITE
    raise ValueError('no matching diagnostic signature')


def validate(report, case, cpus):
    require(classify(report) == case and report['cpus'] == cpus, 'wrong diagnostic signature or CPU count')
    c = report['counters']
    require(not report['incomplete'] and not c['device_timeouts'], 'incomplete event or device timeout')
    require(c['issued'] == c['collected'] and c['outstanding'] == 0
            and not any(t['outstanding'] for t in report['tickets']), 'worker still holds a ticket')
    if case == 'fd-limit':
        fds = report['pools']['current_fds']
        require(c['fd_limit_errors'] == 1 and fds['peak'] == fds['capacity'] == 64
                and fds['last'] == 3, 'missing descriptor pressure or cleanup')
        require(any(e['call'] == c['first_limit_call'] and e['errno'] == 24
                    and e['phase'] == 'return' for e in report['history']), 'wrong descriptor return')
    elif case == 'blocked-read':
        require(len(report['active']) == 1, 'expected one pending call')
        wait = report['active'][0]
        require(wait['tid'] == 1 and wait['operation'] == 63 and wait['retries'] > 0 and
                wait['native'] == (0 if report['arch'] == 'x86_64' else 63)
                and [e['phase'] for e in report['history'] if e['call'] == wait['call']]
                == ['dispatch', 'wait'], 'pipe read lost its original call identity')
        require(report['pools']['pipes']['last'] == report['pools']['waiting']['last'] == 1,
                'missing live pipe or pending task')
    elif case == 'deferred-failure':
        require(c['writeback_errors'] > 0 and c['first_writeback_ns'] > 0 and
                any(e['call'] == c['first_writeback_call'] and e['operation'] == 215
                    and e['phase'] == 'return' and not e['errno'] for e in report['history']),
                'expected first deferred failure at completed munmap')
    elif case == 'shutdown-failure':
        require(not c['writeback_errors'], 'unexpected earlier writeback failure')
    else:
        require(not c['writeback_errors'] and not any(d['errors'] for d in report['devices'].values()),
                'device error during successful run')


def check_page(disk, x86):
    check = FIXTURE['check'](disk, x86=x86)
    script = "set -eu\ncat >disk.img\ndebugfs -R 'cat /diagnostic-shared' disk.img"
    with disk.open('rb') as image:
        completed = subprocess.run(FIXTURE['tools'](script, native=FIXTURE['use_native'](x86)),
                                   stdin=image, capture_output=True, check=True, timeout=120)
    require(completed.stdout == b'B' + b'A'*4094 + b'C', 'wrong persisted data')
    return check


def check_terminal(serial, case):
    """The last line alone must distinguish a flush error from clean poweroff."""
    errors = [line for line in serial if b'Keruba disk shutdown errno ' in line]
    require(not any(b'Keruba panic' in line for line in serial), 'unexpected guest panic')
    require(not any(b'Keruba block timeout' in line for line in serial), 'unexpected block timeout')
    clean = b'Keruba power down'
    if case.endswith('-failure'):
        stage = b'shared writeback failed, ' if case == 'deferred-failure' else b''
        expected = b'Keruba disk shutdown errno 5, ' + stage + b'offline check required'
        require(errors == [expected], 'wrong forced I/O failure')
        require(clean not in serial and serial[-1:] == [expected], 'ambiguous shutdown failure')
        return expected.decode()
    require(not errors, 'unexpected shutdown error')
    if case == 'blocked-read':
        require(clean not in serial, 'blocked reader reported poweroff')
        return None
    require(serial[-1:] == [clean] and serial.count(clean) == 1, 'missing or duplicate poweroff')
    return clean.decode()


def capture(args, index, case):
    key = case if case in STEPS else WRITE
    artifact = index['artifacts'][key]
    src = args.fixtures / artifact['path']
    require(digest(src) == artifact['sha256'], 'changed fixture')
    target = args.out / case
    work = target / 'boot'
    target.mkdir()
    if key == WRITE:
        disk = target / 'root.img'
        shutil.copyfile(src, disk)
        require(not src.samefile(disk) and digest(disk) == artifact['sha256'], 'wrong disk copy')
        cmd = LATENCY['command'](args.qemu, args.server, disk, args.arch, args.cpus, args.accel)
        if case != WRITE:
            cmd = fail_flush(cmd, 2 if case == 'deferred-failure' else 3)
    else:
        cmd = PAIRED['command'](args.qemu, args.kernel, src, args.arch, 'initramfs', args.cpus, args.accel)
    budget = args.wait_seconds if case == 'blocked-read' else 120
    try:
        status = DIAG['run'](cmd, work, budget)
    except subprocess.TimeoutExpired:
        status = 'timeout'
    require(status == ('timeout' if case == 'blocked-read' else 0), f'{case}: wrong QEMU status {status}')
    require(not (work/'qemu-stderr.log').stat().st_size, f'{case}: unexpected QEMU stderr')
    serial = (work/'serial.log').read_bytes().splitlines()
    markers = [line.decode() for line in serial if line.startswith(b'DIAG ')]
    require(markers == [f'DIAG {key} {step}' for step in STEPS[key]], f'{case}: incomplete guest')
    terminal = check_terminal(serial, case)
    path = work / 'diagnostics.json'
    report = json.loads(path.read_bytes())
    require(report['arch'] == args.arch, 'wrong diagnostic architecture')
    validate(report, case, args.cpus)
    if case == WRITE:
        (target/'e2fsck.log').write_text(check_page(disk, args.arch == 'x86_64'))
    require(digest(src) == artifact['sha256'], 'pristine input changed')
    return {'case': case, 'status': status, 'sha256': digest(path), 'image': report['kernel_sha256'],
            'fixture': artifact['sha256'], 'serial': digest(work/'serial.log'), 'state': report['state'],
            'terminal': terminal,
            'counters': report['counters'], 'pools': report['pools'], 'devices': report['devices'],
            'active': report['active']}


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--arch', choices=('aarch64', 'x86_64'), required=True)
    cli.add_argument('--qemu')
    cli.add_argument('--accel', choices=('kvm', 'tcg'))
    cli.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    cli.add_argument('--wait-seconds', type=int, choices=range(2, 61), default=8, metavar='N')
    for arg in ('kernel', 'server', 'out', 'fixtures'):
        cli.add_argument('--'+arg, type=Path, required=True)
    args = cli.parse_args(argv)
    try:
        args.qemu = PAIRED['executable'](args.qemu or 'qemu-system-'+args.arch)
        for name in ('kernel', 'server', 'fixtures'):
            setattr(args, name, getattr(args, name).resolve(strict=True))
        args.out = PAIRED['fresh'](args.out)
        index = json.loads((args.fixtures/'build.json').read_bytes())
        require(index['arch'] == args.arch, 'wrong fixtures')
        runs = []
        for case in CASES:
            runs.append(capture(args, index, case))
            print(f'PASS {case}')
        PAIRED['write_json'](args.out/'result.json', dict(schema='keruba-diagnostic-check/2',
                              arch=args.arch, cpus=args.cpus, qemu_sha256=digest(Path(args.qemu)), runs=runs))
    except (ValueError, KeyError, IndexError, OSError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'diagnostic check failed: {exc}\n')


if __name__ == '__main__':
    sys.exit(main())
