#!/usr/bin/env python3
"""Test power loss with two large unlinked files held open on a journaled root."""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import selectors
import shlex
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import test_orphan
import test_root

LINUX = test_root.LINUX
READY = b'HELD-CRASH-READY'

# A single child shell holds both read-only file descriptors through the marker.
# The host stops QEMU upon observing that complete line, without guest shutdown.
FORCED_STEPS = [
    "printf 'held marker\\n' > /root/held-marker",
    "printf ONE > /root/held-one", "printf TWO > /root/held-two",
    'truncate -s 25165824 /root/held-one', 'truncate -s 33554432 /root/held-two',
    'sync',
    'echo HELD-INODES:$(stat -c %i /root/held-one):$(stat -c %i /root/held-two)',
    'exec 7</root/held-one 8</root/held-two',
    'rm /root/held-one /root/held-two',
    '[ "$(dd bs=1 count=3 <&7 2>/dev/null)" = ONE ]',
    '[ "$(dd bs=1 count=3 <&8 2>/dev/null)" = TWO ]',
    'sync', "printf 'held marker\\n' | cmp - /root/held-marker",
    "printf 'HELD-CRASH-READY\\n'", 'exec /bin/busybox sleep 600',
]
VERIFY = ["printf 'held marker\\n' | cmp - /root/held-marker",
          '[ ! -e /root/held-one ]', '[ ! -L /root/held-one ]',
          '[ ! -e /root/held-two ]', '[ ! -L /root/held-two ]']


def forced_boot(command, out, timeout):
    """Stop only this QEMU process after the complete guest readiness line."""
    script = 'set -e; ' + '; '.join(FORCED_STEPS)
    inputs = ('/bin/sh -c ' + shlex.quote(script) + '\n').encode()
    if len(inputs) >= 1000:
        raise RuntimeError('forced guest command exceeds safe terminal line length')
    (out / 'forced.guest.txt').write_bytes(inputs)
    data = bytearray()
    sent = False
    reached = False
    deadline = time.monotonic() + timeout
    with (out / 'forced.serial.log').open('wb') as serial, (out / 'forced.stderr.log').open('wb') as stderr:
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr) as proc:
            try:
                with selectors.DefaultSelector() as watch:
                    watch.register(proc.stdout, selectors.EVENT_READ)
                    while watch.get_map() and not reached:
                        remaining = deadline - time.monotonic()
                        if remaining <= 0:
                            raise TimeoutError('forced guest timed out before readiness')
                        events = watch.select(remaining)
                        if not events:
                            raise TimeoutError('forced guest timed out before readiness')
                        for key, _ in events:
                            chunk = os.read(key.fd, 65536)
                            if not chunk:
                                watch.unregister(proc.stdout)
                                continue
                            data.extend(chunk)
                            serial.write(chunk)
                            serial.flush()
                            if len(data) > 4 * 1024 * 1024:
                                raise RuntimeError('forced guest serial output exceeded 4 MiB')
                            if not sent and b'keruba$ ' in data:
                                proc.stdin.write(inputs)
                                proc.stdin.flush()
                                sent = True
                            lines = bytes(data).replace(b'\r', b'').splitlines(keepends=True)
                            reached = any(line == READY + b'\n' for line in lines)
                if not sent or not reached or proc.poll() is not None:
                    raise RuntimeError('forced guest exited before the held-file marker')
                if any(bad in data for bad in (b'Kernel panic', b'Oops:', b'BUG:')):
                    raise RuntimeError('forced guest reported a kernel failure')
            finally:
                # Kill only the exact QEMU subprocess we created, including on
                # failure; never send shell exit or invoke guest poweroff.
                if proc.poll() is None:
                    proc.kill()
                proc.wait()
    lines = bytes(data).replace(b'\r', b'').splitlines()
    if lines.count(READY) != 1:
        raise RuntimeError('expected exactly one complete held-file readiness line')
    return bytes(data).replace(b'\r', b'')


