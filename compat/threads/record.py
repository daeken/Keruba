#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Retain or replay the eight native pthread baseline boots from 2026-12-31."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
BASE = runpy.run_path(str(HERE / 'base.py'))
RESULT = HERE.parent / 'results/threads-20261231'
REVISION = 'cdfbd2d9c77478bf18b0474707b5db64d7fb0799'
LINUX = '6.12.121'
CASE_NAMES = (
    'identity-tls', 'shared-fd', 'mutex', 'condition-wake', 'condition-timeout',
    'thread-signal', 'thread-exit', 'join-wake', 'repeat', 'worker-exec',
    'worker-exit-group', 'leader-exit', 'worker-fork',
)
CASES = {f'{number:02d}': name for number, name in enumerate(CASE_NAMES, 1)}
ARCHES = {'a': 'aarch64', 'x': 'x86_64'}
CPUS = (1, 4)
SYSTEMS = ('linux', 'keruba')
INPUTS = {
    'aarch64': {
        'machine': 'virt-10.0', 'accel': 'tcg', 'qemu_version': '11.1.4',
        'qemu_executable_sha256': 'bc1a2abefbf006430f8aac798aaaf66e64e1c4888e8778ccbcd817267a736522',
        'disk_sha256': '344f3562c55cc89aee202a2a083c79632ad6cdee17b053fd6d932ac71b5be08d',
        'pthread_sha256': '5b9974a21f85e4632486a8eb70eac5c751077115817e5b90ade8b3b2cc962fb1',
        'linux_sha256': '3f7de53d70a08dd6c0e82df9662562bb6165f6d6edb6612dbdbdba9f1ac48096',
        'keruba_sha256': '65fb20f4b06e24025afadfa5c55a01291ed073d85df5f827145d7cc83c79adca',
    },
    'x86_64': {
        'machine': 'pc-q35-9.2', 'accel': 'kvm', 'qemu_version': '9.2.1',
        'qemu_launcher_sha256': '88fb2f499f4851e7eb66fbac5f9e9e337202c3d108b482cae010c8d895f66b59',
        'disk_sha256': '177beff426cbf7676c6f9cc12ca336b94860c9b4812e8f9e1ae856f8cc418bef',
        'pthread_sha256': '1d26fda6fb721099c7c8e147284207b036d7a2e9b49e773f8406cf94a1b744a6',
        'linux_sha256': '8a666e952fbc3f0a646c3c080f4fa04efff23da1200c13f06b1ae4d8f398d32b',
        'keruba_sha256': '8bcbc799b7bf50c1555012900cda395f242380c26ce5cfebbc4e8070d7b04c58',
    },
}
PAYLOAD_SHA = '3380f2f27f1d58e4b62c91505f5034dfab459f7b8b97b509bc42daf121ba64b2'
STAMP = rb'\[\s*[0-9]+\.[0-9]+\] '
BANNER = re.compile(rb'(?m)^(' + STAMP + rb'Linux version 6\.12\.121 \()([^()\r\n]+)(\))')
REDACTION = b'build identity redacted'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def json_text(data):
    return json.dumps(data, indent=2, sort_keys=True) + '\n'


def profiles():
    for short, arch in ARCHES.items():
        for cpus in CPUS:
            for system in SYSTEMS:
                yield f'{system}-{short}{cpus}', arch, cpus, system


def portable_argv(argv):
    """Keep all arguments except the three host paths."""
    require(isinstance(argv, list) and argv and all(isinstance(arg, str) for arg in argv),
            'invalid QEMU command')
    argv = argv.copy()
    argv[0] = '$QEMU'
    argv[argv.index('-kernel') + 1] = '$KERNEL'
    index = argv.index('-blockdev') + 1
    disk = json.loads(argv[index])
    require(isinstance(disk['file']['filename'], str), 'invalid QEMU disk path')
    disk['file']['filename'] = '$ROOT'
    argv[index] = json.dumps(disk, separators=(',', ':'), sort_keys=True)
    return argv


def command(arch, cpus):
    return portable_argv(BASE['command'](arch, '$QEMU', '$KERNEL', '/root.img', cpus, CASES,
                                         INPUTS[arch]['accel']))


def check_launch(launch, arch, cpus, system):
    inputs = INPUTS[arch]
    qemu = 'qemu_executable_sha256' if arch == 'aarch64' else 'qemu_launcher_sha256'
    expected = {'arch': arch, 'cpus': cpus, 'system': system, 'cases': list(CASES),
                'disk_sha256': inputs['disk_sha256'], 'kernel_sha256': inputs[f'{system}_sha256'],
                'qemu_sha256': inputs[qemu], 'argv': command(arch, cpus)}
    actual = dict(launch, argv=portable_argv(launch['argv']))
    require(json_text(actual) == json_text(expected), f'launch changed for {arch}/{cpus}/{system}')
    return actual


