#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Repeat a recorded Ubuntu mount refusal on a new private copy of its initial disk."""

import argparse
from contextlib import nullcontext
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import time

HERE = Path(__file__).resolve().parent
RESULTS = HERE.parent / 'results/thread-mount-rejected-20270101'
LATENCY = runpy.run_path(str(HERE / 'block_latency.py'))
WORK = runpy.run_path(str(HERE.parent / 'ubuntu/workload.py'))
CHECK, require, sha = WORK['CHECK'], WORK['require'], WORK['sha']


def read(path):
    return json.loads(path.read_bytes())


def cases():
    runs = read(RESULTS / 'mounts.json')['runs']
    extra = read(RESULTS / 'flush-x86_64-203fcd0/report.json')
    rows = {}
    for row in [*runs, extra]:
        item = dict(row)
        name = item['arch'] + '-' + item['revision'][:7]
        if 'qemu_sha256' not in item:
            repeat = read(RESULTS / 'repeat' / (name + '.json'))
            item['qemu_sha256'] = repeat['report']['qemu_sha256']
        rows[name] = item
    return rows


def workload(row):
    jobs = {
        'wal-exit': ('threads/wal_exit.py', row.get('phase') == 'linux-to-keruba'),
        'python': ('threads/check.py', row['cpus']),
        'thread-compression': ('thread-compression/check.py', row['cpus']),
    }
    script, argument = jobs[row['suite']]
    return runpy.run_path(str(HERE.parent / script)), argument


def portable(argv):
    args = list(map(str, argv))
    args[0] = '$QEMU'
    args[args.index('-kernel') + 1] = '$KERNEL'
    index = args.index('-blockdev') + 1
    device = json.loads(args[index])
    device['file']['filename'] = '$ROOT'
    args[index] = json.dumps(device, separators=(',', ':'), sort_keys=True)
    return args


def check_plan(row, command, before, data):
    require(portable(command) == portable(row['argv']), 'changed VM configuration')
    require(before == row['disk_before_sha256'], 'wrong starting disk')
    require(hashlib.sha256(data).hexdigest() == row['planned_input_sha256'], 'changed console input')


def observe(task, row, raw, reference, boot):
    job, argument = task
    cpus = row['cpus']
    lines = CHECK['serial_lines'](raw)
    if row['suite'] == 'thread-compression':
        boot.update(job['inspect'](raw, cpus, 'keruba', True))
    else:
        key = 'threads' if row['suite'] == 'python' else 'wal_exit'
        boot[key] = job['observations'](lines, argument)
    boot['warning_changes'] = job['SERVICE']['warnings'](
        boot, reference, cpus, guest=job['GUEST'], target=job['TARGET'], raw=raw)
    require(not boot['warning_changes']['new'], 'new workload warnings')


def device_for(image, device):
    # Require a block device in the file's actual mount ancestry. Keep
    # host-specific names and paths out of the observation.
    def run(*args):
        return subprocess.check_output(args, text=True).strip()

    mount = run('findmnt', '-T', str(image), '-no', 'SOURCE')
    ancestors = run('lsblk', '-snr', '-o', 'KNAME', mount).splitlines()
    require(device in ancestors, 'counter device does not back the VM disk')
    stat = Path('/sys/class/block') / device / 'stat'
    filesystem = run('findmnt', '-T', str(image), '-no', 'FSTYPE')
    level = stat.parent / 'md/level'
    kind = level.read_text().strip() if level.exists() else 'block'
    return stat, filesystem, kind


def counters(stat):
    fields = [int(f) for f in stat.read_text().split()]
    return time.monotonic_ns(), fields[0], fields[4], fields[9]


def interval(start, end):
    elapsed, reads, writes, active = [b - a for a, b in zip(start, end, strict=True)]
    require(elapsed > 0 and min(reads, writes, active) >= 0, 'nonmonotonic block counters')
    return dict(elapsed_ns=elapsed, reads=reads, writes=writes, io_ms=active)


def measurement(filesystem, storage, utc, start, end):
    return dict(filesystem=filesystem, storage=storage, started_utc=utc,
                start=start, end=end, **interval(start, end))


def review_counters(record):
    utc = datetime.fromisoformat(record['started_utc'])
    require(utc.tzinfo == timezone.utc, 'missing UTC launch time')
    for edge in ('start', 'end'):
        sample = record[edge]
        require(len(sample) == 4 and all(type(v) is int and v >= 0 for v in sample),
                'bad device counter sample')
    expected = measurement(record['filesystem'], record['storage'], record['started_utc'],
                           record['start'], record['end'])
    require(expected == record, 'changed host I/O totals')
    return record


def preparation(args):
    if args.wait_copy_ms is not None:
        require(0 < args.wait_copy_ms <= 60000, 'copy wait must be 1 to 60000 ms')
        return {'mode': 'wait', 'requested_ms': args.wait_copy_ms}
    if args.sync_copy:
        return {'mode': 'sync'}
    return None


def prepare_copy(disk, before, request):
    """Handle only the private, hash-checked writable copy before VM launch."""
    utc = datetime.now(timezone.utc).isoformat()
    start = time.monotonic_ns()
    if request['mode'] == 'sync':
        CHECK['sync_copy'](disk)
    else:
        time.sleep(request['requested_ms'] / 1000)
    end = time.monotonic_ns()
    return dict(request=request, disk_sha256=before, started_utc=utc,
                start=start, end=end, elapsed_ns=end - start)


