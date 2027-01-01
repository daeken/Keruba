#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Retain or independently replay the first CPU-counted small-root musl comparison."""

import argparse
import json
from pathlib import Path
import re
import runpy


HERE = Path(__file__).resolve().parent
OUT = HERE.parent / 'results/shared-anon-20270101'
CHECK = runpy.run_path(str(HERE / 'check.py'))
PAIR = CHECK['PAIRED']
REC = runpy.run_path(str(HERE.parent / 'threads/record.py'))
ARM = PAIR['arm_tools']()
require, sha = REC['require'], REC['sha']
ARCHES = ('aarch64', 'x86_64')
RUNS = [(arch, cpus) for arch in ARCHES for cpus in (1, 4)]
NAMES = ('linux-1', 'linux-2', 'keruba-1', 'keruba-2')
RUNNER = '70baa9102f37b0535a6dbec778dfe5c34c3ba795dba3f9b755b5d98b66070b3f'
REV = 'd6b2b82d9c8506de1df241c78c5eed928808f52a'
PINS = {
    'aarch64': {
        'build': 'd9ea6e354808f93d09d72d0f7734593b0a2d8008623c714719643bb9dd907e3f',
        'linux': ARM['LINUX_IMAGE_SHA'],
        'keruba': '29b35c998dc852ffe16e83248b7052e0b524efa56fecb3eadfc8e7144ab98f21',
        'qemu': 'bc1a2abefbf006430f8aac798aaaf66e64e1c4888e8778ccbcd817267a736522',
    },
    'x86_64': {
        'build': '02d2e0cdf77defc7ce15976708cae136a8956a10a246486c31fb0ab6f5020b4a',
        'linux': PAIR['x86_tools']()['LINUX_SHA'],
        'keruba': '79185f7db41981c09f33ed88849bcfe2b2a9a647fa83d4336bafd6f2114fc62f',
        'qemu': '88fb2f499f4851e7eb66fbac5f9e9e337202c3d108b482cae010c8d895f66b59',
    },
}


def command(arch, cpus, qemu, kernel, payload):
    return PAIR['command'](qemu, kernel, payload, arch, 'initramfs', cpus,
                           'kvm' if arch == 'x86_64' else None)


def observe(data, arch, cpus, guest, *, suite=None, require_worker=True):
    if suite is None:
        suite = CHECK['suite_for'](cpus)
    cases = PAIR['parse_serial'](data, guest, suite=suite)
    require(cases == suite.cases, 'wrong case result or CPU count')
    lines = data.splitlines()
    boot = lines[:lines.index(suite.prefix + b'BEGIN')]
    shutdown = lines[lines.index(suite.prefix + b'END') + 1:-1]
    if guest == 'keruba':
        machine, level = ((b'arm64 / FDT', b'EL0') if arch == 'aarch64' else (b'x86_64 / PVH', b'CPL3'))
        require(len(boot) == (4 if cpus == 4 else 3)
                and boot[0].startswith(b'Keruba ' + machine + b' ')
                and boot[1].startswith(b'Keruba initrd ') and boot[1].endswith(b', 16384 frames')
                and boot[2].startswith(b'Keruba ' + level + b' /init entry=')
                and (cpus == 1 or boot[3] == b'Keruba SMP online=4'), 'wrong Keruba boot')
        counters = ARM['check_keruba_shutdown'](shutdown, cpus)
        if cpus == 4 and require_worker:
            require(any(row['runs'] for row in counters['per_cpu'][1:]), 'no worker ran')
        return {'cases': cases, 'shutdown': counters}
    if arch == 'aarch64':
        online = f'smp: Brought up 1 node, {cpus} CPU'.encode() + (b's' if cpus == 4 else b'')
        require([m[2] for m in REC['BANNER'].finditer(data)] == [REC['REDACTION']]
                and sum(line.endswith(online) for line in boot) == 1
                and any(line.endswith(b'Run /init as init process') for line in boot),
                'wrong Arm Linux boot')
    else:
        # The pinned x86 reference boots with "quiet". Init itself reads affinity.
        require(not boot and not shutdown, 'unexpected quiet Linux console')
    return {'cases': cases}


def entry(arch, cpus, name, data, original):
    guest = name.split('-')[0]
    retained = sha(data)
    redacted = arch == 'aarch64' and guest == 'linux'
    require(re.fullmatch('[a-f0-9]{64}', original) and (retained != original) == redacted,
            'wrong original digest or redaction')
    return {'boot': name, 'serial_sha256': retained, 'original_sha256': original,
            'qemu_status': 0, 'stderr_sha256': sha(b''), **observe(data, arch, cpus, guest)}


