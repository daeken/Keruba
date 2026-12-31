#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Retain and replay the Alpine pthread futex-requeue comparison offline."""

import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import runpy

HERE = Path(__file__).resolve().parent
RESULT = HERE.parents[1] / 'results/alpine-threads-20261231'
RUN = runpy.run_path(str(HERE / 'run.py'))
SHARED = RUN['THREAD_RECORD']
REF = SHARED['BASE']['ARM']['REF']
require, digest, json_text, portable_argv, shareable_serial = (
    SHARED[name] for name in ('require', 'sha', 'json_text', 'portable_argv', 'shareable_serial')
)
CASES = tuple(RUN['CASES'])
REVISIONS = {
    'before': '09fd0646430d6cd5c80319e08faba055bdd44765',
    'after': 'b23135c0d277c42aa7940da533b8fc3e39324972',
}
INPUTS = {
    'aarch64': {
        'disk': '17fca00a1c5f00eac09d93dae3f5226ed23a3ff62417ea9587d7fe9bf124efa6',
        'probe': 'ed505008918c283ba3c62cb0b5262729165589ef6e8c2486d0f6ebdbf19cd86c',
        'musl': '4723e4caefd84b40d4164d62762360d3e7ab0b968eae16ea4aa6781e6d59141e',
        'linux': RUN['LINUX_SHA']['aarch64'],
        'before': 'a4e3c983f9c39dd6e7c00e22f84b430d699aa8b8cd8b72bf8b846cee113fde52',
        'after': '3c5a4c69272dc476e41b80b437438a0033e35ffef76388c61fc7c47ec8d7510c',
    },
    'x86_64': {
        'disk': 'd8ba5b264b50020d7e0df20507222c8b4bacc1de4e6f10a4a3f2cefc2f796918',
        'probe': '2a179e89dc2ea00d31b006dfe495c3458f9a48e7f5ac00d652a7ffdf05b6e2cc',
        'musl': 'cc3e02006173e4d7c11c5d37deded8749cfe7786f71a70a5c87fa6f509714647',
        'linux': RUN['LINUX_SHA']['x86_64'],
        'before': '31954f759e3dfe80674ec50f2289b9c6f89d5f32c361d9c681f7ec3603ddbdca',
        'after': '75324b14cdb0721fd9874fa71b02a891b9e4c9f20af631b67d373a66dfedd9e0',
    },
}


@dataclass(frozen=True)
class Profile:
    arch: str
    accel: str
    qemu: str
    original: str
    rerun: str


PROFILES = {
    'arm-tcg': Profile('aarch64', 'tcg', SHARED['INPUTS']['aarch64']['qemu_executable_sha256'], 'arm', 'a'),
    'x86-tcg': Profile('x86_64', 'tcg', 'b333f1df65c746ee63425d1fee34ec5d27bd5ef8478bfe5d354e0f67a4ba221b',
                       'x86', 't'),
    'x86-kvm': Profile('x86_64', 'kvm', SHARED['INPUTS']['x86_64']['qemu_launcher_sha256'], 'x86', 'x'),
}


@dataclass(frozen=True)
class Boot:
    profile: str
    cpus: int
    role: str
    source: str

    @property
    def command_key(self):
        return f'{self.profile}-{self.cpus}'

    @property
    def key(self):
        return f'{self.role}-{self.command_key}'

    @property
    def arch(self):
        return PROFILES[self.profile].arch

    @property
    def system(self):
        return 'linux' if self.role == 'linux' else 'keruba'


def roster():
    for platform, profile in PROFILES.items():
        for cpus in (1, 4):
            local = f'musl-thread-dev/{profile.original}'
            rerun = f'musl1-{profile.rerun}{cpus}'
            linux = f'{rerun}-linux' if profile.accel == 'kvm' else f'{local}-linux-net-{cpus}'
            yield Boot(platform, cpus, 'linux', linux)
            if profile.accel == 'tcg':
                yield Boot(platform, cpus, 'before', f'{local}-keruba-net-{cpus}')
            yield Boot(platform, cpus, 'after', f'{rerun}-keruba')


def command(boot):
    profile = PROFILES[boot.profile]
    return portable_argv(RUN['command_for'](boot.arch, '$QEMU', '$KERNEL', '/root.img',
                                            boot.cpus, CASES, profile.accel))


