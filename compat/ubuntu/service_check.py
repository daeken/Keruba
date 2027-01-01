#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare repeated systemd starts and read each resulting disk under the other kernel."""
import argparse
from collections import Counter
import hashlib
from pathlib import Path
import re
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
GUEST = HERE / 'service_guest.py'
WORK = runpy.run_path(str(HERE / 'workload.py'))
require = WORK['require']
TARGET = '/run/keruba-service.py'
DATABASE = '/var/tmp/keruba-service.db'
PROGRAM = f'/usr/bin/python3 -I -S {TARGET}'
UNIT = f"""[Unit]
Description=Keruba service workload %i
[Service]
Type=oneshot
SyslogIdentifier=keruba-service
ExecStart={PROGRAM} run {DATABASE} %i
"""
ROUNDS = 8
WARMUP = 2
BUDGET = 4096
SAMPLE = re.compile(
    r'RESOURCES start=(\d+) rounds=(\d+) warmup=(\d+) fds=(\d+) limit=(\d+) recovered=(\d+) '
    r'memory=vmrss rss_start_kib=(\d+) rss_end_kib=(\d+) rss_max_kib=(\d+) rss_samples_kib=([\d,]+)')


def drive(starts, handoff):
    steps = WORK['send_text'](GUEST.read_text(), TARGET)
    commands = []
    if not handoff:
        steps += WORK['send_text'](UNIT, '/run/systemd/system/keruba-service@.service')
        commands += [f'test ! -e {DATABASE} && systemctl daemon-reload; echo "KERUBA-SERVICE reload=$?"']
        for index in range(1, starts + 1):
            commands += [f'systemctl start keruba-service@{index}.service; '
                         f'echo "KERUBA-SERVICE start={index} exit=$?"']
    else:
        commands += ['test ! -e /run/systemd/system/keruba-service@.service && '
                     'echo "KERUBA-SERVICE fresh-boot"']
    boot = -1 if handoff else 0
    commands += [
        'journalctl --sync && '
        f'journalctl --no-pager -b {boot} -o cat -t keruba-service; echo "KERUBA-SERVICE journal=$?"',
        f'{PROGRAM} check {DATABASE} {starts}; echo "KERUBA-SERVICE reader=$?"',
        'systemctl is-system-running --wait | grep -qx running && echo "KERUBA-SERVICE system=running"',
    ]
    return steps + WORK['console'](commands)


def resources(line, index):
    match = SAMPLE.fullmatch(line)
    require(match, f'bad service resources for start {index}: {line!r}')
    start, rounds, warmup, fds, limit, retries, first, last, peak = map(int, match.groups()[:9])
    samples = list(map(int, match[10].split(',')))
    require((start, rounds, warmup, retries) == (index, ROUNDS, WARMUP, ROUNDS),
            'wrong start, measurement count or number of recoveries')
    require(3 <= fds < limit == 32, 'unexpected descriptor pressure')
    require(len(samples) == rounds and min(samples) > 0, 'missing RSS measurements')
    measured = samples[warmup - 1:]
    require((first, last, peak) == (measured[0], measured[-1], max(measured))
            and peak <= first + BUDGET, 'unexpected RSS growth or inconsistent measurements')
    return {'fds': fds, 'limit': limit, 'recovered': retries, 'rss_kib': samples}


def check_units(lines):
    for line in lines:
        require(not re.search(r'/system-generators/\S+ (?:failed|was killed)\b|'
                              r'\[\s*FAILED\s*\]|Failed to start |\.service: Failed\b', line),
                f'unit or generator failure: {line}')


