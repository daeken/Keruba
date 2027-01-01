#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Drive one disposable Arm virt or x86-64 q35 boot. Outbound access is opt-in."""

import json
import os
from pathlib import Path
import re
import runpy
import selectors
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / 'scripts'))
from linux_x86 import qemu_command

PROMPT = b'builder# '
STATUS = r"""printf '\nGuest status %d\n' "$?";"""
POWER_OFF = 'exit 0'


ARCHES = ('x86_64', 'aarch64')
ACCELS = {'x86_64': ('kvm', 'tcg'), 'aarch64': ('hvf', 'kvm', 'tcg')}


def machine(qemu, kernel, root, network, arch='x86_64', accel='kvm'):
    if arch not in ARCHES or accel not in ACCELS[arch]:
        raise ValueError('unsupported developer machine')
    if arch == 'aarch64':
        # The Ubuntu serial launcher already describes virt, its disk, GIC,
        # NIC and entropy source. TLS needs a current clock on both kernels.
        command = runpy.run_path(str(HERE.parent / 'ubuntu/console.py'))['command']
        argv = command(qemu, str(kernel), str(root), 1)
        rtc = argv.index('-rtc')
        del argv[rtc:rtc + 2]
        if accel != 'tcg':
            argv[argv.index('-cpu') + 1] = 'host'
        argv[argv.index('-accel') + 1] = accel
    else:
        argv = qemu_command(qemu, kernel, None, cpus=1, accel=accel, network=True,
                            disk=root, root=True)
    argv[argv.index('-m') + 1] = '3072M'
    if network:
        # No forwarded ports. Only builds that fetch GitHub use this option.
        index = argv.index('-netdev') + 1
        if argv[index] != 'user,id=net0,restrict=on,ipv6=off':
            raise ValueError('unexpected base network configuration')
        argv[index] = 'user,id=net0,ipv6=off'
    return argv


def dialogue(commands):
    if not commands or any(not c or '\n' in c or '\r' in c for c in commands):
        raise ValueError('expected nonempty single-line commands')
    return [line for c in commands for line in (c, STATUS)] + [POWER_OFF]


def interact(argv, run, lines, timeout):
    start = time.monotonic()
    pending = list(lines)
    data = b''
    with (run / 'serial.log').open('xb', buffering=0) as log, selectors.DefaultSelector() as selector:
        proc = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, bufsize=0)
        try:
            selector.register(proc.stdout, selectors.EVENT_READ)
            while True:
                remaining = timeout - (time.monotonic() - start)
                if remaining <= 0 or not selector.select(remaining):
                    raise TimeoutError(f'{run} exceeded {timeout} seconds')
                chunk = os.read(proc.stdout.fileno(), 65536)
                if not chunk:
                    break
                log.write(chunk)
                data = (data + chunk)[-len(PROMPT):]
                if data == PROMPT and pending:
                    line = pending.pop(0)
                    if line != STATUS:
                        print(f'{run.name} {time.monotonic()-start:.2f}s $ {line}', flush=True)
                    proc.stdin.write(line.encode() + b'\n')
                    data = b''
            result = proc.wait(timeout=10)
            if result or pending:
                raise RuntimeError(f'{run} QEMU status {result}, {len(pending)} unsent commands')
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
            proc.stdin.close()
            proc.stdout.close()


def clean_fs(report):
    lines = report.splitlines()
    return (len(lines) == 7 and lines[0].startswith('e2fsck ')
            and all(lines[i].startswith(f'Pass {i}:') for i in range(1, 6))
            and re.fullmatch(r'keruba-build: \d+/65536 files \([0-9.]+% non-contiguous\), '
                             r'\d+/524288 blocks', lines[-1]) is not None)


def transcript(path):
    # Keep the original bytes in serial.log. The public text representation
    # removes carriage returns and trailing whitespace from Linux boot messages.
    raw = path.read_bytes().replace(b'\r', b'').decode('utf-8')
    return '\n'.join(s.rstrip() for s in raw.splitlines()) + '\n'


def outputs(serial, commands):
    """Return one output per command, tied to its own status and next prompt."""
    lines = serial.splitlines()
    prompts = [i for i, line in enumerate(lines) if line.startswith('builder# ')]
    if [lines[i].removeprefix('builder# ') for i in prompts] != dialogue(commands):
        raise ValueError('unexpected or missing guest command')
    blocks = []
    for start, status, end in zip(prompts[0:-1:2], prompts[1::2], prompts[2::2], strict=True):
        if lines[status + 1:end] != ['', 'Guest status 0']:
            raise ValueError(f'missing command status after {lines[start]}')
        blocks.append('\n'.join(lines[start + 1:status]))
    return blocks


def check_exit(serial, commands, linux, arch='x86_64'):
    statuses = [line for line in serial.splitlines() if line.startswith('Guest status ')]
    if statuses != ['Guest status 0'] * len(commands):
        raise ValueError(f'missing or failed guest commands: {statuses}')
    banner, mode = ('Keruba arm64 / FDT ', 'EL0') if arch == 'aarch64' else (
        'Keruba x86_64 / PVH ', 'CPL3')
    if linux:
        if ('Keruba x86_64 / PVH' in serial or 'Keruba arm64 / FDT' in serial
                or not serial.rstrip().endswith('reboot: Power down')):
            raise ValueError('missing Linux power-off')
    elif not (serial.startswith(banner) and f'Keruba {mode} /sbin/init ' in serial
              and serial.rstrip().endswith('Keruba power down')):
        raise ValueError('missing Keruba boot or shutdown')


def copy_disk(image, root):
    """Clone a disposable disk beside the test output on APFS or Linux."""
    if root.exists() or root.is_symlink():
        raise FileExistsError(root)
    flags = ['-c'] if sys.platform == 'darwin' else ['--sparse=always', '--reflink=auto']
    subprocess.run(['cp', *flags, image.absolute(), root.absolute()], check=True)
    root.chmod(0o600)


def boot(qemu, kernel, image, run, commands, *, network, linux, timeout, arch, accel):
    run.mkdir()
    root = run / 'root.img'
    copy_disk(image, root)
    argv = machine(qemu, kernel.resolve(strict=True), root.absolute(), network, arch, accel)
    lines = dialogue(commands)
    (run / 'launch.json').write_text(json.dumps(dict(argv=argv, lines=lines), indent=2) + '\n')
    start = time.monotonic()
    try:
        interact(argv, run, lines, timeout)
    finally:
        with (run / 'e2fsck.log').open('xb') as log:
            status = subprocess.run(['e2fsck', '-fn', root], env=dict(os.environ, LC_ALL='C'),
                                    stdout=log, stderr=subprocess.STDOUT).returncode
    if status or not clean_fs((run / 'e2fsck.log').read_text()):
        raise ValueError(f'{run} failed read-only ext4 review')
    text = transcript(run / 'serial.log')
    check_exit(text, commands, linux, arch)
    print(f'{run.name} powered down cleanly, ext4 OK ({time.monotonic()-start:.2f}s)', flush=True)
    return text
