#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Validate phase-filter output and optionally check for overlap within both work windows."""

import argparse
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = runpy.run_path(str(ROOT / 'compat/threads/base.py'))
TRACE = runpy.run_path(str(ROOT / 'compat/thread-pair/trace.py'))
PHASE = TRACE['line_pattern']('K-PHASE', 'tid0 tid1 cpu0 cpu1 start0 end0 start1 end1')
MARKERS = (
    b'KERUBA-PTHREAD 01 BEGIN phase-filter',
    b'KERUBA-PTHREAD 01 STEP 01 both workers published stripes matching the scalar filter',
    b'KERUBA-PTHREAD 01 STEP 02 worker affinity and all three TLS values were preserved',
    b'KERUBA-PTHREAD 01 PASS phase-filter',
)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def observe(raw, system, arch, cpus, *, require_pairs=False):
    """Return the work windows and, when requested, the matching kernel slice."""
    require(system in ('linux', 'keruba') and arch in BASE['ARCHES'], 'invalid phase capture system or architecture')
    require(type(cpus) is int and cpus in (1, 2, 3, 4), 'phase capture needs one to four CPUs')
    require(not require_pairs or system == 'keruba', 'a paired phase check needs a Keruba capture')

    lines = [line.removesuffix(b'\r') for line in raw.split(b'\n')]
    indices = [i for i, line in enumerate(lines) if line.lstrip().startswith((b'K-PHASE', b'KERUBA-PTHREAD '))]
    marked = [lines[i] for i in indices]
    require(len(marked) == 5 and tuple(marked[:1] + marked[2:]) == MARKERS,
            'missing or unexpected phase-filter markers')
    phase = PHASE.fullmatch(marked[1])
    require(phase, 'malformed K-PHASE observation')
    controls = [i for i, line in enumerate(lines) if line.startswith(b'K-THREADS ')]
    require(BASE['observe'](raw, system, arch, ('01',)) == [('01', 0, True)],
            'phase-filter case failed')
    require(controls[1] < indices[1] < controls[2], 'K-PHASE observation appeared outside case 01')

    windows = {key: int(value) for key, value in phase.groupdict().items()}
    require(all(value < 2**64 for value in windows.values()), 'out-of-range phase observation')
    tid0, tid1 = windows['tid0'], windows['tid1']
    require(0 < tid0 < 2**31 and 0 < tid1 < 2**31 and tid0 != tid1, 'invalid phase worker TIDs')
    require((windows['cpu0'], windows['cpu1']) == (0, cpus - 1), 'wrong phase worker CPUs')
    start0, end0 = windows['start0'], windows['end0']
    start1, end1 = windows['start1'], windows['end1']
    require(start0 <= end0 and start1 <= end1, 'phase worker timestamps are out of order')

    result = {'windows': windows}
    if require_pairs:
        report = TRACE['observe'](raw, {}, cpus)
        if cpus == 1:
            return {**result, 'sample': None, 'work_overlap_ns': 0}
        pair = next((sample for sample in report['pairs']
                     if (sample['local'], sample['worker'], sample['cpu']) == (tid0, tid1, cpus - 1)), None)
        require(pair is not None, 'missing phase slice for the exact TIDs on CPU 0 and the last CPU')
        shared_start = max(start0, start1, pair['start0'], pair['start1'])
        shared_end = min(end0, end1, pair['end0'], pair['end1'])
        require(shared_end > shared_start, 'kernel slice has no positive overlap inside both work windows')
        result.update(sample=pair, work_overlap_ns=shared_end - shared_start)
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('serial', type=Path, help='completed Ubuntu Base serial capture')
    parser.add_argument('--system', choices=('linux', 'keruba'), required=True)
    parser.add_argument('--arch', choices=BASE['ARCHES'], required=True)
    parser.add_argument('--cpus', type=int, choices=(1, 2, 3, 4), required=True)
    parser.add_argument('--require-pairs', action='store_true', help='check the selected kernel pair slice')
    args = parser.parse_args(argv)
    try:
        outcome = observe(args.serial.read_bytes(), args.system, args.arch, args.cpus,
                          require_pairs=args.require_pairs)
    except (OSError, ValueError, RuntimeError) as exc:
        parser.exit(1, f'phase-filter check: {exc}\n')
    print(f'{args.system} passed phase-filter on {args.cpus} CPUs')
    if args.require_pairs:
        print(f'keruba phase work_overlap_ns={outcome["work_overlap_ns"]}')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