def strict_check(label, image, out):
    try:
        report = fixture.check(image)
    except RuntimeError as error:
        (out / f'{label}.e2fsck.txt').write_text(str(error) + '\n')
        raise
    (out / f'{label}.e2fsck.txt').write_text(report)


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    clean, forced = out / 'clean.img', out / 'forced.img'
    digest = fixture.create(clean, boot=True, journal=True, inodes=args.inodes,
                            blocks_per_group=args.blocks_per_group)
    (out / 'clean.sha256').write_text(digest + '\n')
    test_orphan.copy_new(clean, forced)

    def command_for(kernel, image, readonly=False):
        command = driver['fixture_command'](qemu, kernel, None, image, cpus=args.cpus,
                                            root=True, readonly=readonly)
        if '-initrd' in command:
            raise RuntimeError('direct-root boot unexpectedly includes an initrd')
        return command

    command = command_for(other, forced)
    (out / 'forced.command.txt').write_text(shlex.join(map(str, command)) + '\n')
    print('forced: create and hold two sparse orphans', flush=True)
    serial = forced_boot(command, out, args.timeout)
    forced_hash = test_root.digest(forced)
    (out / 'forced.sha256').write_text(forced_hash + '\n')
    try:
        fixture.check(forced)
    except RuntimeError as error:
        (out / 'forced.e2fsck.txt').write_text(str(error) + '\n')
        (out / 'forced.chk').write_text(str(error) + '\n')
        if 'journal recovery required' not in str(error):
            raise
    else:
        raise RuntimeError('forced image unexpectedly passed strict check')
    logdump = "cat > /tmp/image; debugfs -R 'logdump -a' /tmp/image 2>&1"
    with forced.open('rb') as source:
        result = subprocess.run(fixture._docker(logdump), stdin=source, capture_output=True, check=True)
    (out / 'forced.logdump.txt').write_bytes(result.stdout + result.stderr)
    found = re.findall(rb'^HELD-INODES:(\d+):(\d+)$', serial, re.M)
    if len(found) != 1:
        raise RuntimeError('could not determine unique held inode numbers; see forced.serial.log')
    numbers = tuple(map(int, found[0]))
    state = test_orphan.disk_state(forced, numbers)
    (out / 'forced.state.json').write_text(json.dumps(state, indent=2) + '\n')
    if (len(set(numbers)) != 2 or not state['needs_recovery'] or len(state['chain']) != 2
            or set(state['chain']) != set(numbers)
            or any(not state['inodes'][str(i)]['allocated'] or
                   state['inodes'][str(i)]['links'] != 0 for i in numbers)):
        raise RuntimeError('forced image lacks exactly two allocated zero-link legacy orphans')
    for number, size in zip(numbers, (24, 32)):
        entry = state['inodes'][str(number)]
        if entry['size'] != size * 1024**2 or entry['sectors'] != 8:
            raise RuntimeError('held file was not sparse with one initialized block')
    if test_root.digest(forced) != forced_hash:
        raise RuntimeError('offline inspection changed forced image')

    def boot(label, kernel, image, readonly=False):
        command = command_for(kernel, image, readonly=readonly)
        (out / f'{label}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        steps = list(VERIFY)
        if kernel == linux and not readonly:
            steps += ['sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
        print(f'{label}: boot', flush=True)
        test_root.boot(command, steps, out / f'{label}.serial.log', out / f'{label}.stderr.log', args.timeout)
        strict_check(label, image, out)
        (out / f'{label}.sha256').write_text(test_root.digest(image) + '\n')

    recovered_states = []
    for label, kernel in (('recovered-linux', linux), ('recovered-keruba', other)):
        image = out / f'{label}.img'
        test_orphan.copy_new(forced, image)
        boot(label, kernel, image)
        state = test_orphan.disk_state(image, numbers)
        (out / f'{label}.state.json').write_text(json.dumps(state, indent=2) + '\n')
        if (state['needs_recovery'] or state['last_orphan'] or
                any(state['inodes'][str(i)]['allocated'] for i in numbers)):
            raise RuntimeError(f'{label} failed to reclaim both held inodes')
        recovered_states.append(state)
        if test_root.digest(forced) != forced_hash:
            raise RuntimeError('recovery changed forced image')
    if any(recovered_states[0][key] != recovered_states[1][key]
           for key in ('free_inodes', 'free_blocks')):
        raise RuntimeError('Linux and guest recovered counters differ')
    # Linux can leave the primary superblock counters at their pre-mount
    # values until recovery. The clean base is authoritative for both.
    base = test_orphan.disk_state(clean)
    lost = test_orphan.disk_state(forced)
    for key in ('free_inodes', 'free_blocks'):
        if recovered_states[0][key] != base[key] - 1:
            raise RuntimeError('only the marker should still occupy one inode and one block')
        if not args.linux_only and recovered_states[0][key] != lost[key] + 2:
            raise RuntimeError('expected exactly two reclaimed inodes and two data blocks')
    image = out / 'recovered-keruba.img'
    before = test_root.digest(image)
    boot('readback', linux, image, readonly=True)
    if test_root.digest(image) != before or test_root.digest(forced) != forced_hash:
        raise RuntimeError('readback changed a preserved image')
    print(f'held sparse orphan recovery passed: {out}', flush=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out', required=True, type=Path, help='new disposable local output directory')
    p.add_argument('--linux-only', action='store_true')
    p.add_argument('--kernel', type=Path, help='Keruba disk-enabled Image')
    p.add_argument('--linux-image', type=Path, default=LINUX)
    p.add_argument('--qemu', default='qemu-system-aarch64')
    p.add_argument('--blocks-per-group', type=int)
    p.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    p.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    p.add_argument('--timeout', type=int, default=120)
    args = p.parse_args()
    if args.linux_only == bool(args.kernel):
        p.error('choose exactly one of --linux-only or --kernel')
    if args.timeout <= 0:
        p.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f'held orphan recovery: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
