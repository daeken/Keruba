#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Read the first Xavier transcript or match it to the private serial recording."""
import argparse
import hashlib
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
RECORD = 'ba561f527bac144bc27e297c1d17d32f4b31d97eeed2beb5c6f88a6585d18884'
KERNEL_RECORD = 'a6f9a281a2b6df39d285e6813c5062f53e786dbd081f4319f9107ec6c60e1c8d'


def require(condition, error):
    if not condition:
        raise ValueError(error)


def checked(path, expected):
    data = path.read_bytes()
    require(len(data) == expected['bytes'] and hashlib.sha256(data).hexdigest() == expected['sha256'],
            f'changed file: {path}')
    return data


def check(raw=None, image=None, *, kernel=False, initrd=None, elf=None):
    folder = HERE / 'kernel' if kernel else HERE
    data = (folder / 'record.json').read_bytes()
    pinned = KERNEL_RECORD if kernel else RECORD
    require(hashlib.sha256(data).hexdigest() == pinned, 'changed record')
    record = json.loads(data)
    output = checked(folder / 'first-serial.bin', record['output'])
    excerpt = checked(folder / 'first-attempt.txt', record['excerpt']).decode()
    text = output.decode('ascii').replace('\r\n', '\n')
    require(excerpt.count(text) == 1, 'missing or repeated output')
    if kernel:
        # The prompt snapshot predates the first command. The exact space at
        # the end and the initial CRLF are part of the preserved console.
        first = record['prompt']
        require(first['start'] == record['output']['start'], 'wrong beginning of prompt')
        prompt = output[:first['end'] - first['start']]
        require(prompt.endswith(b'keruba$ ') and len(prompt) == first['bytes'] and
                hashlib.sha256(prompt).hexdigest() == first['sha256'], 'changed first prompt')
        commands = [line[8:] for line in output.splitlines() if line.startswith(b'keruba$ ')]
        sent = b'3' + b''.join(c + b'\r' for c in commands)
        require(commands[0] == b'uname -a' and commands[-1] == b'exit' and
                len(sent) == record['input']['bytes'] and
                hashlib.sha256(sent).hexdigest() == record['input']['sha256'], 'changed commands')
        for key, supplied in [('initrd', initrd), ('elf', elf)]:
            if supplied:
                checked(supplied, record[key])
                print('Matched', key)
    if raw:
        trace = checked(raw, record['raw'])
        start, end = record['output']['start'], record['output']['end']
        require(trace[start:end] == output and trace.count(output) == 1, 'different serial output')
        runs = []
        for a, b in record['excerpt']['ranges']:
            block = trace[a:b].decode('ascii').splitlines()
            runs.append('\n'.join(line.rstrip() for line in block))
        require('\n[… omitted …]\n'.join(runs) + '\n' == excerpt, 'excerpt differs from raw capture')
        print('Matched the first attempt and all selected byte ranges')
    if image:
        checked(image, record['image'])
        print('Image matches the file selected in CBoot')
    print(text, end='')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--raw', type=Path, help='original private first-attempt.rx or first-kernel.rx')
    parser.add_argument('--image', type=Path, help='original or reproduced arm64 Image')
    parser.add_argument('--kernel', action='store_true', help='check the first BusyBox boot')
    parser.add_argument('--initrd', type=Path, help='BusyBox initrd.cpio')
    parser.add_argument('--elf', type=Path, help='kernel ELF with symbols')
    args = parser.parse_args()
    if (args.initrd or args.elf) and not args.kernel:
        parser.error('--initrd and --elf require --kernel')
    check(args.raw, args.image, kernel=args.kernel, initrd=args.initrd, elf=args.elf)