def shareable_serial(raw, system):
    if system == 'keruba':
        return raw
    matches = list(BANNER.finditer(raw))
    require(len(matches) == 1 and re.fullmatch(rb'[^@\s]+@[^@\s]+', matches[0][2]),
            'expected one Linux build identity to redact')
    start, end = matches[0].span(2)
    return raw[:start] + REDACTION + raw[end:]


def check_boot(raw, stderr, status, arch, cpus, system):
    require(type(status) is int and status == 0 and not stderr, 'QEMU exit or stderr failed')
    observed = BASE['observe'](raw, system, arch, CASES)
    require(observed == [(case, 0, True) for case in CASES], 'pthread case failed')
    lines = raw.splitlines()
    markers = [line for line in lines if line.startswith(b'KERUBA-PTHREAD ') and b' STEP ' not in line]
    expected = [f'KERUBA-PTHREAD {case} {event} {name}'.encode()
                for case, name in CASES.items() for event in ('BEGIN', 'PASS')]
    require(markers == expected, 'wrong pthread case numbers or names')
    payload = b'\n'.join(line for line in lines if line.startswith(
        (b'KERUBA-PTHREAD ', b'K-THREADS start ', b'K-THREADS end ')))
    require(sha(payload) == PAYLOAD_SHA, 'pthread comparison payload changed')
    ready = f'K-THREADS ready {arch} {",".join(CASES)}'.encode()
    boot = lines[:lines.index(ready)]
    shutdown = lines[lines.index(b'K-THREADS done') + 1:]
    if system == 'keruba':
        level = b'EL0' if arch == 'aarch64' else b'CPL3'
        machine = b'Keruba arm64 / FDT ' if arch == 'aarch64' else b'Keruba x86_64 / PVH '
        require(boot[0].startswith(machine) and any(line.startswith(b'Keruba ' + level + b' /sbin/init entry=')
                                                   for line in boot), 'wrong Keruba boot identity')
        online = [line for line in boot if line.startswith(b'Keruba SMP online=')]
        require(online == ([b'Keruba SMP online=4'] if cpus == 4 else []), 'wrong Keruba CPU count')
        require(shutdown[-1:] == [b'Keruba power down'], 'incomplete Keruba shutdown')
        ref = BASE['ARM']['REF']
        try:
            ref.check_keruba_shutdown(shutdown[:-1], cpus)
        except ref.ObservationError as exc:
            raise ValueError(str(exc)) from exc
        return cpus - 1
    banner = [match[2] for line in boot if (match := BANNER.match(line))]
    require(banner == [REDACTION], 'wrong retained Linux build banner')
    count = f'smp: Brought up 1 node, {cpus} CPU'.encode() + (b's' if cpus > 1 else b'')
    require(sum(line.endswith(count) for line in boot) == 1
            and any(line.endswith(b'Run /sbin/init as init process') for line in boot),
            'wrong Linux init or CPU count')
    require(shutdown and shutdown[-1].endswith(b'reboot: Power down')
            and any(b'EXT4-fs (vda): re-mounted ' in line and line.endswith(b' ro.') for line in shutdown),
            'incomplete Linux root remount or shutdown')
    return None


def observation(raw, stderr, original, launch, status):
    arch, cpus, system = (launch[key] for key in ('arch', 'cpus', 'system'))
    parked = check_boot(raw, stderr, status, arch, cpus, system)
    retained = sha(raw)
    require(re.fullmatch('[0-9a-f]{64}', original) and ((retained == original) == (system == 'keruba')),
            'wrong original serial digest or redaction status')
    return {'qemu_status': status, 'kernel_sha256': launch['kernel_sha256'],
            'disk_sha256': launch['disk_sha256'], 'qemu_sha256': launch['qemu_sha256'],
            'serial_original_sha256': original, 'serial_retained_sha256': retained,
            'stderr_sha256': sha(stderr), 'parked_workers': parked}


def packed(boots):
    return {'schema': 'keruba-pthread-native/1', 'keruba_revision': REVISION, 'linux_release': LINUX,
            'ubuntu_base': '26.04.1', 'cases': CASES, 'profiles': INPUTS, 'case_payload_sha256': PAYLOAD_SHA,
            'commands': {f'{short}{cpus}': command(arch, cpus) for short, arch in ARCHES.items() for cpus in CPUS},
            'serial_redaction': 'Linux build banner user@host field only', 'boots': boots}