def launch_for(boot):
    inputs = INPUTS[boot.arch]
    return {
        'arch': boot.arch, 'cpus': boot.cpus, 'system': boot.system, 'cases': list(CASES), 'argv': command(boot),
        'sha256': {'disk': inputs['disk'], 'kernel': inputs[boot.role], 'qemu': PROFILES[boot.profile].qemu},
    }


def check_launch(launch, boot):
    actual = RUN['check_launch'](launch)
    require(actual == launch_for(boot), f'launch differs from pinned profile for {boot.key}')
    return actual


def check_serial(raw, stderr, status, boot, *, init_may_run=False):
    require(type(status) is int and status == 0 and not stderr, 'QEMU exit or stderr failed')
    observed = RUN['observe'](raw, boot.arch, boot.system, CASES)
    lines = [line.removesuffix(b'\r') for line in raw.split(b'\n')]
    ready = f'MUSL-THREADS ready {boot.arch} {",".join(CASES)}'.encode()
    start, end = lines.index(ready), lines.index(b'MUSL-THREADS done')
    wanted, expected_results = [ready], []
    for case in CASES:
        wanted.append(f'MUSL-THREADS start {case}'.encode())
        markers = RUN['probe_markers'](case)
        watchdog = boot.role == 'before' and case == '03'
        if watchdog:
            markers = markers[:2] + [b'Alarm clock']
        rc = 142 if watchdog else 0
        wanted.extend([*markers, b'', f'MUSL-THREADS end {case} {rc}'.encode()])
        expected_results.append((case, rc, not watchdog))
    require(lines[start:end + 1] == [*wanted, b'MUSL-THREADS done'] and observed == expected_results,
            'unexpected pthread case output or status')

    startup, shutdown = lines[:start], lines[end + 1:]
    if shutdown[-1:] == [b'']:
        shutdown.pop()
    if boot.system == 'linux':
        banner = [match[2] for line in startup if (match := SHARED['BANNER'].match(line))]
        require(banner == [SHARED['REDACTION']], 'wrong retained Linux build banner')
        cpu_count = f'smp: Brought up 1 node, {boot.cpus} CPU'.encode() + (b's' if boot.cpus > 1 else b'')
        require(sum(line.endswith(cpu_count) for line in startup) == 1
                and any(line.endswith(b'Run /sbin/init as init process') for line in startup)
                and any(b'EXT4-fs (vda): mounted filesystem ' in line and b' ro with ' in line for line in startup),
                'wrong Linux CPU count, init, or root mount')
        require(shutdown and shutdown[-1].endswith(b'reboot: Power down'), 'incomplete Linux shutdown')
        return observed, None

    machine, mode = (b'arm64 / FDT ', b'EL0') if boot.arch == 'aarch64' else (b'x86_64 / PVH ', b'CPL3')
    require(startup and startup[0].startswith(b'Keruba ' + machine)
            and any(line.startswith(b'Keruba ' + mode + b' /sbin/init entry=') for line in startup),
            'wrong Keruba machine or init')
    online = [line for line in startup if line.startswith(b'Keruba SMP online=')]
    require(online == ([b'Keruba SMP online=4'] if boot.cpus == 4 else []), 'wrong Keruba CPU count')
    require(shutdown[-1:] == [b'Keruba power down'], 'incomplete Keruba shutdown')
    try:
        counters = REF.check_keruba_shutdown(shutdown[:-1], boot.cpus, init_may_run=init_may_run)
    except REF.ObservationError as error:
        raise ValueError(str(error)) from error
    return observed, counters


def observation(raw, stderr, original_sha, launch, status, boot):
    checked = check_launch(launch, boot)
    retained_sha = digest(raw)
    require(re.fullmatch('[0-9a-f]{64}', original_sha)
            and (retained_sha == original_sha) == (boot.system == 'keruba'), 'wrong serial redaction or source digest')
    cases, counters = check_serial(raw, stderr, status, boot)
    parked = counters['parked'] if counters is not None else None
    return {
        'sha256': checked['sha256'], 'qemu_status': status, 'stderr_sha256': digest(stderr),
        'serial_original_sha256': original_sha, 'serial_retained_sha256': retained_sha, 'parked_workers': parked,
        'cases': [{'id': case, 'status': rc, 'passed': passed} for case, rc, passed in cases],
    }


def packed(boots):
    return {
        'schema': 'keruba-alpine-threads/1', 'alpine_release': '3.25.1', 'linux_release': '6.12.121',
        'keruba_revisions': REVISIONS, 'inputs': INPUTS,
        'serial_redaction': 'Linux build banner user@host field only',
        'profiles': {name: {'arch': profile.arch, 'accel': profile.accel, 'qemu_sha256': profile.qemu}
                     for name, profile in PROFILES.items()},
        'commands': {boot.command_key: command(boot) for boot in roster()},
        'boots': boots,
    }


