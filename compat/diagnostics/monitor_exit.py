#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare two monitor closing sequences in a stopped QEMU with no operating system or disk."""

import argparse
import hashlib
import json
from pathlib import Path
import runpy
import socket
import subprocess
from tempfile import TemporaryDirectory
import time


BLOCK = runpy.run_path(str(Path(__file__).with_name('block_latency.py')))
Monitor, require = BLOCK['Monitor'], BLOCK['require']
ADDRESS = 'stop.sock'
OPTIONS = ['-nodefaults', '-S', '-display', 'none', '-machine', 'none', '-qmp', 'unix:' + ADDRESS]
WAIT = 0.8


def once(command, confirm):
    with TemporaryDirectory() as folder, socket.socket(socket.AF_UNIX) as listener:
        listener.bind(str(Path(folder) / ADDRESS))
        listener.settimeout(5)
        listener.listen(1)
        with subprocess.Popen(command, cwd=folder, stdin=subprocess.DEVNULL,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
            try:
                connection, _ = listener.accept()
                with connection, connection.makefile('rwb') as stream:
                    connection.settimeout(5)
                    monitor = Monitor(stream)
                    monitor.call('qmp_capabilities')
                    initial = monitor.call('query-status')
                    require(initial['running'] is False and initial['status'] == 'prelaunch',
                            'expected a stopped machine')
                    start = time.monotonic_ns()
                    if confirm:
                        require(monitor.call('quit') == {}, 'unexpected reply to quit')
                    else:
                        connection.sendall(b'{"execute":"quit"}\n')
                try:
                    process.wait(timeout=WAIT)
                    outcome = 'clean' if process.returncode == 0 else 'error'
                except subprocess.TimeoutExpired:
                    outcome = 'pending'
            finally:
                # Only this test's own disposable, diskless QEMU can still be live.
                if process.poll() is None:
                    process.terminate()
                try:
                    out, err = process.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.communicate()
                    raise
            if outcome == 'clean':
                require(not out and not err, 'unexpected emulator diagnostics')
            return dict(outcome=outcome, elapsed_ns=time.monotonic_ns() - start,
                        exit=process.returncode, initial=initial)


def compare(qemu, kvm, n):
    args = OPTIONS + (['-accel', 'kvm'] if kvm else [])
    version = subprocess.check_output([qemu, '--version'], text=True).splitlines()[0]
    start = hashlib.sha256(qemu.read_bytes()).hexdigest()
    results = {}
    for mode in ('confirm', 'close'):
        results[mode] = [once([qemu, *args], mode == 'confirm') for _ in range(n)]
    require(hashlib.sha256(qemu.read_bytes()).hexdigest() == start, 'QEMU changed during comparison')
    return dict(version=version, qemu=start, options=args, results=results)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('qemu', type=Path, help='path to the local QEMU executable')
    parser.add_argument('--count', type=int, default=50, help='observations per method')
    parser.add_argument('--kvm', action='store_true', help='use KVM for the x86-64 comparison')
    args = parser.parse_args()
    if args.count < 1:
        parser.error('choose a positive count')
    data = compare(args.qemu.resolve(strict=True), args.kvm, args.count)
    print(json.dumps(data, indent=2, sort_keys=True))
    if any(row['outcome'] != 'clean' for row in data['results']['confirm']):
        parser.exit(1, 'At least one confirmed quit failed to exit cleanly.\n')
