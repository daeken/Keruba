#!/usr/bin/env python3
"""Bounded, no-initrd, direct-root ext4 interoperability test."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import selectors
import shlex
import shutil
import struct
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import guest_profile
import group_checks

LINUX = Path('~/keruba-oracle/6.12.121/out/Image').expanduser()
COMMON = [
    '[ "$(/bin/busybox echo root-exec)" = root-exec ]',
    "printf 'KERUBA-EXT4-RW\\n' | cmp - /hello",
    '[ "$(id -u)" = 0 ]', 'umask 022',
    '[ -d /proc ]',
]
VERIFY_K = [
    "printf 'keruba-created\\n' | cmp - /root/interop/one",
    "printf 'keruba-created\\n' | cmp - /root/interop/one-link",
    '[ "$(stat -c %a /root/interop/one)" = 640 ]',
    '[ "$(stat -c %h /root/interop/one)" = 2 ]',
    '[ "$(stat -c %i /root/interop/one)" = "$(stat -c %i /root/interop/one-link)" ]',
    '[ "$(readlink /root/interop/one-sym)" = one ]',
]
VERIFY_L = [
    "printf 'linux-created\\n' | cmp - /root/interop/two",
    '[ "$(stat -c %a /root/interop/two)" = 600 ]',
]
STAGES = [
    COMMON + [
        'umask 022', 'mkdir /root/interop',
        "printf 'keruba-created\\n' > /root/interop/one",
        'chmod 640 /root/interop/one',
        'ln /root/interop/one /root/interop/one-link',
        'ln -s one /root/interop/one-sym',
        'sync /root/interop/one',
    ] + VERIFY_K,
    COMMON + VERIFY_K + [
        "printf 'linux-created\\n' > /root/interop/two",
        'chmod 600 /root/interop/two', 'sync /root/interop/two',
    ] + VERIFY_L,
    COMMON + VERIFY_K + VERIFY_L + [
        "printf 'keruba-again\\n' > /root/interop/final",
        'sync /root/interop/final',
        "printf 'keruba-again\\n' | cmp - /root/interop/final",
    ],
    COMMON + VERIFY_K + VERIFY_L + [
        "printf 'keruba-again\\n' | cmp - /root/interop/final",
        'if (printf forbidden > /root/interop/readonly-write) 2>/dev/null; then exit 77; fi',
        '[ ! -e /root/interop/readonly-write ]',
        "stat -f -c '%i %l %t %s %S %b %f %a %c %d' /", 'df -k /', 'df -ki /',
        'cmp /proc/mounts /proc/self/mounts',
    ],
]


def digest(path):
    result = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            result.update(chunk)
    return result.hexdigest()


SHELL_EXIT = b'exit\n'
SHELL_STATUS = re.compile(rb'^ROOT-STATUS:[0-9]+\r*\n', re.MULTILINE)


def shell_commands(steps):
    script = 'set -e; ' + '; '.join(steps) + '; echo ROOT-TEST-PASS'
    return ('/bin/sh -c ' + shlex.quote(script) + '\necho ROOT-STATUS:$?\n').encode()


def shell_input(steps):
    """All stdin bytes in order, including the final shutdown request."""
    return shell_commands(steps) + SHELL_EXIT


def boot(command, steps, log, err, timeout):
    """Wait for the login shell prompt before feeding commands and require shutdown."""
    inputs = shell_commands(steps)
    raw = bytearray()
    sent = exiting = False
    deadline = time.monotonic() + timeout
    with log.open('wb') as serial, err.open('wb') as stderr, subprocess.Popen(command, stdin=subprocess.PIPE,
                                                     stdout=subprocess.PIPE, stderr=stderr) as proc:
        try:
            with selectors.DefaultSelector() as watch:
                watch.register(proc.stdout, selectors.EVENT_READ)
                while watch.get_map():
                    remaining = deadline - time.monotonic()
                    if remaining <= 0:
                        raise TimeoutError('guest did not finish before timeout')
                    events = watch.select(remaining)
                    if not events:
                        raise TimeoutError('guest did not finish before timeout')
                    for key, _ in events:
                        chunk = os.read(key.fd, 65536)
                        if not chunk:
                            watch.unregister(proc.stdout)
                            continue
                        raw.extend(chunk)
                        serial.write(chunk)
                        serial.flush()
                        if len(raw) > 4 * 1024 * 1024:
                            raise RuntimeError('guest serial output exceeded 4 MiB')
                        if not sent and b'keruba$ ' in raw:
                            proc.stdin.write(inputs)
                            proc.stdin.flush()
                            sent = True
                        # BusyBox init runs poweroff -f when ash exits. Wait
                        # for the status line to reach the host first, so a
                        # fast shutdown cannot discard pending UART output.
                        elif sent and not exiting and SHELL_STATUS.search(raw):
                            proc.stdin.write(SHELL_EXIT)
                            proc.stdin.flush()
                            exiting = True
            status = proc.wait(timeout=max(0.1, deadline - time.monotonic()))
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
    if error := guest_profile.disk_shutdown_error(raw):
        raise RuntimeError(f'{error}; see {log}')
    lines = bytes(raw).replace(b'\r', b'').splitlines()
    if (not exiting or status != 0 or lines.count(b'ROOT-TEST-PASS') != 1
            or lines.count(b'ROOT-STATUS:0') != 1
            or not any(b'Power down' in line or b'Keruba power down' in line for line in lines)
            or any(bad in raw for bad in (b'Kernel panic', b'Oops:', b'BUG:'))):
        raise RuntimeError(f'guest failed (QEMU status {status}); see {log}')


def check_space(image, log):
    """Compare the read-only view to the actual ext4 superblock."""
    with image.open('rb') as source:
        source.seek(1024)
        sb = source.read(1024)
    inodes, total, reserved, free, unused = struct.unpack_from('<5I', sb)
    left, right = struct.unpack_from('<QQ', sb, 0x68)
    fsid = left ^ right
    ident = f'{fsid & 0xffffffff:08x}{fsid >> 32:08x}'
    overhead = struct.unpack_from('<I', sb, 0x248)[0]
    if not 0 < overhead < total:
        raise RuntimeError('invalid ext4 filesystem overhead')
    blocks = total - overhead
    available = max(0, free - reserved - min(total // 50, 4096))
    stat = f'{ident} 255 ef53 4096 4096 {blocks} {free} {available} {inodes} {unused}'.encode()
    lines = log.read_bytes().replace(b'\r', b'').splitlines()
    rows = [line.split() for line in lines if line.startswith(b'/dev/root ')]
    if lines.count(stat) != 1 or len(rows) != 2:
        raise RuntimeError(f'unexpected statfs or df output in {log}')
    for row, counts in zip(rows, [(blocks * 4, (blocks - free) * 4, available * 4),
                                  (inodes, inodes - unused, unused)]):
        if len(row) != 6 or row[-1] != b'/' or tuple(map(int, row[1:4])) != counts:
            raise RuntimeError(f'df counters differ from disk in {log}')


def run(args):
    driver = guest_profile.Profile(args)
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    disk = out / 'root.img'
    print('creating bootable fixture', flush=True)
    initial = driver.create(disk, boot=True, modern=args.modern, journal=args.journal,
                             size_mib=args.size_mib, inodes=args.inodes,
                             blocks_per_group=args.blocks_per_group)
    (out / 'initial.sha256').write_text(initial + '\n')
    if args.cross_groups:
        original = group_checks.counts(disk, out / 'groups-initial.json')
    for index, kernel in enumerate((other, linux, other, other)):
        readonly = index == 3
        before = digest(disk)
        command = driver.command(qemu, kernel, None, disk, cpus=args.cpus,
                                         readonly=readonly, root=True)
        if '-initrd' in command:
            raise RuntimeError('direct-root boot unexpectedly includes an initrd')
        (out / f'boot-{index}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        print(f'boot {index}: {kernel}' + (' (read-only)' if readonly else ''), flush=True)
        # BusyBox poweroff -f skips Linux's userspace shutdown sequence.
        # End the Linux write mount before that forced poweroff. Keruba
        # drains tasks and finishes the volume in its own shutdown path.
        steps = group_checks.STAGES[index] if args.cross_groups else STAGES[index]
        if kernel == linux and not readonly:
            steps = steps + ['sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
        boot(command, steps, out / f'boot-{index}.serial.log',
             out / f'boot-{index}.stderr.log', args.timeout)
        after = digest(disk)
        if readonly:
            if before != after:
                raise RuntimeError('read-only guest changed the image')
            check_space(disk, out / f'boot-{index}.serial.log')
        report = driver.check(disk)
        (out / f'boot-{index}.e2fsck.log').write_text(report)
        (out / f'boot-{index}.sha256').write_text(after + '\n')
        if args.cross_groups:
            counts = group_checks.counts(disk, out / f'groups-{index}.json')
            group_checks.check(original, counts, index, args.linux_only,
                               driver.busybox.stat().st_size, args.blocks_per_group)
        print(f'boot {index}: passed, e2fsck clean', flush=True)
    print(f'direct-root interoperability passed: {out}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--modern', action='store_true', help='use modern ext4 feature defaults')
    parser.add_argument('--journal', action='store_true', help='use modern features with an internal journal')
    parser.add_argument('--cross-groups', action='store_true',
                        help='write, read and reclaim a file on a four-group volume')
    parser.add_argument('--size-mib', type=int, default=16)
    parser.add_argument('--blocks-per-group', type=int)
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    parser.add_argument('--out', type=Path, required=True, help='new local directory')
    parser.add_argument('--linux-image', type=Path, default=LINUX)
    parser.add_argument('--kernel', type=Path, help='Keruba Image with disk support')
    parser.add_argument('--linux-only', action='store_true')
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--timeout', type=int, default=120, help='seconds per boot')
    parser.add_argument('--native-tools', action='store_true', help='use e2fsprogs from PATH')
    args = guest_profile.parse_args(parser)
    if args.cross_groups:
        if not (args.modern or args.journal) or args.size_mib not in (16, 512):
            parser.error('--cross-groups requires a modern or journaled disk of 16 or 512 MiB')
        blocks = args.size_mib * 64
        if args.blocks_per_group not in (None, blocks):
            parser.error('--cross-groups requires exactly four equal groups')
        args.blocks_per_group = blocks
    if args.inodes == 4096 and not (args.modern or args.journal):
        parser.error('--inodes 4096 requires --modern or --journal')
    if args.linux_only == bool(args.kernel):
        parser.error('choose exactly one of --linux-only or --kernel')
    if args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        print(f'root interop: {exc}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
