# SPDX-License-Identifier: MIT
"""Read the paired-execution shutdown records from a completed Keruba boot."""

import re

MAX_TRACKED = 32


def line_pattern(prefix, keys):
    fields = ''.join(f' {key}=(?P<{key}>0|[1-9][0-9]*)' for key in keys.split())
    return re.compile((prefix + fields).encode('ascii'))


SUMMARY = line_pattern('Keruba pairs', 'runs tracked omitted')
SAMPLE = line_pattern(
    'Keruba pair', 'cpu local worker pid epoch vm root runs start0 end0 idle0 start1 end1 idle1 overlap_ns'
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def numbers(pattern, line, description):
    match = pattern.fullmatch(line)
    require(match, f'malformed Keruba pair {description}')
    return {key: int(value) for key, value in match.groupdict().items()}


def observe(raw, placements, cpus, *, finished=b'K-THREADS done'):
    """Validate pair counters and match each selected case by its exact worker TIDs."""
    require(type(cpus) is int and cpus in (1, 2, 3, 4), 'invalid Keruba pair CPU count')
    lines = [line.removesuffix(b'\r') for line in raw.split(b'\n')]
    done = [i for i, line in enumerate(lines) if line == finished]
    poweroff = [i for i, line in enumerate(lines) if line == b'Keruba power down']
    indices = [i for i, line in enumerate(lines) if line.lstrip().startswith(b'Keruba pair')]
    require(len(done) == len(poweroff) == 1 and done[0] < poweroff[0],
            'Keruba pair trace needs a completed guest shutdown')
    require(indices, 'missing Keruba pair summary')
    require(done[0] < indices[0] and indices[-1] < poweroff[0],
            'Keruba pair trace appeared outside guest shutdown')
    require(indices == list(range(indices[0], indices[-1] + 1)), 'Keruba pair trace is interrupted')

    summary = numbers(SUMMARY, lines[indices[0]], 'summary')
    tracked = summary['tracked']
    require(tracked == len(indices) - 1 and tracked <= MAX_TRACKED, 'wrong Keruba pair tracked count')
    require(summary['omitted'] == 0, 'Keruba pair observations were omitted')
    if cpus == 1:
        require(summary['runs'] == tracked == 0, 'one-CPU boot reported Keruba paired execution')

    pairs = {}
    epochs = set()
    for i in indices[1:]:
        sample = numbers(SAMPLE, lines[i], 'sample')
        require(0 < sample['cpu'] < cpus, 'Keruba pair sample names an offline worker CPU')
        local, worker = sample['local'], sample['worker']
        key = tuple(sorted((local, worker)))
        require(local > 0 and worker > 0 and local != worker and sample['pid'] > 0,
                'invalid Keruba pair task identity')
        require(key not in pairs, 'duplicate unordered Keruba thread pair')
        epoch = sample['epoch']
        require(epoch > 0 and epoch not in epochs and sample['vm'] > 0 and sample['root'] > 0,
                'invalid or duplicate Keruba pair ticket')
        require(sample['runs'] > 0, 'Keruba pair sample has no runs')
        start0, end0, idle0 = (sample[field] for field in ('start0', 'end0', 'idle0'))
        start1, end1, idle1 = (sample[field] for field in ('start1', 'end1', 'idle1'))
        require(start0 <= end0 <= idle0 and start1 <= end1 <= idle1,
                'Keruba pair timestamps are out of order on one CPU')
        overlap = max(0, min(end0, end1) - max(start0, start1))
        require(overlap == sample['overlap_ns'], 'Keruba pair overlap disagrees with its user intervals')
        epochs.add(epoch)
        pairs[key] = sample

    require(sum(sample['runs'] for sample in pairs.values()) == summary['runs'],
            'Keruba pair run count disagrees with the sample totals')

    cases = {}
    used_tids = set()
    for case, (tid0, tid1, pin0, pin1) in placements.items():
        require(not used_tids.intersection((tid0, tid1)), 'worker TID reused between cases')
        used_tids.update((tid0, tid1))
        sample = pairs.get(tuple(sorted((tid0, tid1))))
        if cpus > 1 and case in ('01', '02'):
            require(sample is not None and sample['overlap_ns'] > 0,
                    f'case {case} has no positive Keruba overlap for its two worker TIDs')
        if sample is not None and case == '01':
            # The maximum can include a pre-affinity glibc startup slice.
            pinned = (sample['local'], sample['worker']) == (tid0, tid1) and (0, sample['cpu']) == (pin0, pin1)
            sample = {**sample, 'pinned_placement': pinned}
        cases[case] = sample

    return {**summary, 'pairs': list(pairs.values()), 'cases': cases}


def match_work(report, cpus, windows, *, pid=None):
    """Intersect one saved CPU pair with the windows of both named workers."""
    if cpus == 1:
        require(report['runs'] == 0 and not report['pairs'], 'one-CPU boot reported paired work')
        return {'sample': None, 'work_overlap_ns': 0}
    target = windows['tid0'], windows['tid1'], cpus - 1
    pair = next((sample for sample in report['pairs']
                 if (sample['local'], sample['worker'], sample['cpu']) == target), None)
    require(pair is not None, 'missing slice for the exact TIDs on CPU 0 and the last CPU')
    require(pid is None or pair['pid'] == pid, 'measured pair belongs to a different process')
    shared_start = max(windows['start0'], windows['start1'], pair['start0'], pair['start1'])
    shared_end = min(windows['end0'], windows['end1'], pair['end0'], pair['end1'])
    require(shared_end > shared_start, 'kernel slice has no positive overlap inside both work windows')
    return {'sample': pair, 'work_overlap_ns': shared_end - shared_start}
