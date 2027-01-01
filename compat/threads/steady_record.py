# SPDX-License-Identifier: MIT
"""Recheck the repeated-service results without access to the original disk images."""

import gzip
import hashlib
import json
from pathlib import Path
import re
import runpy


HERE = Path(__file__).resolve().parent
ROOT = HERE.parent / 'results/thread-steady-20270101'
C = runpy.run_path(str(HERE / 'steady.py'))
REC = runpy.run_path(str(HERE / 'record.py'))
PROVENANCE = runpy.run_path(str(HERE.parents[1] / 'scripts/linux_build_provenance.py'))
W, require, timing = C['WORK'], C['require'], C['LATENCY']
CHECK = W['CHECK']
REVISION = 'b216ca653d723b669ceb95b967569652843e1aa5'
LABELS = ('linux', 'keruba', 'linux-to-keruba', 'keruba-to-linux')
SYSTEMS = ('linux', 'keruba', 'keruba', 'linux')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def check_digest(value):
    require(isinstance(value, str) and re.fullmatch(r'[0-9a-f]{64}', value), 'missing digest')


def plan(arch, cpus, handoff, timed, sample):
    args = ['$QEMU', Path('kernel'), Path('disk'), cpus]
    if arch == 'aarch64':
        command = CHECK['SYSTEMD_CONSOLE']['command'](*args, cloud=True)
        platform = CHECK['ARM']
    else:
        command = W['AMD']['BOOT']['command']('cloud', *args)
        platform = W['AMD']['NATIVE']
    usual = CHECK['drive'](True, platform=platform)
    requests = usual[:-2] + W['timer_request'](command) + C['drive'](handoff) + usual[-2:]
    if timed:
        command += timing['OPTIONS']
    if sample:
        command += C['INTERVAL']['OPTIONS']
    return REC['portable_argv'](list(map(str, command))), requests


def replay(data, arch, cpus, timed, reference, *, interval=False):
    report, logs, build = data['report'], data['logs'], data['build']
    require(report['arch'] == arch and arch in ('aarch64', 'x86_64')
            and report['cpus'] == cpus and cpus in (1, 4) and type(cpus) is int
            and report['workload'] == 'thread-steady' and report['block_latency'] is timed,
            'incorrect run configuration')
    require(('service_interval' in report) == interval and
            (not interval or (timed and report['service_interval'] is True)), 'wrong service timing mode')
    require(report['guest_sha256'] == W['sha'](C['GUEST'])
            and report['worker_sha256'] == W['sha'](C['POOL']['GUEST']), 'changed guest source')
    platform = CHECK['ARM'] if arch == 'aarch64' else W['AMD']['NATIVE']
    require(build['git_commit'] == REVISION, 'wrong kernel revision')
    kernel = report['kernels']['keruba']
    PROVENANCE['validate'](build, arch, kernel)
    require(set(report['kernels']) == {'keruba', 'linux'} and kernel != report['kernels']['linux'],
            'wrong kernel controls')
    for field in (report['qemu_sha256'], report['disk_sha256'], *report['kernels'].values()):
        check_digest(field)
    require(set(logs) == set(LABELS) and len(report['boots']) == len(LABELS), 'missing boot')
    for i, (label, system, boot) in enumerate(zip(LABELS, SYSTEMS, report['boots'], strict=True)):
        case = logs[label]
        prior = report['boots'][i - 2] if i >= 2 else None
        before = prior['after'] if prior else report['disk_sha256']
        sample = interval and prior is None
        command, requests = plan(arch, cpus, bool(prior), timed, sample)
        sent = digest(b''.join(data for _, data in requests))
        require(case['launch'] == dict(argv=command, before=before) and case['input_sha256'] == sent,
                'different launch or guest commands')
        check_digest(case['launch_sha256'])
        require(case['status'] == 0 and case['stderr_sha256'] == digest(b''), 'QEMU error')
        raw = case['serial'].encode()
        check_digest(boot['serial_sha256'])
        if system == 'keruba':
            require(digest(raw) == boot['serial_sha256'], 'wrong Keruba console')
        else:
            banner = REC['BANNER'].findall(raw)
            require(len(banner) == 1 and banner[0][1] == REC['REDACTION'], 'unexpected Linux banner')
        lines = CHECK['serial_lines'](raw)
        observed = CHECK['check_serial'](raw, system, cpus, True, platform=platform)
        observed.update(case=label, system=system, cpus=cpus, before=before,
                        masked_timer=W['timer_observation'](lines),
                        steady=C['observations'](lines, prior['steady'] if prior else None))
        observed['warning_changes'] = C['SERVICE']['warnings'](
            observed, reference, cpus, guest=C['GUEST'], target=C['TARGET'], raw=raw)
        require(('latency' in case) == timed, 'missing or unexpected timing record')
        if timed:
            observed['latency'] = timing['review'](case['latency'], case['launch_sha256'])
        require(('interval' in case) == sample, 'missing or unexpected service interval')
        if sample:
            observed['interval'] = C['INTERVAL']['review'](case['interval'], case['latency'],
                                                          observed['latency'], requests, raw)
        check_digest(boot['after'])
        require(boot['after'] != before and re.fullmatch(
            r'cloudimg-rootfs: \d+/65536 files \(\d+\.\d% non-contiguous\), \d+/524288 blocks', boot['e2fsck']),
            'expected written disk and clean e2fsck')
        require(boot == dict(observed, serial_sha256=boot['serial_sha256'], after=boot['after'],
                             e2fsck=boot['e2fsck']), 'boot observations changed')
    writers = {}
    for boot in report['boots'][:2]:
        service = boot['steady']
        samples = service['rss_kib'][C['WARMUP'] - 1:]
        writers[boot['system']] = dict(peak_growth_kib=max(samples) - samples[0], fds=service['fds'],
                                       rows=service['committed'], elapsed_ns=service['elapsed_ns'])
        if interval:
            writer = writers[boot['system']]
            writer['interval'] = boot['interval']
            case = logs[boot['case']]
            writer['bytes'] = C['INTERVAL']['transferred'](case['interval'], case['latency'])
    return dict(inputs=dict(disk=report['disk_sha256'], qemu=report['qemu_sha256'], **report['kernels']),
                writers=writers)


