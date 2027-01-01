# SPDX-License-Identifier: MIT
"""Offline validation of the physical Alpine boots. Never execute a guest image."""
import hashlib
import json
import re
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


def check_drives(text, folder, record, checked, require):
    """Compare both real device runs and all five independently repeated reads."""
    control = checked(folder / 'linux-control.txt', record['linux-control.txt']).decode('ascii')
    hashes = checked(folder / 'linux-dd55.txt', record['linux-dd55.txt']).decode('ascii')
    for marker in ['Keruba SMP online=4', 'Keruba PCIe C0 Gen3 x4',
                   'mmcblk0 sectors=61079552 partitions=42 read_only=true',
                   'nvme0n1 sectors=1000215216 partitions=1 read_only=true',
                   'MUSL-THREADS done', 'Alpine Linux 3.25.1 / aarch64',
                   'Keruba SMP outstanding_at_stop=0', 'Keruba SMP parked=3',
                   'Keruba power down'] + [f'MUSL-THREAD {n:02} PASS' for n in range(1, 7)]:
        require(text.count(marker) == 1, f'missing or repeated marker: {marker}')
    require(text.count('block read_only=1/1 sector_bytes=512') == 2, 'expected read-only nodes')
    require(control.count('block read_only=0/0 sector_bytes=512') == 2, 'wrong Linux control')
    # Superblock fields such as mount times can change across a reboot.
    def stable(rows):
        return sorted(re.sub(r' ext4=[a-f0-9]{8} window=', ' window=', line)
                      for line in rows.splitlines() if line.startswith(('storage ok ', 'crc32 ')))
    require(len(stable(text)) == 4 and stable(text) == stable(control), 'different disk geometry or CRCs')
    mmc, table_m, part_m, nvme, table_n, part_n, high = hashes.splitlines()
    require((mmc, nvme) == ('mmcblk0', 'nvme0n1'), 'unknown Linux device')
    for dev, bs, skip, count, digest in [
            (mmc, 512, 1, 33, table_m), (nvme, 512, 1, 33, table_n),
            (mmc + 'p1', 4096, 20480, 1024, part_m),
            (nvme + 'p1', 4096, 20480, 1024, part_n),
            (nvme + 'p1', 4096, 100663296, 1024, high)]:
        command = f'dd if=/dev/{dev} bs={bs} skip={skip} count={count} | sha256sum'
        result = f'{digest}\n{count}+0 records in\n{count}+0 records out\n'
        require(re.fullmatch(r'[0-9a-f]{64}  -', digest) and text.count(command + '\n' + result) == 1,
                f'different read at {dev} block {skip}')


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
    # ash wraps long commands at the right margin, using CR CR LF.
    clean = data.replace(b'\r\r\n', b'') if mode == 'alpine-drives' else data
    require(transcript(clean) == readable, 'different terminal transcript')
    prompt = record['prompt']
    through = data[:prompt['bytes']]
    require(through.endswith(b'keruba-alpine$ \x1b[6n') and
            hashlib.sha256(through).hexdigest() == prompt['sha256'], 'changed first prompt')
    if mode == 'alpine-drives':
        check_drives(readable.decode('ascii'), folder, record, checked, require)
    else:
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
