#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare a threaded systemd service and SQLite handoff on fresh Ubuntu Server copies."""
import argparse
import hashlib
from pathlib import Path
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
GUEST = HERE / 'pool_guest.py'
SERVICE = runpy.run_path(str(HERE.parent / 'ubuntu/service_check.py'))
WORK = SERVICE['WORK']
require = WORK['require']
TARGET = '/run/keruba-pool.py'
DATABASE = '/var/tmp/keruba-pool.db'
PROGRAM = f'/usr/bin/python3 -I -S {TARGET}'
UNIT_PATH = '/run/systemd/system/keruba-pool.service'
UNIT = f"""[Unit]
Description=Keruba threaded SQLite workload
[Service]
Type=oneshot
SyslogIdentifier=keruba-pool
ExecStart={PROGRAM} run {DATABASE}
"""
JOURNAL = ['start workers=4 batches=3',
           *(f'batch={n} rows={n * 4} busy=4 snapshots=12 threads=1 fds=stable' for n in range(1, 4)),
           'committed=12 integrity=ok']


def drive(handoff):
    steps = WORK['send_text'](GUEST.read_text(), TARGET)
    if handoff:
        commands = [f'test ! -e {UNIT_PATH} && echo "KERUBA-POOL fresh-boot"']
    else:
        steps += WORK['send_text'](UNIT, UNIT_PATH)
        commands = [
            f'test ! -e {DATABASE} && systemctl daemon-reload; echo "KERUBA-POOL reload=$?"',
            'systemctl start keruba-pool.service; echo "KERUBA-POOL start=$?"',
        ]
    commands += [
        f'journalctl --sync && journalctl --no-pager -b {-1 if handoff else 0} -o cat -t keruba-pool; '
        'echo "KERUBA-POOL journal=$?"',
        f'{PROGRAM} verify {DATABASE}; echo "KERUBA-POOL reader=$?"',
        'systemctl is-system-running --wait | grep -qx running && echo "KERUBA-POOL system=running"',
    ]
    return steps + WORK['console'](commands)


def observations(lines, previous=None):
    SERVICE['check_units'](lines)
    output = WORK['active_output'](lines, 'KERUBA-POOL ')
    handoff = previous is not None
    start = ['fresh-boot'] if handoff else ['reload=0', 'start=0']
    finish = ['journal=0', 'read=12 integrity=ok', 'reader=0', 'system=running']
    require(output == start + JOURNAL + finish, f'wrong thread pool observations: {output!r}')
    entries = output[len(start):-len(finish)]
    digest = hashlib.sha256(('\n'.join(entries) + '\n').encode()).hexdigest()
    if handoff:
        require(previous['journal_sha256'] == digest, 'thread pool journal changed across kernels')
    return {'journal_sha256': digest, 'handoff': handoff, 'observations': output}


def run(vm):
    primary = {}
    for label, system, source in [('linux', 'linux', None), ('keruba', 'keruba', None),
                                  ('linux-to-keruba', 'keruba', 'linux'),
                                  ('keruba-to-linux', 'linux', 'keruba')]:
        prior = primary[source] if source else None
        options = dict(source=vm.out / source / 'root.img', before=prior['after']) if prior else {}
        record, lines = vm.boot(label, system, drive(bool(prior)), **options)
        record['pool'] = observations(lines, prior['pool'] if prior else None)
        record['warning_changes'] = SERVICE['warnings'](record, vm.reference, vm.cpus,
                                                       guest=GUEST, target=TARGET)
        if prior is None:
            primary[system] = record
    vm.finish('thread-pool', GUEST)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True)
    parser.add_argument('--kernel', type=Path)
    parser.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--review', action='store_true')
    args = parser.parse_args()
    if args.timeout < 1:
        parser.error('choose a positive timeout per boot')
    try:
        vm = WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel,
                            args.cpus, args.review, args.timeout)
        run(vm)
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu thread pool error: {exc}\n')


if __name__ == '__main__':
    main()
