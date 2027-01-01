#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Delay one disk reply on a private copy of an Ubuntu Server mount fixture."""

import argparse
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess
import time

HERE = Path(__file__).resolve().parent
PLUGIN = HERE / 'held_image.py'
DELAYS = runpy.run_path(str(PLUGIN))['DELAYS']
D = runpy.run_path(str(HERE / 'mount_delta.py'))
M = D['M']
CHECK, WORK, require, read, sha = (M[k] for k in ('CHECK', 'WORK', 'require', 'read', 'sha'))
SOCKET = 'disk.sock'
LATE = ('write', 'flush')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def diagnostic_command(command):
    """Only the backing protocol changes. Keep the same raw guest device."""
    args = list(command)
    index = args.index('-blockdev') + 1
    node = json.loads(args[index])
    require(node['driver'] == 'raw' and node['file']['driver'] == 'file'
            and node['node-name'] == 'rootfs' and not node['read-only'], 'expected writable root')
    node['file'] = dict(driver='nbd', server=dict(type='unix', path=SOCKET))
    args[index] = json.dumps(node, sort_keys=True, separators=(',', ':'))
    return args


def trace_result(lines, mode):
    """The plugin serializes callbacks. Only the first write and flush are timed."""
    names = [entry['op'] for entry in lines]
    require(names == ['write', 'flush', 'close'] or
            (mode == 'write' and names == ['write', 'close']), 'unexpected disk event order')
    write = lines[0]
    require(write['reads'] > 0 and write['flushes'] == 0, 'not the mount write')
    selected, ms = DELAYS[mode]
    prior = 0
    for index, row in enumerate(lines):
        for key in ('reads', 'writes', 'flushes'):
            require(type(row[key]) is int and row[key] >= (lines[index - 1][key] if index else 0),
                    'decreasing device counter')
        if row['op'] == 'close':
            require(type(row['at_ns']) is int and row['at_ns'] >= prior, 'bad close time')
            if mode in LATE:
                require(row['writes'] == 1, 'extra writes after mount timeout')
            else:
                require(row['writes'] > 1 and row['flushes'] > 1, 'no application activity')
            continue
        hold = ms if selected == row['op'] else 0
        require(row['writes'] == 1 and row['flushes'] == index
                and row['size'] == (4096 if index == 0 else 0) and row['offset'] == 0,
                'wrong mount request')
        start, done, reply = (row[k] for k in ('start_ns', 'done_ns', 'reply_ns'))
        require(all(type(n) is int for n in (start, done, reply, row['delay_ms']))
                and prior <= start <= done <= reply and row['delay_ms'] == hold
                and reply - done >= hold * 1_000_000, 'wrong delay or operation times')
        prior = reply
    require(selected in names, 'missing delayed request')
    return lines[names.index(selected)]


def timeout_result(name, row, mode, serial):
    """For the older kernels check the entire original, shorter console verbatim."""
    require(mode in LATE, 'control must complete its workload')
    base = M['RESULTS']
    if name != 'x86_64-203fcd0':
        expected = (base / (name + '.serial.bin')).read_bytes()
        require(digest(expected) == row['serial_sha256'] and serial == expected, 'changed early refusal')
        return dict(console_identical=True)
    expected = (base / 'flush-x86_64-203fcd0/serial.bin').read_bytes()
    require(digest(expected) == row['serial_sha256'], 'changed original timeout console')
    lines, recorded = serial.splitlines(keepends=True), expected.splitlines(keepends=True)
    require(len(lines) == len(recorded) == 6 and lines[:4] == recorded[:4] and lines[5] == recorded[5],
            'different boot or shutdown')
    size, limit = (4096, 2_000_000_000) if mode == 'write' else (0, 30_000_000_000)
    pattern = (rf'Keruba block timeout op={mode} sector=0 bytes={size} elapsed_ns=([1-9][0-9]*) '
               rf'allowance_ns={limit}\r?\n')
    match = re.fullmatch(pattern.encode(), lines[4])
    require(match and int(match[1]) >= limit, 'wrong unanswered request')
    return dict(operation=mode, elapsed_ns=int(match[1]), allowance_ns=limit,
                console_identical=serial == expected)


@contextmanager
def device(case, args):
    """One local Unix socket inside the fresh private guest directory."""
    address = case / SOCKET
    require(not address.exists(), 'socket already exists')
    command = [args.nbdkit, '-f', '--exit-with-parent', '-t', '1', '-U', str(address),
               args.python_plugin, str(PLUGIN), 'case=' + str(case), 'mode=' + args.mode]
    version = subprocess.check_output([args.nbdkit, '--version'], text=True).strip()
    CHECK['write_json'](case / 'backend.json', dict(version=version, plugin_sha256=sha(PLUGIN), mode=args.mode))
    with (case / 'backend.log').open('xb') as log, subprocess.Popen(
            command, stdin=subprocess.DEVNULL, stdout=log, stderr=log) as process:
        try:
            end = time.monotonic() + 15
            while not address.is_socket():
                require(time.monotonic() < end and process.poll() is None, 'disk service did not start')
                time.sleep(.01)
            yield
            require(process.poll() is None, 'unexpected disk service exit')
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=30)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
                raise
    require(not (case / 'backend.log').read_bytes(), 'disk service diagnostics')


