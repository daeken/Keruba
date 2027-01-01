#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Read the first Xavier transcript or match it to the private serial recording."""
import argparse
import hashlib
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
RECORD = 'ba561f527bac144bc27e297c1d17d32f4b31d97eeed2beb5c6f88a6585d18884'


def require(condition, error):
    if not condition:
        raise ValueError(error)


def checked(path, expected):
    data = path.read_bytes()
    require(len(data) == expected['bytes'] and hashlib.sha256(data).hexdigest() == expected['sha256'],
            f'changed file: {path}')
    return data


def check(raw=None, image=None):
    data = (HERE / 'record.json').read_bytes()
    require(hashlib.sha256(data).hexdigest() == RECORD, 'changed record')
    record = json.loads(data)
    output = checked(HERE / 'first-serial.bin', record['output'])
    excerpt = checked(HERE / 'first-attempt.txt', record['excerpt']).decode()
    text = output.decode('ascii').replace('\r\n', '\n')
    require(excerpt.count(text) == 1, 'missing or repeated output')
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
    parser.add_argument('--raw', type=Path, help='original private first-attempt.rx')
    parser.add_argument('--image', type=Path, help='original or reproduced arm64 Image')
    args = parser.parse_args()
    check(args.raw, args.image)
