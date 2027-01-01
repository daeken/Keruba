# SPDX-License-Identifier: MIT
"""Offline validation of the physical Alpine boots. Never execute a guest image."""
import hashlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[2] / 'scripts'))
import xavier_alpine as alpine

RAM_BYTES = 34_099_691_520
FIRST = (24576, 150000)
REPEATS = (((30720, 1000000), 2048),)


def transcript(data):
    text = data.decode('ascii').replace('\x1b[6n', '').replace('\r\n', '\n')
    return ('\n'.join(row.rstrip() for row in text.split('\n')).rstrip() + '\n').encode()


def result(data, mode):
    if mode == 'memory':
        return alpine.observe(data, physical=True, ram_bytes=RAM_BYTES, capacity=FIRST,
                              shared=256, repeats=REPEATS)
    if mode != 'alpine':
        raise ValueError('unknown capture')
    marker = b'INODE-CHECK START files=150000\r\n'
    if data.count(marker) != 1:
        raise ValueError('missing or repeated inode start')
    stop = data.index(marker) + len(marker)
    prefix = alpine.first_capacity_prefix(data[:stop], RAM_BYTES, FIRST)
    tail = data[stop:]
    if not tail.startswith(b'^C\r\nkeruba-alpine$ \x1b[6nexit\r\n') or b'INODE-CHECK' in tail:
        raise ValueError('expected the interrupted inode check and exit')
    if not tail.endswith(b'Keruba power down\r\n') or b'Keruba SMP outstanding_at_stop=0\r\n' not in tail:
        raise ValueError('incomplete shutdown')
    prefix['inode_result'] = 'interrupted'
    prefix['shutdown'] = True
    return prefix


def check(mode, digest, checked, require, *, raw, image, initrd, elf):
    folder = HERE / mode
    raw_record = (folder / 'record.json').read_bytes()
    require(hashlib.sha256(raw_record).hexdigest() == digest, 'changed board record')
    record = json.loads(raw_record)
    data = checked(folder / 'first-serial.bin', record['output'])
    readable = checked(folder / 'first-attempt.txt', record['excerpt'])
    require(transcript(data) == readable, 'different terminal transcript')
    prompt = record['prompt']
    through = data[:prompt['bytes']]
    require(through.endswith(b'keruba-alpine$ \x1b[6n') and
            hashlib.sha256(through).hexdigest() == prompt['sha256'], 'changed first prompt')
    require(result(data, mode) == record['result'], 'different Alpine results')
    if raw:
        trace = checked(raw, record['raw'])
        start, end = record['output']['start'], record['output']['end']
        require(trace[start:end] == data and trace.count(data) == 1, 'different serial bytes')
        require(trace.count(b'Enter choice:') >= 1, 'missing boot selection')
    for key, path in [('image', image), ('initrd', initrd), ('elf', elf)]:
        if path:
            checked(path, record[key])
    print(readable.decode('ascii'), end='')
