#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Open a private developer shell on the kernel from the second rebuild."""
import argparse
import fcntl
import json
import os
from pathlib import Path
import subprocess
from tempfile import NamedTemporaryFile

from fixture import SIZE, digest
from review import require, review
from run import clean_fs, copy_disk, machine


def filesystem(disk):
    check = subprocess.run(['e2fsck', '-fn', disk.absolute()], env=dict(os.environ, LC_ALL='C'),
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    require(check.returncode == 0 and clean_fs(check.stdout),
            'developer disk did not pass read-only checks\n' + check.stdout)


def launch(args, source):
    arch = source.get('arch', 'x86_64')
    base = args.cycle / 'second/root.img'
    kernel = args.cycle / 'second/kernel'
    accel = args.accel or source.get('accel', 'kvm')
    folder = args.workspace
    disk = folder / 'root.img'
    receipt = folder / 'session.json'
    # Validate the machine before making any copies. QEMU only sees the
    # workspace disk, with the serial console connected to this terminal.
    argv = machine(args.qemu or f'qemu-system-{arch}', kernel.resolve(strict=True),
                   disk.absolute(), args.outbound, arch, accel)
    identity = dict(arch=arch, commit=source['commit'], tree=source['tree'],
                    kernel=source['kernel'], base=source['runs']['second']['disk_after'])
    require(digest(kernel) == identity['kernel'] and digest(base) == identity['base'],
            'kernel or original build disk changed')
    if args.resume:
        require(folder.is_dir() and not folder.is_symlink() and
                receipt.is_file() and not receipt.is_symlink(), 'not a saved workspace')
    else:
        folder.mkdir(mode=0o700)
    lock = os.open(folder / 'session.lock', os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.resume:
            saved = json.loads(receipt.read_text())
            require(saved['schema'] == 1 and saved['source'] == identity, 'different bootstrap')
            expected = saved['disk']
        else:
            copy_disk(base, disk)
            expected = identity['base']
        require(disk.is_file() and not disk.is_symlink() and disk.stat().st_nlink == 1
                and not disk.samefile(base) and disk.stat().st_size == SIZE
                and digest(disk) == expected, 'unexpected workspace disk')
        filesystem(disk)
        print('Booting', arch, source['commit'][:7],
              'with outbound access' if args.outbound else 'offline', flush=True)
        print('The checkout is /work/Keruba. Type exit to shut down and save your changes.', flush=True)
        subprocess.run(argv, check=True)
        filesystem(disk)
        require(digest(kernel) == identity['kernel'] and digest(base) == identity['base'],
                'original media changed during session')
        data = dict(schema=1, source=identity, disk=digest(disk))
        with NamedTemporaryFile('w', dir=folder, delete=False) as temp:
            json.dump(data, temp, indent=2, sort_keys=True)
            temp.write('\n')
        os.replace(temp.name, receipt)
        print('Saved', folder, 'after a clean filesystem check. Add --resume to use it again.')
    finally:
        os.close(lock)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('cycle', type=Path, help='completed cycle with the second build disk')
    cli.add_argument('workspace', type=Path, help='new private directory, retained across boots')
    cli.add_argument('commit')
    cli.add_argument('tree')
    cli.add_argument('--sha256', help='expected kernel SHA-256')
    cli.add_argument('--resume', action='store_true', help='open a previously saved workspace')
    cli.add_argument('--outbound', action='store_true', help='allow outbound connections for this boot')
    cli.add_argument('--accel', choices=('kvm', 'hvf', 'tcg'))
    cli.add_argument('--qemu')
    args = cli.parse_args()
    os.umask(0o077)
    source = review(args.cycle / 'evidence', args.commit, args.tree, args.sha256)
    launch(args, source)


if __name__ == '__main__':
    main()
