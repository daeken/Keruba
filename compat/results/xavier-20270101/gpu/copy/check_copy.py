# SPDX-License-Identifier: MIT
"""Check the first Xavier CE2 copy and optionally replay the private captures."""

import argparse
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'discovery'))
from check import common, fingerprint, projection as gpu_lines, require, topology

PIN = 'b5b72364d8029e27440858f0c68cf5eb277db9c22a046b1c117ef74c331bd31b'
SELECT = re.compile(r'^Keruba GPU (?:initial |clock=|PG27=|BOOT0=|MC=|GR runlist=|PBDMA=|'
                    r'CE2 served |reg\[0x(?:000200|002004|002008|100800|100ec0|100c80|104028)\]|'
                    r'(?:bound|executed|stop) Snapshot |GET=|BAR2=|released |CE2 copy=|GV11B )')
ADDRESS_FIELDS = {'instance': 'bound', 'runlist_base': 'owned', 'pb_fetch': 'mapped'}


def excerpt(text):
    result = []
    for line in text.splitlines():
        if not SELECT.match(line):
            continue
        if ' Snapshot ' in line:
            for key, label in ADDRESS_FIELDS.items():
                line = re.sub(rf'\b{key}: [1-9a-f][0-9a-f]*', f'{key}: {label}', line)
        if re.fullmatch(r'Keruba GPU BAR2=0xa[0-9a-f]{7}', line):
            line = 'Keruba GPU BAR2=bound'
        result.append(line)
    return '\n'.join(result) + '\n'


def registers(text, offset):
    return [int(value, 16) for value in re.findall(rf'^Keruba GPU reg\[{offset}\]=0x([0-9a-f]+)$', text, re.M)]


def fabric(text):
    common(re.sub(r'^Keruba GPU CE2 copy=.*\n', '', text, flags=re.M), expect_warning=False)
    required = ('Keruba GPU MC=0x40000000 TOP gpc=1 tpc/gpc=4 fbp=1 ce=3',
                'Keruba GPU GR runlist=0 async CE2 runlist=1', 'Keruba GPU CE2 served by PBDMA2')
    require(all(line in text.splitlines() for line in required), 'engine topology or serving PBDMA differs')
    mapping = re.search(r'^Keruba GPU PBDMA=\[(\d+), (\d+), (\d+)\]$', text, re.M)
    require(mapping is not None and tuple(map(int, mapping.groups())) == (1, 1, 2),
            'PBDMA masks do not route runlist 1 exclusively through PBDMA2')
    expected = {'0x000200': [0x40000100, 0x40200100, 0x40000000],
                '0x002004': [0x00200003], '0x002008': [512], '0x100800': [2],
                '0x100ec0': [2], '0x100c80': [0x08208001], '0x104028': [1]}
    require(all(registers(text, offset) == values for offset, values in expected.items()),
            'fabric enable, MMU, cache or PCE readback differs')


def snapshot(text, stage):
    row = re.search(rf'^Keruba GPU {stage} Snapshot \{{ (.+) \}}$', text, re.M)
    require(row is not None, f'missing {stage} snapshot')
    return row[0], dict(re.findall(r'\b(\w+): ([a-z0-9]+)(?=,| \})', row[0]))


def copy_verified(text):
    bound, before = snapshot(text, 'bound')
    executed, after = snapshot(text, 'executed')
    stop, end = snapshot(text, 'stop')
    for stage, values, put in ((bound, before, '0'), (executed, after, '1')):
        require(values['instance'] == 'bound' and values['runlist_base'] == 'owned' and
                values['channel'] == '3' and values['runlist_status'] == '2' and
                all(values[key] == put for key in ('gp_put', 'gp_get', 'gp_fetch')),
                'runlist publication or PBDMA fetch differs')
    require(all(end[key] == '0' for key in ('instance', 'channel', 'runlist_status', 'scheduler')),
            'channel still bound or runlist active at stop')
    require(int(end['preempt'], 16) & (1 << 20) == 0 and int(end['status'], 16) & (7 << 13) == 0
            and int(end['engine_status'], 16) & ((7 << 13) | (1 << 31)) == 0,
            'preempt, PBDMA or CE2 did not reach idle')
    for line, values in ((bound, before), (executed, after), (stop, end)):
        require('intr: [0, 0]' in line and all(values[key] == '0' for key in ('fifo_intr', 'ce_intr', 'mmu_fault')),
                'copy snapshots have an interrupt or MMU fault')
    events = ('Keruba GPU BAR2=bound', bound, 'Keruba GPU GET=0 PUT=0 fence=0x00000000',
              'Keruba GPU GET=1 PUT=1 fence=0x6b72dc13', executed, stop,
              'Keruba GPU BAR2=0x40000000', 'Keruba GPU reg[0x000200]=0x40000000',
              'Keruba GPU released State { powered: false, clocks: [true, false, false] }',
              'Keruba GPU CE2 copy=64 token=0x6b72dc13 data_and_guards=true')
    lines = text.splitlines()
    require(all(event in lines for event in events), 'missing fence, guarded copy or restore result')
    order = [lines.index(event) for event in events]
    require(order == sorted(order), 'GPU lifecycle order differs')


def replay(directory, run, phase):
    for name, expected in phase['raw'].items():
        require(fingerprint((directory / name).read_bytes()) == expected, f'{run}: archive differs: {name}')
    raw = (directory / 'first-gpu.bin').read_bytes()
    require((directory / 'first-gpu.rx').read_bytes().endswith(raw), f'{run}: original RX suffix differs')
    text = gpu_lines(raw)
    topology(text)
    require(excerpt(text) == (HERE / phase['transcript']).read_text(), f'{run}: public excerpt differs')
    require((directory / 'source-tree').read_text().strip() == phase['tree'], f'{run}: source tree differs')
    if run == '85':
        arena = re.search(r'^Keruba GPU DMA Addresses \{ (.+) \} token=0x6b72dc13$', text, re.M)
        require(arena is not None, 'recorded DMA arena missing')
        dma = {key: int(value, 16) for key, value in re.findall(r'(\w+): ([0-9a-f]+)', arena[1])}
        require(f'Keruba GPU BAR2=0x{0xa0000000 | (dma["bar2_ramin"] >> 12):08x}\n' in text,
                'active BAR2 pointer does not match its arena')
        for stage in ('bound', 'executed'):
            _, state = snapshot(text, stage)
            require(int(state['instance'], 16) == 0xa0000000 | (dma['channel_ramin'] >> 12) and
                    int(state['runlist_base'], 16) == 0x20000000 | (dma['runlist'] >> 12),
                    'active instance or runlist pointer does not match its arena')


def check(archives):
    raw = (HERE / 'record.json').read_bytes()
    require(fingerprint(raw)['sha256'] == PIN, 'public record changed')
    for run, phase in json.loads(raw)['runs'].items():
        path = HERE / phase['transcript']
        require(fingerprint(path.read_bytes()) == phase['public'], f'{run}: public transcript changed')
        text = path.read_text()
        fabric(text)
        if run == '85':
            copy_verified(text)
        if archives[run] is not None:
            replay(archives[run], run, phase)
            print(f'{run}: private capture matches')
    print('Verified the GV11B fabric and first CE2 copy with fence, data, guards and teardown')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fabric-archive', type=Path, help='unpacked run 84 capture directory')
    parser.add_argument('--copy-archive', type=Path, help='unpacked run 85 capture directory')
    args = parser.parse_args()
    try:
        check({'84': args.fabric_archive, '85': args.copy_archive})
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
