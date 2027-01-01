#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Pass a high-numbered inode between Linux and the dynamic Keruba ext4 driver."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile

import fixture
import guest_profile

sys.path.insert(0, str(fixture.ROOT / 'scripts'))
import linux_smoke

TARGET = '/d134/f999'
RESULT = '/d134/renamed'
MOUNT = r'''#!/bin/sh
set -eu
export PATH=/bin
trap 'echo WIDE-FAIL; /bin/busybox poweroff -f; exit 1' EXIT
mount -t proc proc /proc
mount -n -t ext4 /dev/vda /mnt
src=/mnt/d134/f999
dst=/mnt/d134/renamed
ino=@INO@
'''
STEPS = {
    'seed': r'''[ "$(stat -c %i "$src")" = "$ino" ]
[ "$(stat -c %s "$src")" = 0 ]
echo linux-data > "$src"
''',
    'keruba': r'''[ "$(stat -c %i "$src")" = "$ino" ]
[ "$(cat "$src")" = linux-data ]
echo keruba-data > "$src"
mv "$src" "$dst"
ln "$dst" /mnt/d134/link
[ "$(stat -c %i /mnt/d134/link)" = "$ino" ]
[ "$(stat -c %h "$dst")" = 2 ]
rm /mnt/d134/link
sync
umount /mnt
mount -n -t ext4 /dev/vda /mnt
''',
    'verify': '',
}
READ_BACK = r'''[ ! -e "$src" ]
[ ! -e /mnt/d134/link ]
[ "$(stat -c %i "$dst")" = "$ino" ]
[ "$(stat -c %h "$dst")" = 1 ]
[ "$(cat "$dst")" = keruba-data ]
'''
DONE = r'''sync
umount /mnt
umount /proc
trap - EXIT
echo WIDE-PASS @PHASE@ "$ino"
/bin/busybox poweroff -f
exit 1
'''


def make_image(path, size_gib):
    """Build on the host. None of the image contents need a privileged mount."""
    with tempfile.TemporaryDirectory(dir=path.parent) as folder:
        root = Path(folder)
        for i in range(135):
            directory = root / f'd{i:03d}'
            directory.mkdir()
            for n in range(1000):
                (directory / f'f{n:03d}').touch()
        with path.open('xb') as f:
            f.truncate((size_gib << 30) if size_gib else (192 << 20))
        # Keep sparse fixtures small on the host. A 128 GiB volume
        # exercises 1,024 groups and sixteen primary descriptor blocks.
        options = (['-g', '32768', '-J', 'size=16', '-E', 'lazy_itable_init=1,lazy_journal_init=1']
                   if size_gib else ['-g', '8192', '-E', 'lazy_itable_init=0,lazy_journal_init=0'])
        subprocess.run(['mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096', '-I', '256',
                        '-m', '0', '-N', '147456', *options,
                        '-O', fixture.NATIVE_MODERN + ',has_journal',
                        '-L', 'keruba-wide', '-d', root, path], check=True)


def inspect(disk, phase):
    check = subprocess.check_output(['e2fsck', '-fn', disk], stderr=subprocess.STDOUT,
                                    env=dict(os.environ, LC_ALL='C'))
    (disk.parent / f'{phase}.e2fsck.log').write_bytes(check)
    if not re.search(rb'\b135146/147456 files\b', check):
        raise ValueError(f'unexpected filesystem counts after {phase}')
    path = RESULT if phase in ('keruba', 'verify') else TARGET
    report = subprocess.check_output(['debugfs', '-R', f'stat {path}', disk], text=True,
                                     env=dict(os.environ, LC_ALL='C'), stderr=subprocess.STDOUT)
    (disk.parent / f'{phase}.stat.log').write_text(report)
    found = re.search(r'^Inode: (\d+)\s+Type: regular\b', report, re.M)
    if not found or int(found[1]) <= 131072:
        raise ValueError(f'missing high inode after {phase}')
    return int(found[1])