class Disk:
    def __init__(self, args):
        self.args = args

    def launch(self, case, command, timeout, requests, before):
        CHECK['sync_copy'](case / 'root.img')
        with device(case, self.args):
            CHECK['launch_case'](case, diagnostic_command(command), timeout, requests, before, sync=False)

    def replay(self, case, command):
        return diagnostic_command(command)


def late_mount(args, case, source, vm, row, task):
    kernel = vm.kernels['keruba']
    disk = case / 'root.img'
    if vm.x86:
        normal = WORK['AMD']['BOOT']['command']('cloud', vm.qemu, kernel, disk, vm.cpus)
    else:
        normal = CHECK['SYSTEMD_CONSOLE']['command'](vm.qemu, kernel, disk, vm.cpus, cloud=True)
    usual = CHECK['drive'](True, platform=vm.platform)
    planned = usual[:-2] + WORK['timer_request'](normal) + task[0]['drive'](task[1]) + usual[-2:]
    before = row['disk_before_sha256']
    M['check_plan'](row, normal, before, b''.join(data for _, data in planned))
    # No input can be delivered on a refused root. Do not turn a
    # shortened workload or a runner timeout into an accepted boot.
    if not args.review:
        WORK['HANDOFF']['boot_case'](case, source, before, normal, 240, [], launch=Disk(args).launch)
    require(read(case / 'launch.json') == dict(argv=diagnostic_command(normal), before=before)
            and not (case / 'stdin.bin').read_bytes(), 'different command or input')
    require((case / 'status.json').read_bytes() == b'0\n' and not (case / 'qemu-stderr.bin').read_bytes(),
            'QEMU did not finish cleanly')
    serial = (case / 'serial.bin').read_bytes()
    result = timeout_result(args.name, row, args.mode, serial)
    require(not source.samefile(disk) and sha(kernel) == row['kernel_sha256'], 'changed kernel or private copy')
    with source.open('rb') as old, disk.open('rb') as new:
        delta = D['compare'](old, new, before, row['disk_after_sha256'])
    return dict(timeout=result, serial_sha256=digest(serial), delta=delta)


def run(args):
    row = M['cases']()[args.name]
    label = row.get('phase') or row['step']
    require(bool(args.writer_disk) == (label == 'linux-to-keruba'), 'wrong input disk selection')
    require(sha(args.kernel) == row['kernel_sha256'], 'wrong kernel')
    out = args.out.resolve()
    vm = WORK['Server'](args.cloud_run.resolve(), out, args.kernel.resolve(), row['cpus'],
                        args.review, 1800, mask_fwupd_timer=True)
    source = args.writer_disk or vm.pristine
    require(vm.report['arch'] == row['arch'] and vm.report['qemu_sha256'] == row['qemu_sha256']
            and sha(source) == row['disk_before_sha256'], 'wrong fixture')
    task = M['workload'](row)
    case = out / label
    report = vm.report
    if args.mode in LATE:
        report['refused'] = late_mount(args, case, source, vm, row, task)
    else:
        boot, _ = vm.boot(label, 'keruba', task[0]['drive'](task[1]), source=source,
                          before=row['disk_before_sha256'], recorder=Disk(args))
        M['observe'](task, row, vm.serial, vm.reference, boot)
        require(sha(case / 'stdin.bin') == row['planned_input_sha256'], 'unexpected input')
    launch = read(case / 'launch.json')
    cmd = list(launch['argv'])
    cmd[0], cmd[cmd.index('-kernel') + 1] = '$QEMU', '$KERNEL'
    require(cmd == diagnostic_command(M['portable'](row['argv']))
            and launch['before'] == row['disk_before_sha256'], 'wrong diagnostic launch')
    backend = read(case / 'backend.json')
    require(backend['mode'] == args.mode and backend['plugin_sha256'] == sha(PLUGIN)
            and not (case / 'backend.log').read_bytes(), 'different disk service')
    lines = [json.loads(s) for s in (case / 'requests.jsonl').read_bytes().splitlines()]
    sample = trace_result(lines, args.mode)
    report.update(schema='keruba-mount-delay/1', fixture=args.name, backend=backend,
                  requests=lines, launch_sha256=sha(case / 'launch.json'))
    result = out / 'result.json'
    if args.review:
        require(read(result) == report, 'changed diagnostic observations')
    else:
        CHECK['write_json'](result, report)
    outcome = 'EXPECTED MOUNT REFUSAL' if args.mode in LATE else 'WORKLOAD PASSED'
    elapsed = (sample['reply_ns'] - sample['done_ns']) / 1e6
    print(f'{args.name} {args.mode} {outcome} after {elapsed:.2f} ms reply delay')


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('name', choices=M['cases']())
    cli.add_argument('mode', choices=DELAYS)
    cli.add_argument('out', type=Path)
    cli.add_argument('--cloud-run', type=Path, required=True)
    cli.add_argument('--kernel', type=Path, required=True)
    cli.add_argument('--writer-disk', type=Path)
    cli.add_argument('--nbdkit', default='nbdkit')
    cli.add_argument('--python-plugin', default='python')
    cli.add_argument('--review', action='store_true')
    run(cli.parse_args())


if __name__ == '__main__':
    main()