def evidence(out, *, runs=None, builds=None):
    capture = runs is not None
    report = {'schema': 'keruba-shared-anon-archive/1', 'revision': REV, 'runner_sha256': RUNNER,
              'redaction': 'Arm Linux build banner user@host only', 'runs': []}
    if capture:
        out.mkdir(parents=True)
        (out / '.gitattributes').write_text('*.bin binary\n')
    else:
        saved = json.loads((out / 'manifest.json').read_bytes())
    for i, arch in enumerate(ARCHES):
        build = out / arch / 'build.json'
        if capture:
            build.parent.mkdir()
            build.write_bytes((builds[i] / 'build.json').read_bytes())
        require(PAIR['digest'](build) == PINS[arch]['build'], 'wrong build recipe')
        if capture:
            require(PAIR['digest'](builds[i] / 'initramfs.cpio') == json.loads(build.read_bytes())['payload_sha256'],
                    'wrong built initramfs')
    for index, (arch, cpus) in enumerate(RUNS):
        pin = PINS[arch]
        payload = json.loads((out / arch / 'build.json').read_bytes())['payload_sha256']
        inputs = {'linux': pin['linux'], 'keruba': pin['keruba'], 'payload': payload}
        record = {'arch': arch, 'cpus': cpus, 'inputs': inputs, 'qemu_sha256': pin['qemu'],
                  'command': command(arch, cpus, '$QEMU', '$KERNEL', '$INITRAMFS'), 'boots': []}
        if capture:
            source = runs[index]
            raw = json.loads((source / 'manifest.json').read_bytes())
            require(raw['arch'] == arch and raw['cpus'] == cpus and raw['profile'] == 'initramfs'
                    and raw['schema'] == CHECK['SUITE'].schema and raw['result'] == 'pass'
                    and raw['runner_sha256'] == RUNNER and raw['qemu']['sha256'] == pin['qemu']
                    and raw['boots_per_kernel'] == 2 and [b['name'] for b in raw['boots']] == list(NAMES)
                    and {k: d['sha256'] for k, d in raw['inputs'].items()} == inputs, 'wrong run or inputs')
        for j, name in enumerate(NAMES):
            guest = name.split('-')[0]
            file = out / arch / f'{cpus}cpu-{name}.bin'
            if capture:
                boot = raw['boots'][j]
                stream = (source / name / 'serial.log').read_bytes()
                original = sha(stream)
                require(not (source / name / 'qemu-stderr.log').read_bytes()
                        and boot['logs'] == {'serial.log': original, 'qemu-stderr.log': sha(b'')}
                        and type(boot['qemu_status']) is int and boot['qemu_status'] == 0
                        and boot['guest'] == guest and boot['differences'] == {}
                        and boot['cases'] == CHECK['suite_for'](cpus).cases
                        and boot['command'] == command(arch, cpus, raw['qemu']['path'],
                                                        raw['inputs'][guest]['path'], raw['inputs']['payload']['path']),
                        'changed launch, result or console')
                if arch == 'aarch64':
                    stream = REC['shareable_serial'](stream, guest)
                file.write_bytes(stream)
            else:
                original = saved['runs'][index]['boots'][j]['original_sha256']
            record['boots'].append(entry(arch, cpus, name, file.read_bytes(), original))
        report['runs'].append(record)
    if capture:
        (out / 'manifest.json').write_text(REC['json_text'](report), encoding='utf-8')
    else:
        require(REC['json_text'](saved) == REC['json_text'](report), 'changed evidence')
    return report


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    tasks = cli.add_subparsers(required=True)
    save = tasks.add_parser('capture', help='archive a fresh copy of the original comparison')
    save.add_argument('--runs', nargs=4, type=Path, required=True, metavar=('ARM1', 'ARM4', 'X861', 'X864'))
    save.add_argument('--builds', nargs=2, type=Path, required=True, metavar=('ARM', 'X86'))
    save.add_argument('--out', type=Path, required=True)
    replay = tasks.add_parser('review')
    replay.add_argument('--out', type=Path, default=OUT)
    args = cli.parse_args()
    try:
        if hasattr(args, 'runs'):
            evidence(args.out, runs=args.runs, builds=args.builds)
        evidence(args.out)
    except (ValueError, TypeError, IndexError, KeyError, OSError, ARM['ObservationError']) as exc:
        cli.exit(1, f'shared anonymous archive: {exc}\n')
    print('Verified 16 small-root Linux and Keruba boots')


if __name__ == '__main__':
    main()