def check_inputs(source, arm_linux):
    require((source / 'rqpin.build.commit').read_text().strip() == REVISIONS['after'],
            'unexpected pinned Keruba build revision')
    for arch, deb, short in (('aarch64', 'arm64', 'a'), ('x86_64', 'amd64', 'x')):
        pins = INPUTS[arch]
        fixture = source / 'musl-thread-dev' / deb
        paths = [
            (fixture / 'root.img', 'disk'), (fixture / 'musl-thread', 'probe'), (fixture / 'musl.so', 'musl'),
            (source / f'enrollv2-server-{short}.kernel', 'before'),
            (source / f'rq0-server-{short}.kernel', 'after'), (source / f'rqpin-server-{short}.kernel', 'after'),
            (arm_linux if short == 'a' else source / 'ex0-x86-linux.bzImage', 'linux'),
        ]
        for path, key in paths:
            SHARED['artifact'](path, pins[key])


def capture(source, out, arm_linux):
    require(not out.exists(), 'Alpine pthread archive already exists')
    check_inputs(source, arm_linux)
    boots, streams = {}, {}
    for boot in roster():
        folder = source / boot.source
        try:
            launch = json.loads((folder / 'launch.json').read_text())
            status = json.loads((folder / 'status.json').read_text())
            original = (folder / 'serial.bin').read_bytes()
            raw = shareable_serial(original, boot.system)
            stderr = (folder / 'qemu-stderr.bin').read_bytes()
            boots[boot.key] = observation(raw, stderr, digest(original), launch, status, boot)
        except (OSError, ValueError, KeyError, IndexError, TypeError) as error:
            raise ValueError(f'{boot.key}: {error}') from error
        streams[f'{boot.key}.serial.bin'] = raw
        streams[f'{boot.key}.stderr.bin'] = stderr
    raw_dir = out / 'captures'
    raw_dir.mkdir(parents=True)
    (out / '.gitattributes').write_text('captures/*.bin binary\n')
    for name, data in streams.items():
        (raw_dir / name).write_bytes(data)
    (out / 'manifest.json').write_text(json_text(packed(boots)))


def review(out):
    index = (out / 'manifest.json').read_text()
    report = json.loads(index)
    raw_dir = out / 'captures'
    expected = {f'{boot.key}.{stream}.bin' for boot in roster() for stream in ('serial', 'stderr')}
    require({path.name for path in raw_dir.iterdir()} == expected, 'wrong Alpine capture file set')
    boots = {}
    for boot in roster():
        try:
            row = report['boots'][boot.key]
            launch = dict(launch_for(boot), argv=report['commands'][boot.command_key], sha256=row['sha256'])
            raw = (raw_dir / f'{boot.key}.serial.bin').read_bytes()
            stderr = (raw_dir / f'{boot.key}.stderr.bin').read_bytes()
            boots[boot.key] = observation(raw, stderr, row['serial_original_sha256'], launch,
                                          row['qemu_status'], boot)
        except (OSError, ValueError, KeyError, IndexError, TypeError) as error:
            raise ValueError(f'{boot.key}: {error}') from error
    require(index == json_text(packed(boots)), 'Alpine archive differs from replay')
    return len(boots)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    actions = cli.add_subparsers(dest='action', required=True)
    replay = actions.add_parser('review', help='verify retained captures without boot inputs')
    replay.add_argument('out', type=Path, nargs='?', default=RESULT)
    retain = actions.add_parser('capture', help='verify existing local inputs and retain their captures')
    retain.add_argument('source', type=Path, help='integration threads directory')
    retain.add_argument('out', type=Path, help='new archive directory')
    retain.add_argument('--arm-linux', type=Path, default=SHARED['BASE']['LINUX']['aarch64'])
    args = cli.parse_args(argv)
    out = args.out.expanduser().resolve()
    try:
        if args.action == 'capture':
            capture(args.source.expanduser().resolve(), out, args.arm_linux.expanduser().resolve())
        count = review(out)
    except (OSError, ValueError, KeyError, IndexError, TypeError) as error:
        cli.exit(1, f'Alpine pthread archive: {error}\n')
    print(f'{count} Alpine pthread boots verified, {len(CASES)} cases per boot')


if __name__ == '__main__':
    main()