def initrd(driver, phase, ino):
    script = MOUNT.replace('@INO@', str(ino)) + STEPS[phase]
    if phase != 'seed':
        script += READ_BACK
    script += DONE.replace('@PHASE@', phase)
    e = driver.ref.Entry
    entries = [item for item in driver.entries() if item.name != 'init']
    entries.extend([e('init', stat.S_IFREG | 0o755, script.encode()),
                    e('mnt', stat.S_IFDIR | 0o755),
                    e('dev/vda', stat.S_IFBLK | 0o600, major=254, minor=0)])
    names = {item.name for item in entries}
    for name in 'sh mount umount sync mv ln stat rm cat'.split():
        if 'bin/' + name not in names:
            entries.append(e('bin/' + name, stat.S_IFLNK | 0o777, b'busybox'))
    return driver.ref.pack_newc(entries)


def run(args):
    driver = guest_profile.Profile(args)
    qemu = linux_smoke.executable(args.qemu)
    linux = args.linux_image.expanduser().resolve(strict=True)
    driver.ref.require_digest(linux, fixture.X86['LINUX_SHA'] if driver.x86 else driver.ref.LINUX_IMAGE_SHA)
    keruba = args.kernel.expanduser().resolve(strict=True)
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    disk = out / 'disk.img'
    if args.fixture:
        # Always write to a new private copy.
        if sys.platform == 'darwin':
            subprocess.run(['cp', '-c', args.fixture.resolve(), disk], check=True)
        elif sys.platform.startswith('linux'):
            subprocess.run(['cp', '--sparse=always', args.fixture.resolve(), disk], check=True)
        else:
            if args.fixture.stat().st_size > 192 << 20:
                raise ValueError('a sparse copy is required for the larger fixture')
            shutil.copyfile(args.fixture, disk)
    else:
        make_image(disk, args.size_gib)
    ino = inspect(disk, 'initial')
    print(f'Checking ext4 inode {ino}', flush=True)
    results = {}
    for phase in STEPS:
        here = out / phase
        here.mkdir()
        kernel = keruba if phase == 'keruba' else linux
        cpio = here / 'init.cpio'
        cpio.write_bytes(initrd(driver, phase, ino))
        command = driver.command(qemu, kernel, cpio, disk, cpus=2)
        command[command.index('-m')+1] = '2048M'
        if phase == 'keruba':
            command[command.index('-append')+1] += ' keruba.cpus=2 keruba.audit=memory'
        (here / 'command.json').write_text(json.dumps(list(map(str, command)), indent=2) + '\n')
        raw, err, rc = linux_smoke.boot(command, args.timeout, here)
        failed = guest_profile.disk_shutdown_error(raw)
        marker = f'WIDE-PASS {phase} {ino}'.encode()
        end = b'Keruba power down' if phase == 'keruba' else b'reboot: Power down'
        if (rc or err or failed or raw.splitlines().count(marker) != 1 or end not in raw
                or any(w in raw for w in (b'WIDE-FAIL', b'Kernel panic', b'panicked at', b'EXT4-fs error'))
                or (phase == 'keruba' and (b'Keruba RAM total=' not in raw or b'Keruba MMU drained=' not in raw))
                or (phase != 'keruba' and b'Linux version 6.12.121 ' not in raw)):
            raise ValueError(f'{phase} failed, see {here}')
        if inspect(disk, phase) != ino:
            raise ValueError(f'inode number changed after {phase}')
        results[phase] = dict(kernel=driver.ref.digest(kernel), initrd=driver.ref.digest(cpio),
                              serial=sha256(raw).hexdigest(), inode=ino)
        print(f'{phase} passed and e2fsck found a clean filesystem', flush=True)
    (out / 'record.json').write_text(json.dumps(results, indent=2) + '\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='new output directory')
    parser.add_argument('--kernel', type=Path, required=True, help='dynamic-disk,paired Image or x86-64 ELF')
    parser.add_argument('--linux-image', type=Path, default=Path.home() / 'keruba-oracle/6.12.121/out/Image')
    source = parser.add_mutually_exclusive_group()
    source.add_argument('--large', dest='size_gib', action='store_const', const=64,
                        help='build a sparse 64 GiB image on a sparse filesystem')
    source.add_argument('--size-gib', type=int, choices=(64, 128),
                        help='build a sparse image of this size in GiB')
    source.add_argument('--fixture', type=Path, help='a clean copy of the original 135,000-file image')
    parser.add_argument('--timeout', type=int, default=1800)
    run(guest_profile.parse_args(parser))


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError, linux_smoke.SmokeError) as error:
        sys.exit(f'wide ext4: {error}')