def observations(lines, starts, previous=None):
    output = WORK['active_output'](lines, 'KERUBA-SERVICE ')
    check_units(lines)
    handoff = previous is not None
    expected = ['fresh-boot'] if handoff else ['reload=0'] + [
        f'start={n} exit=0' for n in range(1, starts + 1)]
    status_lines = len(expected)
    journal = []
    readings = []
    for n in range(1, starts + 1):
        journal.append(f'BEGIN start={n}')
        journal += [f'STEP start={n} iteration={j}' for j in range(1, ROUNDS + 1)]
        pos = len(expected) + len(journal)
        require(pos < len(output), f'missing resource record at start {n}: {output[-5:]!r}')
        readings.append(resources(output[pos], n))
        journal += [output[pos], f'PASS start={n} rows={n} child=42 signal=SIGUSR1 read=retry journal=wal integrity=ok']
    expected += journal + ['journal=0', f'CHECK rows={starts} journal=wal integrity=ok',
                           'reader=0', 'system=running']
    require(output == expected, f'wrong or incomplete service observations: {output[-6:]!r}')
    require(len({r["fds"] for r in readings}) == 1, 'descriptor baseline changed across starts')
    digest = hashlib.sha256(('\n'.join(journal) + '\n').encode()).hexdigest()
    if handoff:
        require(previous['journal_sha256'] == digest, 'journal changed across kernels')
    return {'journal_sha256': digest, 'starts': starts, 'rows': starts, 'rounds_per_start': ROUNDS,
            'handoff': handoff, 'readings': readings, 'observations': output[:status_lines] + output[-4:]}


def wrapped_echoes(raw, expected):
    # Readline can emit a space and carriage return at a right margin.
    # Require those exact bytes on the wire, at 80-column boundaries, with
    # the complete command on either side. Never join different lines.
    for line in raw.split(b'\n'):
        if b' \r' not in line:
            continue
        start = line.find(b'ubuntu# printf ')
        if start < 0:
            continue
        parts = line[start:].rstrip(b'\r').split(b' \r')
        if len(parts) < 2 or not parts[-1] or any(not p or len(p) % 80 for p in parts[:-1]):
            continue
        if b''.join(parts) not in expected:
            continue
        visible = b' '.join(parts).decode()
        if WORK['CHECK']['serial_lines'](line) == [visible]:
            yield visible


def console_warnings(record, *, guest=GUEST, target=TARGET, raw=b''):
    echoes = {b'ubuntu# ' + data.removesuffix(b'\n') for _, data in WORK['send_text'](guest.read_text(), target)}
    wrapped = Counter(wrapped_echoes(raw, echoes))
    warnings = []
    for line in record['warnings']:
        if line.encode() in echoes:
            continue
        if wrapped[line]:
            wrapped[line] -= 1
            continue
        warnings.append(line)
    return warnings


def warnings(record, baseline, cpus, *, guest=GUEST, target=TARGET, raw=b''):
    def old(system):
        previous = [r['warnings'] for r in baseline['boots'] if r['cpus'] == cpus and r['system'] == system]
        require(len(previous) == 1, 'missing comparison boot')
        return Counter(previous[0])

    # Only literal console warnings are compared. A daemon reload may
    # repeat a previously observed parser warning. Retain the multiplicity.
    current = Counter(console_warnings(record, guest=guest, target=target, raw=raw))
    reference = old(record['system'])
    new = sorted(current.keys() - reference.keys())
    require(not new, f'unreviewed system warnings: {new!r}')
    return {'new': new, 'removed': sorted(reference.keys() - current.keys()),
            'repeated': dict(current - reference),
            'only_vs_linux': sorted(current.keys() - old('linux').keys())}


def run(vm, starts):
    for record, lines, prior in WORK['handoffs'](vm, lambda handoff: drive(starts, handoff)):
        record['service'] = observations(lines, starts, prior['service'] if prior else None)
        record['warning_changes'] = warnings(record, vm.reference, vm.cpus, raw=vm.serial)
    vm.finish('service', GUEST)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True)
    parser.add_argument('--kernel', type=Path)
    parser.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    parser.add_argument('--starts', type=int, choices=range(3, 21), default=5)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--review', action='store_true')
    WORK['timer_option'](parser)
    args = parser.parse_args()
    try:
        vm = WORK['Server'](args.cloud_run.resolve(strict=True), args.out.resolve(), args.kernel,
                            args.cpus, args.review, args.timeout,
                            mask_fwupd_timer=args.mask_fwupd_timer)
        run(vm, args.starts)
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu service check error: {exc}\n')


if __name__ == '__main__':
    main()
