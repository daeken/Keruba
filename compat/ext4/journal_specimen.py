#!/usr/bin/env python3
"""Create and verify a Linux journal replay specimen in a new directory.

The initial image is deterministic. Linux's journal bytes can vary with commit
timestamps and scheduling; this script validates their structure and replay.
"""
import argparse
from pathlib import Path
import runpy
import shlex
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import test_root

LINUX = Path('~/keruba-oracle/6.12.121/out/Image').expanduser()


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    kernel = args.linux_image.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    clean, forced, recovered = (out / name for name in ('clean.img', 'forced.img', 'recovered.img'))
    digest = fixture.create(clean, boot=True, journal=True, inodes=args.inodes,
                            blocks_per_group=args.blocks_per_group)
    (out / 'clean.sha256').write_text(digest + '\n')
    with clean.open('rb') as source, forced.open('xb') as dest:
        shutil.copyfileobj(source, dest)
    steps = ['mkdir /root/journal', "printf 'journal-linux-write\\n' > /root/journal/content",
             'ln /root/journal/content /root/journal/hard', 'chmod 640 /root/journal/content',
             'sync', "printf 'journal-linux-write\\n' | cmp - /root/journal/content"]
    command = driver['fixture_command'](qemu, kernel, None, forced, cpus=args.cpus, root=True)
    (out / 'forced.command.txt').write_text(shlex.join(map(str, command)) + '\n')
    print('Linux forced poweroff after sync', flush=True)
    test_root.boot(command, steps, out / 'forced.serial.log', out / 'forced.stderr.log', args.timeout)
    with forced.open('rb') as source:
        source.seek(1024 + 0x60)
        incompat = int.from_bytes(source.read(4), 'little')
    if not incompat & 4:
        raise RuntimeError('forced image did not retain the journal recovery flag')
    forced_hash = test_root.digest(forced)
    try:
        fixture.check(forced)
    except RuntimeError as error:
        if 'journal recovery required' not in str(error):
            raise
        (out / 'forced.check.txt').write_text(str(error) + '\n')
    else:
        raise RuntimeError('strict checker unexpectedly accepted a recovery-needed image')
    if test_root.digest(forced) != forced_hash:
        raise RuntimeError('offline check changed the forced image')
    logdump = "cat > /tmp/image; debugfs -R 'logdump -a' /tmp/image 2>&1"
    with forced.open('rb') as source:
        result = subprocess.run(fixture._docker(logdump), stdin=source, capture_output=True, check=True)
    (out / 'forced.logdump.txt').write_bytes(result.stdout + result.stderr)
    if b'descriptor block' not in result.stdout or b'commit block' not in result.stdout:
        raise RuntimeError('forced image contains no observed committed journal transaction')
    (out / 'forced.sha256').write_text(test_root.digest(forced) + '\n')
    with forced.open('rb') as source, recovered.open('xb') as dest:
        shutil.copyfileobj(source, dest)
    verify = ["printf 'journal-linux-write\\n' | cmp - /root/journal/content",
              '[ "$(stat -c %a /root/journal/content)" = 640 ]',
              '[ "$(stat -c %h /root/journal/content)" = 2 ]',
              '[ "$(stat -c %i /root/journal/content)" = "$(stat -c %i /root/journal/hard)" ]',
              'sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
    command = driver['fixture_command'](qemu, kernel, None, recovered, cpus=args.cpus, root=True)
    (out / 'recovered.command.txt').write_text(shlex.join(map(str, command)) + '\n')
    print('Linux recovery and read-only remount', flush=True)
    test_root.boot(command, verify, out / 'recovered.serial.log', out / 'recovered.stderr.log', args.timeout)
    if b'recovery complete' not in (out / 'recovered.serial.log').read_bytes():
        raise RuntimeError('Linux did not report journal recovery')
    (out / 'recovered.e2fsck.txt').write_text(fixture.check(recovered))
    if test_root.digest(forced) != forced_hash:
        raise RuntimeError('recovery changed the preserved forced image')
    (out / 'recovered.sha256').write_text(test_root.digest(recovered) + '\n')
    print(f'recovery specimen verified: {out}')


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out', type=Path, required=True, help='new disposable local output directory')
    p.add_argument('--linux-image', type=Path, default=LINUX)
    p.add_argument('--qemu', default='qemu-system-aarch64')
    p.add_argument('--blocks-per-group', type=int)
    p.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    p.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    p.add_argument('--timeout', type=int, default=120)
    args = p.parse_args()
    if args.timeout <= 0:
        p.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f'journal specimen: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
