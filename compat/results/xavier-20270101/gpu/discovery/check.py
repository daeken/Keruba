# SPDX-License-Identifier: MIT
"""Decode the public GV11B TOP records and optionally replay both private captures."""

import argparse
import hashlib
import json
from pathlib import Path
import re

HERE = Path(__file__).resolve().parent
PIN = '8e04f9e33b6f691dede2e1882c0744e4c2440191f17ee753ab9b32a89be5c3be'
WARNING = ('WARNING: at platform/drivers/fmon/fmon.c:456', 'invalid clock 41 rate 0')
STATE = 'State { powered: false, clocks: [true, false, false] }'
CLOCKS = [(40, 38400000), (41, 114750000), (42, 204000000)]
ENGINES = [
    (0, 0, 0, 0, 12, 12, 0x400000, 64),
    (0x13, 0, 2, 0, 5, 6, 0x104000, 15),
    (0x13, 1, 3, 0, 6, 7, 0x104000, 16),
    (0x13, 2, 1, 1, 7, 21, 0x104000, 17),
]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def fingerprint(data):
    return {'bytes': len(data), 'sha256': hashlib.sha256(data).hexdigest()}


def projection(raw):
    clean = raw.replace(b'\xff\xe1', b'').replace(b'\xff\xe2', b'')
    wanted = tuple(line.encode('ascii') for line in WARNING)
    lines = (line.decode('ascii') for line in clean.splitlines()
             if line.startswith(b'Keruba GPU ') or line in wanted)
    return '\n'.join(lines) + '\n'


def common(text, expect_warning):
    start = f'Keruba GPU initial {STATE}\n'
    finish = f'Keruba GPU released {STATE}\nKeruba GPU GV11B chipset=0x15b revision=0xa1\n'
    require(text.startswith(start) and text.endswith(finish), 'GPU identity or restored power state differs')
    clocks = [(int(clock), int(rate))
              for clock, rate in re.findall(r'^Keruba GPU clock=(\d+) hz=(\d+)$', text, re.M)]
    require(clocks == CLOCKS and 'Keruba GPU PG27=1\n' in text
            and 'Keruba GPU BOOT0=0x15b000a1\n' in text, 'power, clocks or BOOT0 differs')
    warning = '\n'.join(WARNING)
    if expect_warning:
        require(f'Keruba GPU PG27=1\n{warning}\nKeruba GPU clock=41 hz=114750000\n' in text,
                'first clock 41 warning or its ordering differs')
    else:
        require(all(line not in text for line in WARNING), 'unexpected monitor warning in TOP capture')


def decode(words):
    engines, packet = [], {}
    for word in words:
        tag = word & 3
        require(tag != 0 and tag not in packet, 'invalid or duplicated TOP packet type')
        packet[tag] = word & 0x7fffffff
        if word & 0x80000000:
            continue
        require(set(packet) == {1, 2, 3}, 'incomplete TOP chain')
        data, routing, kind = (packet[tag] for tag in (1, 2, 3))
        require(not data & (1 << 30) and data & 4 and routing & 0x3c == 0x3c,
                'TOP record address, fault or routing fields are invalid')
        engines.append((kind >> 2, (data >> 26) & 15, (routing >> 26) & 15, (routing >> 21) & 15,
                        (routing >> 15) & 31, (routing >> 9) & 31, data & 0xfff000, (data >> 3) & 127))
        packet.clear()
    require(not packet, 'unterminated TOP chain')
    return engines


def topology(text):
    require('Keruba GPU MC=0x40000000 TOP gpc=1 tpc/gpc=4 fbp=1 ce=3\n' in text,
            'MC_ENABLE or hardware unit counts differ')
    rows = re.findall(r'^Keruba GPU TOP\[(\d+)\]=(0x[0-9a-f]{8})$', text, re.M)
    require([int(index) for index, _ in rows] == list(range(12)), 'missing or reordered raw TOP words')
    fields = re.findall(r'^Keruba GPU kind=(0x[0-9a-f]+) instance=(\d+) engine=(\d+) runlist=(\d+) '
                        r'intr=(\d+) reset=(\d+) base=(0x[0-9a-f]+) fault=Some\((\d+)\)$', text, re.M)
    reported = [tuple(int(value, 0) for value in row) for row in fields]
    engines = decode(int(word, 16) for _, word in rows)
    require(engines == reported == ENGINES, 'decoded TOP fields differ from the hardware record')
    require('Keruba GPU GR runlist=0 async CE2 runlist=1\n' in text, 'async CE2 route differs')


def replay(directory, phase):
    for name, expected in phase['raw'].items():
        require(fingerprint((directory / name).read_bytes()) == expected, f'archive differs: {name}')
    raw = (directory / 'first-gpu.bin').read_bytes()
    require((directory / 'first-gpu.rx').read_bytes().endswith(raw), 'GPU capture is not the frozen RX suffix')
    require(projection(raw) == (HERE / phase['transcript']).read_text(), 'sanitized GPU transcript differs')
    require((directory / 'source-tree').read_text().strip() == phase['tree'], 'archived source tree differs')


def check(archives):
    raw = (HERE / 'record.json').read_bytes()
    require(fingerprint(raw)['sha256'] == PIN, 'public record changed')
    for run, phase in json.loads(raw)['runs'].items():
        path = HERE / phase['transcript']
        require(fingerprint(path.read_bytes()) == phase['public'], f'{run}: public transcript changed')
        text = path.read_text()
        common(text, expect_warning=run == '82')
        if run == '83':
            topology(text)
        if archives[run] is not None:
            replay(archives[run], phase)
            print(f'{run}: private capture matches')
    print('Verified GV11B identity and all four TOP engine records, including CE2 on runlist 1')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--first-archive', type=Path, help='unpacked run 82 capture directory')
    parser.add_argument('--top-archive', type=Path, help='unpacked run 83 capture directory')
    args = parser.parse_args()
    try:
        check({'82': args.first_archive, '83': args.top_archive})
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
