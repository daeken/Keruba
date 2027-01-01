#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check Xavier transcripts and optionally match the private serial recordings."""
import argparse
import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
STORAGE_RECORDS = {
    'alpine-drives': '8342d3e482015a7cac9ce7339c4492227b7d4224887c22bc888f53355b230268',
    'partition-tables': '07a6fe9b318a7883f1783223d91f2f2426c325259f657e4ecf6d6a3fdb41010f',
    'emmc-handoff': '23ecb83dee74980d7215c2538224c769712f8e7dc35d96695b0c21670c1b5c76',
    'first-disk-read': 'b662069788b2f14b03786f712e895358a52de5a7ebc8f255bd0ad009cd316570',
    'storage': 'd48fec84ad64e707e89cc1d4563da784e6d5fc79d95255e24affee149b33305b',
}
RECORD = 'ba561f527bac144bc27e297c1d17d32f4b31d97eeed2beb5c6f88a6585d18884'
KERNEL_RECORD = 'a6f9a281a2b6df39d285e6813c5062f53e786dbd081f4319f9107ec6c60e1c8d'
MEMORY_RECORD = 'f3cc63c5a85624c04a54f60f699f274a6a2804c9900b3a96d858f0c250f1b5e9'
ALPINE_RECORD = 'd481b4cbb02fd45eee9ab8818b3d6b5f5ff5fce7d14c64742570a31a91edd89a'
SMP_RECORD = '0cacfa03e15c633aadb1e90c79e6c9823faffabbbc3aa686722fcb9bab01ebbf'


def require(condition, error):
    if not condition:
        raise ValueError(error)


def checked(path, expected):
    data = path.read_bytes()
    require(len(data) == expected['bytes'] and hashlib.sha256(data).hexdigest() == expected['sha256'],
            f'changed file: {path}')
    return data


def check_repeats(folder, record, output, repeat_raw):
    # Use the same workload contract as the live test. The two clusters'
    # physical affinities distinguish these logs from the QEMU rehearsal.
    sys.path.insert(0, str(HERE.parents[2] / 'scripts'))
    from xavier_linux import check_smp
    require(check_smp(output, 4, physical=True) == record['result'], 'first SMP result differs')
    again = checked(repeat_raw, record['repeat_raw']) if repeat_raw else None
    for number, row in enumerate(record['repeats'], start=2):
        data = row['output']
        serial = checked(folder / f'boot-{number}.bin', data)
        result = check_smp(serial, 4, physical=True)
        require(result == row['result'], f'SMP result differs at boot {number}')
        if again is not None:
            require(again[data['start']:data['end']] == serial, 'different repeat capture')
        print(f"Boot {number} passed with {result['online']} CPUs and {result['migrations']} migrations")


def check(raw=None, image=None, *, kernel=False, smp=False, alpine=False, memory=False, initrd=None,
          elf=None, repeat_raw=None, storage=None):
    if alpine or memory or storage == 'alpine-drives':
        sys.path.insert(0, str(HERE))
        import alpine_check
        mode, pin = ('alpine', ALPINE_RECORD) if alpine else ('memory', MEMORY_RECORD)
        if storage:
            mode, pin = storage, STORAGE_RECORDS[storage]
        return alpine_check.check(mode, pin, checked, require, raw=raw,
                                  image=image, initrd=initrd, elf=elf)
    folder, pinned = HERE, RECORD
    if storage:
        folder, pinned = HERE / storage, STORAGE_RECORDS[storage]
    if kernel:
        folder, pinned = HERE / 'kernel', KERNEL_RECORD
    if smp:
        folder, pinned = HERE / 'smp', SMP_RECORD
    data = (folder / 'record.json').read_bytes()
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
    if smp:
        check_repeats(folder, record, output, repeat_raw)
    if kernel or smp or storage:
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
    parser.add_argument('--raw', type=Path, help='private recording of the selected first boot')
    parser.add_argument('--image', type=Path, help='original or reproduced arm64 Image')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--kernel', action='store_true', help='check the first BusyBox boot')
    mode.add_argument('--smp', action='store_true', help='check three physical SMP boots')
    mode.add_argument('--alpine', action='store_true', help='check the first physical Alpine boot')
    mode.add_argument('--memory', action='store_true', help='check the million-file Xavier boot')
    mode.add_argument('--storage', nargs='?', const='storage', choices=STORAGE_RECORDS,
                      help='check the first storage handoff or a later device run')
    parser.add_argument('--repeat-raw', type=Path, help='private repeat-boots.rx for the SMP runs')
    parser.add_argument('--initrd', type=Path, help='initrd archive for the selected boot')
    parser.add_argument('--elf', type=Path, help='kernel ELF with symbols')
    args = parser.parse_args()
    if args.storage and args.storage != 'alpine-drives' and args.initrd:
        parser.error('the standalone storage Image has no initrd')
    if (args.initrd or args.elf) and not (
            args.kernel or args.smp or args.alpine or args.memory or args.storage):
        parser.error('--initrd and --elf require a matching boot selection')
    if args.repeat_raw and not args.smp:
        parser.error('--repeat-raw requires --smp')
    check(**vars(args))
