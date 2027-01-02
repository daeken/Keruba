#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify public Xavier records and, optionally, the saved first-build files."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
from zipfile import ZipFile


HERE = Path(__file__).resolve().parent


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check(data, entry, name):
    require(len(data) == entry['bytes'] and sha256(data).hexdigest() == entry['sha256'], name)


def validate(bundle):
    record = json.loads((HERE / 'record.json').read_text())
    for name, info in record['public_files'].items():
        check((HERE / name).read_bytes(), info, name)
    board = (HERE / 'xavier.txt').read_text()
    for which in ('built_checkout', 'subsequent_plain_clone'):
        checkout = record[which]
        for value in checkout.values():
            require(str(value) in board.splitlines(), which)
    for package in record['checked_rust_packages']:
        require(package + ': OK' in board.splitlines(), package)
    for name, info in record['builder_outputs'].items():
        require(info['sha256'] in board, name)
    log = (HERE / 'build.log').read_bytes()
    check(log, record['builder_outputs']['first-build.log'], 'build.log')
    require(log.decode() in board and 'worktree-clean' in board, 'compiler transcript')
    shell = (HERE / 'busybox.bin').read_bytes().splitlines()
    for line in (b'Keruba SMP online=4', b'uid=0(root) gid=0(root)', b'4',
                 b'Keruba-built-on-Xavier', b'Keruba SMP outstanding_at_stop=0', b'Keruba power down'):
        require(shell.count(line) == 1, str(line))
    require(any(line.startswith(b'Linux keruba 6.12.121-keruba ') for line in shell), 'uname')
    cases = record['qemu']['serial']
    names = [case['name'] for case in cases]
    require(len(names) == len(set(names)) == 26, 'smoke case count')
    require((HERE / 'smoke.txt').read_text().splitlines() == ['PASS ' + name for name in names],
            'smoke case list')
    print('Verified the checkout IDs, build log, recorded checksums, shell and 26 case names.')
    if bundle:
        with ZipFile(bundle) as files:
            for name, info in record['builder_outputs'].items():
                check(files.read(name), info, name)
            for name, info in record['public_files'].items():
                check(files.read(name), info, name)
            for case in cases:
                name = case['name']
                check(files.read('serial/' + name + '.bin'), case, name)
        print('Verified the saved Image, ELF, build output and all 26 serial recordings.')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bundle', type=Path, help='optional original Xavier build ZIP')
    validate(parser.parse_args().bundle)
