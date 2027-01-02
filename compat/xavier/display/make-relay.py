#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a private relay bound to one serial host, station program and fixture.

This only writes a local file. Neither generation nor packaging contacts a board.
The trusted operator copies station.py and their local fixture to the same
directory on the serial host under the same basenames.
"""
import argparse
from hashlib import sha256
from pathlib import Path, PurePosixPath
import os
import re
from shlex import join, quote


def script(host, directory, station, fixture):
    if not re.fullmatch(r'[\w.][\w.@-]*', host, re.ASCII):
        raise ValueError('expected a host name, SSH alias or user@host')
    if not directory.is_absolute() or '..' in directory.parts:
        raise ValueError('expected an absolute serial-host directory')
    if station.name == fixture.name:
        raise ValueError('expected distinct station and fixture files')
    remote = ['cd ' + quote(str(directory))]
    for path in (station, fixture):
        if not re.fullmatch(r'[\w.][\w.-]*', path.name, re.ASCII):
            raise ValueError('expected simple file names')
        digest = sha256(path.read_bytes()).hexdigest()
        remote.append(f'test "$(shasum -a256 {path.name} |cut -d\' \' -f1)" = {digest}')
    remote.append('exec ' + join(['/opt/homebrew/bin/python3', '-Bu', station.name, fixture.name]))
    command = join(['/usr/bin/ssh', '-T', '-e', 'none', '-o', 'BatchMode=yes', '-o',
                    'StrictHostKeyChecking=yes', '-o', 'ConnectTimeout=8', '-o', 'ServerAliveInterval=10',
                    '-o', 'ServerAliveCountMax=3', '-o', 'ClearAllForwardings=yes', '-o',
                    'ForwardAgent=no', host, ' && '.join(remote)])
    return '''#!/bin/bash
set -euo pipefail
umask 077
cd "$(dirname "$0")"
export PATH=/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin
case "$# $*" in
    "1 --check") exec ''' + command + ''' --check ;;
    "0 "|"1 --half") ;;
    *) echo "ERROR Invalid display option" >&2; exit 2 ;;
esac
if [[ -t 0 || -t 1 ]]; then
    echo "ERROR Open Keruba Display or run relay --check." >&2
    exit 2
fi
python=/opt/homebrew/bin/python3
if ! "$python" -IB -c "from compression import zstd"; then
    echo "ERROR Homebrew Python 3.14 or later is required." >&2
    exit 1
fi
''' + command + ''' --boot "$@" | "$python" -IBu ./decode.py --allow-empty "$@"
'''


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host')
    parser.add_argument('directory', type=PurePosixPath)
    parser.add_argument('station', type=Path)
    parser.add_argument('fixture', type=Path)
    parser.add_argument('output', type=Path)
    args = parser.parse_args()
    os.umask(0o077)
    try:
        program = script(args.host, args.directory, args.station, args.fixture)
        with args.output.open('x') as stream:
            stream.write(program)
            os.fchmod(stream.fileno(), 0o700)
    except (ValueError, OSError) as error:
        parser.error(str(error))


if __name__ == '__main__':
    main()
