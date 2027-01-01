#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check 64 SQLite worker batches in one service and verify its disk under the peer kernel."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess


HERE = Path(__file__).resolve().parent
POOL = runpy.run_path(str(HERE / 'pool.py'))
SERVICE, WORK = POOL['SERVICE'], POOL['WORK']
LATENCY = runpy.run_path(str(HERE.parent / 'diagnostics/block_latency.py'))
INTERVAL = runpy.run_path(str(HERE / 'service_interval.py'))
require = WORK['require']
GUEST, TARGET = HERE / 'steady_guest.py', '/run/steady_guest.py'
DATABASE = '/var/tmp/keruba-steady.db'
PROGRAM = f'/usr/bin/python3 -IBS {TARGET}'
UNIT_PATH = '/run/systemd/system/keruba-steady.service'
UNIT = f"""[Unit]
Description=Keruba repeated SQLite worker check
[Service]
Type=oneshot
TimeoutStartSec=25min
SyslogIdentifier=keruba-steady
ExecStart={PROGRAM} run {DATABASE}
"""
BATCHES, WORKERS, WARMUP, BUDGET = 64, 4, 8, 4096


def drive(handoff):
    steps = WORK['send_text'](POOL['GUEST'].read_text(), '/run/pool_guest.py')
    steps += WORK['send_text'](GUEST.read_text(), TARGET)
    if handoff:
        commands = [f'test ! -e {UNIT_PATH} && echo "KERUBA-STEADY fresh-boot"']
    else:
        steps += WORK['send_text'](UNIT, UNIT_PATH)
        commands = [f'test ! -e {DATABASE} && systemctl daemon-reload; echo "KERUBA-STEADY reload=$?"',
                    'systemctl start keruba-steady.service; echo "KERUBA-STEADY start=$?"']
    commands += [
        f'journalctl --sync && journalctl --no-pager -b {-1 if handoff else 0} -o cat -t keruba-steady; '
        'echo "KERUBA-STEADY journal=$?"',
        f'{PROGRAM} verify {DATABASE}; echo "KERUBA-STEADY reader=$?"',
        'systemctl is-system-running --wait | grep -qx running && echo "KERUBA-STEADY system=running"',
    ]
    return steps + WORK['console'](commands)


def observations(lines, previous=None):
    SERVICE['check_units'](lines)
    output = WORK['active_output'](lines, 'KERUBA-STEADY ')
    handoff = previous is not None
    start = ['fresh-boot'] if handoff else ['reload=0', 'start=0']
    total = BATCHES * WORKERS
    end = ['journal=0', f'read={total} integrity=ok', 'reader=0', 'system=running']
    require(output[:len(start)] == start and output[-len(end):] == end, 'service or reader incomplete')
    journal = output[len(start):-len(end)]
    require(len(journal) == BATCHES + 2, 'wrong number of journal entries')
    match = re.fullmatch(rf'start batches={BATCHES} workers={WORKERS} fds=([1-9][0-9]*)', journal[0])
    require(match and int(match[1]) >= 3, 'bad starting descriptor count')
    fds = int(match[1])
    samples = []
    for i, entry in enumerate(journal[1:-1], 1):
        match = re.fullmatch(rf'batch={i} rows={i * WORKERS} threads=1 fds={fds} rss_kib=([1-9][0-9]*)', entry)
        require(match, f'wrong service observation for batch {i}')
        samples.append(int(match[1]))
    reference = samples[WARMUP - 1]
    require(max(samples[WARMUP:]) <= reference + BUDGET, 'unexpected RSS growth')
    final = re.fullmatch(rf'committed={total} integrity=ok elapsed_ns=([1-9][0-9]*)', journal[-1])
    require(final, 'bad transaction count or elapsed time')
    digest = hashlib.sha256(('\n'.join(journal) + '\n').encode()).hexdigest()
    if handoff:
        require(digest == previous['journal_sha256'], 'worker journal changed across kernels')
    return dict(journal_sha256=digest, handoff=handoff, fds=fds, rss_kib=samples,
                elapsed_ns=int(final[1]), committed=total)


class Timings:
    def __init__(self, interval=False):
        self.interval = interval

    def sample(self, case):
        return self.interval and case.name in ('keruba', 'linux')

    def launch(self, case, command, timeout, requests, before):
        # Start the monitor's connection timer only after host I/O finishes.
        check = WORK['CHECK']
        check['sync_copy'](case / 'root.img')
        sample = INTERVAL['Recorder'](case) if self.sample(case) else None
        hooks = {'before_send': sample.before_send} if sample else {}
        with LATENCY['recording'](case, timeout) as options:
            argv = command + options + (INTERVAL['OPTIONS'] if sample else [])
            check['launch_case'](case, argv, timeout, requests, before, sync=False, **hooks)
        if sample:
            check['write_json'](case / 'interval.json', dict(launch_sha256=WORK['sha'](case / 'launch.json'),
                                                            readings=sample.readings))

    def replay(self, case, command):
        return command + LATENCY['OPTIONS'] + (INTERVAL['OPTIONS'] if self.sample(case) else [])


def run(vm, measure, interval=False):
    require(not interval or measure, 'service sampling requires disk timing')
    vm.report.update(worker_sha256=WORK['sha'](POOL['GUEST']), block_latency=measure)
    if interval:
        vm.report['service_interval'] = True
    timing = Timings(interval) if measure else None
    for record, lines, prior in WORK['handoffs'](vm, drive, recorder=timing):
        record['steady'] = observations(lines, prior['steady'] if prior else None)
        record['warning_changes'] = SERVICE['warnings'](record, vm.reference, vm.cpus,
                                                       guest=GUEST, target=TARGET, raw=vm.serial)
        if measure:
            case = vm.out / record['case']
            data = json.loads((case / 'latency.json').read_bytes())
            record['latency'] = LATENCY['review'](data, WORK['sha'](case / 'launch.json'))
            path = case / 'interval.json'
            require(path.exists() == timing.sample(case), 'missing or unexpected service samples')
            if timing.sample(case):
                record['interval'] = INTERVAL['review'](json.loads(path.read_bytes()), data,
                                                        record['latency'], vm.requests, vm.serial)
    vm.finish('thread-steady', GUEST)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True)
    parser.add_argument('--kernel', type=Path, required=True)
    parser.add_argument('--cpus', type=int, choices=(1, 4), required=True)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--review', action='store_true')
    parser.add_argument('--block-latency', action='store_true',
                        help='include a QEMU device histogram for each guest')
    parser.add_argument('--service-interval', action='store_true',
                        help='also sample the writer disk around systemctl start (implies --block-latency)')
    args = parser.parse_args()
    if args.timeout < 1:
        parser.error('choose a positive timeout per boot')
    try:
        vm = WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel.resolve(),
                            args.cpus, args.review, args.timeout, mask_fwupd_timer=True)
        run(vm, args.block_latency or args.service_interval, args.service_interval)
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Steady service did not pass. {exc}\n')


if __name__ == '__main__':
    main()