def collect(directory, build):
    """Pack after a successful --review. The monitor files contain no guest input."""
    report = json.loads((directory / 'result.json').read_bytes())
    logs = {}
    for label, system in zip(LABELS, SYSTEMS, strict=True):
        folder = directory / label
        launch = json.loads((folder / 'launch.json').read_bytes())
        launch['argv'] = REC['portable_argv'](launch['argv'])
        raw = (folder / 'serial.bin').read_bytes()
        observed = next(b for b in report['boots'] if b['case'] == label)
        require(digest(raw) == observed['serial_sha256'], 'changed original console')
        require((folder / 'status.json').read_bytes() == b'0\n', 'QEMU failed')
        case = dict(launch=launch, launch_sha256=W['sha'](folder / 'launch.json'),
                    input_sha256=W['sha'](folder / 'stdin.bin'), status=0,
                    stderr_sha256=W['sha'](folder / 'qemu-stderr.bin'),
                    serial=REC['shareable_serial'](raw, system).decode())
        if (folder / 'latency.json').exists():
            case['latency'] = json.loads((folder / 'latency.json').read_bytes())
        if (folder / 'interval.json').exists():
            case['interval'] = json.loads((folder / 'interval.json').read_bytes())
        logs[label] = case
    return dict(report=report, logs=logs, build=build)


# The first comparison used a temporary RAM-backed root. Later runs on
# the storage host have separate records and device measurements.
RUNS = {
    'raid-window-a1': '1a5729aa84e67c1bf2625248fa18a07fe474afc28d769c253b128348cec05252',
    'raid-window-a4': '0e66f297391ec54da7de263279f71cd0a56d7dde55708c1dd69871f5125a2746',
    'raid-window-x1': '729fa9fe599a97e702fc8bbb9f48a87e4b8515347a669b634e32d89d36fcbec6',
    'raid-window-x4': '4a725020a9a8d2c55d97daff7d713c1f3c4072383296c3fb246cf53e4d41ebe2',
    'ram-plain-x4': 'b21de3331263dd157cff62678af9a4fc1a080916487a372e5e0508459a68c3ba',
    'raid-plain-x4': '18e7bbbb60b86921d4b8f00dd92fc620695e90290b85222d30880a60b69e8bc4',
    'raid-timed-x4': '6d1138ce11f646639f34ba5d7605434f18292a2582cea3de10d695b2826af0ce',
    'raid-timed-x1': '0dfd10389c0f31063c0dd3d30bd14fc942705982766a431cfb4db8e6fba96961',
    'raid-plain-x1': '10a810dd5da7be49caea4b2ec167ff31736ca26da6a8183ed9dbe85ecc72f990',
    'raid-plain-a1': 'db7c968a59078da122aad005b2ac959e96cf18a0a33ccad1825be4893ca3df2e',
    'raid-timed-a1': '00f1263d8079f2d18e8aebc758eccee2a747469d54e75747232acaccb2afd405',
    'raid-timed-a4': '582fbddd89e6b61c43488059d3c609a8a1a3072a1ef6a06827fc0dbbaad5349c',
    'raid-plain-a4': '3dbfc361aabc51d6b55fecc6dfb1a606dd9e3f2a5a7e22d4d5db304b70d46718',
}


def review():
    ref = json.loads((ROOT.parent / 'thread-compression-20270101/references.json').read_bytes())
    require({p.name for p in ROOT.glob('*.json.gz')} == {key + '.json.gz' for key in RUNS},
            'different comparison set')
    versions, results = {}, {}
    for name, expected in RUNS.items():
        _, mode, cpu = name.split('-')
        arch = {'x': 'x86_64', 'a': 'aarch64'}[cpu[0]]
        packed = (ROOT / (name + '.json.gz')).read_bytes()
        require(digest(packed) == expected, 'changed service archive')
        require(mode in ('plain', 'timed', 'window'), 'unknown disk timing mode')
        row = replay(json.loads(gzip.decompress(packed)), arch, int(cpu[1:]), mode != 'plain',
                     ref[arch], interval=mode == 'window')
        require(versions.setdefault(arch, row['inputs']) == row['inputs'], 'different inputs between runs')
        results[name] = row
    return results


if __name__ == '__main__':
    results = review()
    for name, row in results.items():
        print(name, json.dumps(row['writers'], sort_keys=True))
    print(f'Reviewed {4 * len(results)} boots')