def review_copy(record, request, before, counters):
    after = datetime.fromisoformat(counters['started_utc'])
    first = datetime.fromisoformat(record['started_utc'])
    require(first.tzinfo == timezone.utc and first <= after, 'copy preparation after launch')
    times = record['start'], record['end'], record['elapsed_ns']
    require(all(type(n) is int and n > 0 for n in times)
            and record['end'] <= counters['start'][0]
            and record['elapsed_ns'] == record['end'] - record['start'], 'bad preparation times')
    require(record['request'] == request and record['disk_sha256'] == before, 'different copy preparation')
    if request['mode'] == 'wait':
        require(record['elapsed_ns'] >= request['requested_ms'] * 1_000_000, 'short preboot wait')
    return record


class Recorder:
    def __init__(self, row, device, profile, prepare, first_flush=False):
        self.first_flush = first_flush
        self.prepare = prepare
        self.row = row
        self.device = device
        self.profile = profile

    def launch(self, case, command, timeout, requests, before):
        check_plan(self.row, command, before, b''.join(data for _, data in requests))
        disk = case / 'root.img'
        stat, filesystem, kind = device_for(disk, self.device)
        if self.prepare:
            CHECK['write_json'](case / 'copy.json', prepare_copy(disk, before, self.prepare))
        utc = datetime.now(timezone.utc).isoformat()
        start = counters(stat)
        try:
            capture = (LATENCY['recording'](case, timeout, first_flush=self.first_flush)
                       if self.profile else nullcontext([]))
            with capture as options:
                # This experiment controls preparation explicitly. A second
                # sync here would turn the unsynced controls into sync runs.
                CHECK['launch_case'](case, command + options, timeout, requests, before, sync=False)
        finally:
            stats = measurement(filesystem, kind, utc, start, counters(stat))
            CHECK['write_json'](case / 'host-io.json', stats)

    def replay(self, case, command):
        return command + LATENCY['OPTIONS'] if self.profile else command


def run(args):
    row = cases()[args.name]
    prepare = preparation(args)
    task = workload(row)
    job, argument = task
    label = row.get('phase') or row['step']
    out = args.out.resolve()
    require(bool(args.writer_disk) == (label == 'linux-to-keruba'),
            'only the Linux writer handoff requires --writer-disk')
    require(sha(args.kernel) == row['kernel_sha256'], 'wrong guest kernel')
    if args.writer_disk:
        require(sha(args.writer_disk) == row['disk_before_sha256'], 'wrong Linux writer output')
    vm = WORK['Server'](args.cloud_run.resolve(), out, args.kernel.resolve(), row['cpus'],
                        args.review, 1800, mask_fwupd_timer=True)
    require(vm.report['qemu_sha256'] == row['qemu_sha256'], 'changed QEMU')
    require(vm.report['arch'] == row['arch'], 'wrong guest architecture')
    boot, _ = vm.boot(label, 'keruba', job['drive'](argument),
                      source=args.writer_disk, before=row['disk_before_sha256'],
                      recorder=Recorder(row, args.device, args.block_latency, prepare, args.first_flush))
    case = out / label
    launch = read(case / 'launch.json')
    argv = launch['argv']
    if args.block_latency:
        argv = LATENCY['original'](argv)
        vm.report['block_latency'] = LATENCY['review'](
            read(case / 'latency.json'), sha(case / 'launch.json'), first_flush=args.first_flush)
    check_plan(row, argv, launch['before'], (case / 'stdin.bin').read_bytes())
    observe(task, row, vm.serial, vm.reference, boot)
    vm.report['host_io'] = review_counters(read(case / 'host-io.json'))
    require((case / 'copy.json').exists() == bool(prepare), 'missing or unexpected copy preparation')
    if args.first_flush:
        require(vm.report['block_latency']['first_flush']['after_ns'] <= vm.report['host_io']['elapsed_ns'],
                'first flush sample taken outside boot')
    if prepare:
        vm.report['copy'] = review_copy(read(case / 'copy.json'), prepare, launch['before'], vm.report['host_io'])
    vm.finish(row['suite'], job['GUEST'])


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('name', choices=cases())
    cli.add_argument('out', type=Path)
    cli.add_argument('--cloud-run', required=True, type=Path)
    cli.add_argument('--kernel', required=True, type=Path)
    cli.add_argument('--writer-disk', type=Path)
    cli.add_argument('--device', help='backing kernel block device name for aggregate host counters')
    cli.add_argument('--block-latency', action='store_true',
                     help='separate QMP timing run with VM startup and shutdown paused')
    cli.add_argument('--first-flush', action='store_true',
                     help='also observe the first group of flush completions after resume')
    extra = cli.add_mutually_exclusive_group()
    extra.add_argument('--sync-copy', action='store_true',
                       help='fsync the new private image once before starting QEMU')
    extra.add_argument('--wait-copy-ms', type=int,
                       help='wait 1 to 60000 ms instead of syncing the private image')
    cli.add_argument('--review', action='store_true')
    args = cli.parse_args()
    if args.first_flush and not args.block_latency:
        cli.error('--first-flush needs --block-latency')
    if not args.review and not args.device:
        cli.error('choose a backing --device when collecting a new run')
    try:
        run(args)
    except (RuntimeError, ValueError, OSError, KeyError, TypeError, subprocess.SubprocessError) as error:
        cli.exit(1, f'Cannot accept mount repeat. {error}\n')


if __name__ == '__main__':
    main()