def artifact(path, expected):
    with path.open('rb') as stream:
        require(hashlib.file_digest(stream, 'sha256').hexdigest() == expected, f'changed input {path.name}')


def check_files(source, linux_x86):
    """Check the preserved input bytes and the actual executable in each ext4 disk."""
    for short, arch in ARCHES.items():
        deb = BASE['ARCHES'][arch][0]
        pins = INPUTS[arch]
        disk = source / f'base-v2-{deb}/root.img'
        artifact(disk, pins['disk_sha256'])
        artifact(source / f'pthread-{deb}', pins['pthread_sha256'])
        artifact(source / f'boot0-server-{short}.kernel', pins['keruba_sha256'])
        cloud = BASE['CLOUD']
        bind = cloud['_bind'](disk, '/disk')
        argv = cloud['_container'](bind, "debugfs -R 'cat /opt/keruba/pthread' /disk")
        embedded = subprocess.run(argv, capture_output=True, check=True).stdout
        require(sha(embedded) == pins['pthread_sha256'], f'wrong {deb} pthread executable in root disk')
    artifact(BASE['LINUX']['aarch64'], INPUTS['aarch64']['linux_sha256'])
    if linux_x86 or BASE['LINUX']['x86_64'].is_file():
        artifact(linux_x86 or BASE['LINUX']['x86_64'], INPUTS['x86_64']['linux_sha256'])


def capture(source, out, linux_x86):
    require(not (out / 'native.json').exists(), 'native baseline already exists')
    check_files(source, linux_x86)
    boots, captures = {}, {}
    for key, arch, cpus, system in profiles():
        folder = source / f'v2-{key}'
        try:
            launch = check_launch(json.loads((folder / 'launch.json').read_text()), arch, cpus, system)
            status = json.loads((folder / 'status.json').read_text())
            original = (folder / 'serial.bin').read_bytes()
            raw = shareable_serial(original, system)
            stderr = (folder / 'stderr.bin').read_bytes()
            boots[key] = observation(raw, stderr, sha(original), launch, status)
        except (OSError, ValueError, RuntimeError, KeyError, IndexError, TypeError) as exc:
            raise ValueError(f'{key}: {exc}') from exc
        captures[f'{key}.serial.bin'] = raw
        captures[f'{key}.stderr.bin'] = stderr
    raw_dir = out / 'native'
    raw_dir.mkdir(parents=True)
    for name, data in captures.items():
        (raw_dir / name).write_bytes(data)
    with (out / 'native.json').open('x') as index:
        index.write(json_text(packed(boots)))


def review(out):
    original = (out / 'native.json').read_text()
    report = json.loads(original)
    raw_dir = out / 'native'
    expected_files = {f'{key}.{stream}.bin' for key, *_ in profiles() for stream in ('serial', 'stderr')}
    require({path.name for path in raw_dir.iterdir()} == expected_files, 'wrong native capture file set')
    boots = {}
    for key, arch, cpus, system in profiles():
        try:
            row = report['boots'][key]
            launch = check_launch({'arch': arch, 'cpus': cpus, 'system': system, 'cases': list(CASES),
                                   'argv': report['commands'][key.rsplit('-', 1)[1]],
                                   **{field: row[field] for field in ('kernel_sha256', 'disk_sha256', 'qemu_sha256')}},
                                  arch, cpus, system)
            raw = (raw_dir / f'{key}.serial.bin').read_bytes()
            stderr = (raw_dir / f'{key}.stderr.bin').read_bytes()
            boots[key] = observation(raw, stderr, row['serial_original_sha256'], launch, row['qemu_status'])
        except (OSError, ValueError, RuntimeError, KeyError, IndexError, TypeError) as exc:
            raise ValueError(f'{key}: {exc}') from exc
    require(original == json_text(packed(boots)), 'native record differs from replay')
    return len(boots)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest='action', required=True)
    check = sub.add_parser('review', help='revalidate the retained bytes offline')
    check.add_argument('out', type=Path, nargs='?', default=RESULT)
    make = sub.add_parser('capture', help='retain eight v2 captures from the local integration directory')
    make.add_argument('source', type=Path)
    make.add_argument('out', type=Path)
    make.add_argument('--x86-linux', type=Path, help='optional local copy of the pinned x86 Linux bzImage')
    args = cli.parse_args(argv)
    try:
        if args.action == 'capture':
            capture(args.source.expanduser().resolve(), args.out, args.x86_linux)
        total = review(args.out)
    except (OSError, ValueError, RuntimeError, KeyError, IndexError, TypeError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'native pthread baseline: {exc}\n')
    print(f'{total} native boots verified, {len(CASES)} cases per boot')


if __name__ == '__main__':
    main()
