#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Compare Ubuntu Server Python threads and record Keruba resource samples."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
THREADS = runpy.run_path(str(HERE / 'check.py'))
WORK, GUEST, TARGET = (THREADS[key] for key in ('WORK', 'GUEST', 'TARGET'))
CHECK = WORK['CHECK']
DIAG = runpy.run_path(str(HERE.parents[1] / 'scripts/linux_diagnostics.py'))
require, sha = WORK['require'], DIAG['digest']
SCHEMA = 'keruba-ubuntu-server-thread-resources/1'
SAMPLES = ('initial', 'last', 'peak')
ARTIFACTS = ('launch.json', 'status.json', 'stdin.bin', 'qemu-stderr.bin')


def read(path):
    return json.loads(path.read_bytes())


class Recorder:
    @staticmethod
    def launch(case, command, timeout, requests, before):
        # launch_case reaps the QEMU child even on a failed console exchange.
        with DIAG['recording'](command, case) as actual:
            CHECK['launch_case'](case, actual, timeout, requests, before)

    @staticmethod
    def replay(case, command):
        argv = read(case / 'launch.json')['argv']
        require(len(argv) >= 3 and argv[1] == '-object', 'missing diagnostic memory backend')
        memory = Path(json.loads(argv[2])['mem-path'])
        require(memory.name == 'memory' and memory.parent.parent == case
                and len(memory.parent.name) > len('private-ram-')
                and memory.parent.name.startswith('private-ram-')
                and not any(case.glob('private-ram-*')), 'invalid or retained diagnostic memory backing')
        return DIAG['annotate'](command, memory)


def control_drive():
    transfer = WORK['send_text'](GUEST.read_text(), TARGET)
    probe = ('import runpy; '
             f'check = runpy.run_path("{TARGET}"); '
             'print("THREAD-CONTROL native=" + str(check["thread_count"]()))')
    command = f"/usr/bin/python3 -I -S -c '{probe}'; " 'echo "THREAD-CONTROL exit=$?"'
    return transfer + WORK['console']([command])


def control_observations(lines):
    found = WORK['active_output'](lines, 'THREAD-CONTROL ')
    require(found == ['native=1', 'exit=0'] and not WORK['active_output'](lines, 'THREAD-CHECK '),
            f'unexpected Python control results {found!r}')
    return found


def shutdown(lines, cpus):
    markers = ('Keruba SMP outstanding_at_stop=', 'Keruba SMP cpu=', 'Keruba SMP parked=')
    events = [line.encode() for line in lines if line.startswith(markers)]
    if cpus == 1:
        require(not events, 'unexpected single-CPU worker shutdown')
        return {'parked': 0}
    require(lines[-len(events)-1:-1] == [line.decode() for line in events],
            'SMP shutdown records outside the end of console')
    result = CHECK['REF'].parse_keruba_shutdown(events, cpus)
    workers = result['per_cpu'][1:]
    require(sum('drained_tid' in row for row in workers) == result['outstanding_at_stop'],
            'missing shutdown worker return identity')
    return result


def measurements(data, arch, cpus, kernel_sha256, stop):
    require(data['schema'] == 'keruba-diagnostics/1' and data['arch'] == arch
            and data['kernel_sha256'] == kernel_sha256
            and type(data['cpus']) is int and data['cpus'] == cpus and data['slots'] == 32,
            'wrong diagnostic kernel, architecture or Server CPU profile')
    require(data['state'] == 'powered-off' and data['pool_stage'] == 'drained'
            and data['incomplete'] == [], 'incomplete diagnostic shutdown')

    counters = data['counters']
    require(set(counters) == set(DIAG['COUNTERS'].values())
            and all(type(count) is int and count >= 0 for count in counters.values()),
            'invalid diagnostic counters')
    require(counters['limit_errors'] == counters['fd_limit_errors'] == 0,
            'resource limit during the Server workload')
    workers = stop.get('per_cpu', [])[1:]
    require(counters['outstanding'] == 0 and counters['max_outstanding'] < cpus
            and counters['issued'] == counters['collected'] == sum(row['runs'] for row in workers)
            and [t['cpu'] for t in data['tickets']] == [
                cpu for cpu, row in enumerate(workers, 1) if row['runs']]
            and all(t['outstanding'] == 0 for t in data['tickets']),
            'inconsistent diagnostic worker return')
    devices = data['devices']
    require(set(devices) == set(DIAG['DEVICES'])
            and all(d['errors'] == 0 and 'active_since_ns' not in d for d in devices.values())
            and counters['device_timeouts'] == counters['writeback_errors'] == 0,
            'incomplete or failed device I/O')

    pools = data['pools']
    require(set(pools) == set(DIAG['LIFETIME_POOLS']), 'wrong pool set')
    for name, pool in pools.items():
        require(set(pool) == {*SAMPLES, 'capacity'}
                and all(type(count) is int and count >= 0 for count in pool.values())
                and max(pool['initial'], pool['last']) <= pool['peak'] <= pool['capacity']
                and pool['capacity'] > 0, f'invalid {name} pool occupancy')
    require(pools['tasks']['capacity'] == data['slots'], 'slot and task capacity mismatch')

    history = data['history']
    events, overwritten = counters['events'], counters['overwritten']
    require(0 < len(history) == min(events, DIAG['CAPACITY']) and overwritten == events - len(history)
            and [e['sequence'] for e in history] == list(range(overwritten + 1, events + 1)),
            'inconsistent diagnostic history')
    active = data['active']
    final = history[-1]
    require(active == [final] and final['tid'] == 1 and final['phase'] == 'dispatch'
            and final['operation'] == 142 and final['native'] == (169 if arch == 'x86_64' else 142)
            and final['call'] == counters['serving'] == counters['calls'], 'expected only the final PID 1 reboot')
    return {key: data[key] for key in ('state', 'pool_stage', 'slots', 'pools', 'counters',
                                       'devices', 'tickets', 'active')}


def differences(control, threaded):
    before, after = control['pools'], threaded['pools']
    require(all(before[name]['capacity'] == pool['capacity'] for name, pool in after.items()),
            'diagnostic pool capacity changed across boots')
    return {name: {sample: pool[sample] - before[name][sample] for sample in SAMPLES}
            for name, pool in after.items()}


def diagnostic_input(image, arch):
    layout = DIAG['load_layout'](image)
    require(layout['arch'] == arch, 'diagnostic image architecture differs from Server profile')
    return {'layout': layout, 'layout_sha256': sha(DIAG['sidecar'](image))}


def prepare_diagnostic(vm, source):
    image = vm.out / ('diagnostic' + vm.kernels['keruba'].suffix)
    if source:
        original = diagnostic_input(source, vm.platform.machine)
        if not vm.review:
            shutil.copyfile(source, image)
            shutil.copyfile(DIAG['sidecar'](source), DIAG['sidecar'](image))
    identity = diagnostic_input(image, vm.platform.machine)
    require(not source or original == identity, 'diagnostic input differs from retained copy')
    digest = identity['layout']['kernel_sha256']
    require(digest != vm.report['kernels']['keruba'], 'expected separate standard and diagnostic images')
    vm.kernels['diagnostic'] = image
    vm.report['kernels']['diagnostic'] = digest
    return identity


def run(vm, diagnostic):
    layout = prepare_diagnostic(vm, diagnostic)
    cloud_files = [vm.source / name for name in ('machine.json', 'result.json')]
    cloud_hashes = {path.name: sha(path) for path in cloud_files}
    arch = vm.platform.machine
    drive = THREADS['drive'](vm.cpus)
    samples = {}
    pristine = vm.pristine.stat()
    disks = {(pristine.st_dev, pristine.st_ino)}
    for label, system in [('linux', 'linux'), ('keruba', 'keruba'),
                          ('diagnostic-control', 'keruba'), ('diagnostic-threads', 'keruba')]:
        instrumented = label.startswith('diagnostic-')
        control = label == 'diagnostic-control'
        options = {'kernel_key': 'diagnostic', 'recorder': Recorder} if instrumented else {}
        record, lines = vm.boot(label, system, control_drive() if control else drive, **options)
        if control:
            record['control'] = control_observations(lines)
        else:
            record['threads'] = THREADS['observations'](lines, vm.cpus)
        record['warning_changes'] = THREADS['SERVICE']['warnings'](record, vm.reference, vm.cpus,
                                                                  guest=GUEST, target=TARGET, raw=vm.serial)
        if system == 'keruba':
            record['shutdown'] = shutdown(lines, vm.cpus)
        case = vm.out / label
        stats = (case / 'root.img').stat()
        key = (stats.st_dev, stats.st_ino)
        require(key not in disks, 'Server boots share a writable disk')
        disks.add(key)
        record['artifacts_sha256'] = {name: sha(case / name) for name in ARTIFACTS}
        evidence = case / 'diagnostics.json'
        if instrumented:
            samples[label] = measurements(read(evidence), arch, vm.cpus, vm.report['kernels']['diagnostic'],
                                           record['shutdown'])
            record['resources'] = samples[label]
            record['diagnostics_sha256'] = sha(evidence)
        else:
            require(not evidence.exists() and not evidence.is_symlink()
                    and not any(case.glob('private-ram-*')), 'unexpected standard boot diagnostic files')

    require(diagnostic_input(vm.kernels['diagnostic'], arch) == layout
            and {path.name: sha(path) for path in cloud_files} == cloud_hashes, 'changed diagnostic or cloud input')
    vm.report.update(schema=SCHEMA, cloud_sha256=cloud_hashes, diagnostic_input=layout,
                     pool_deltas=differences(samples['diagnostic-control'], samples['diagnostic-threads']))
    vm.finish('thread-resources', GUEST)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True, help='retained paired cloud_check.py run')
    parser.add_argument('--kernel', type=Path, help='standard Server image, copied into the run')
    parser.add_argument('--diagnostic', type=Path, help='diagnostic Server image with adjacent layout sidecar')
    parser.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    parser.add_argument('--timeout', type=int, default=1800)
    parser.add_argument('--review', action='store_true')
    args = parser.parse_args()
    if not args.review and not args.diagnostic:
        parser.error('--diagnostic is required for capture')
    if args.timeout <= 0:
        parser.error('choose a positive per-boot timeout')
    try:
        source = args.cloud_run.expanduser().resolve(strict=True)
        out = args.out.expanduser().resolve(strict=args.review)
        kernel = args.kernel.expanduser() if args.kernel else None
        diagnostic = args.diagnostic.expanduser() if args.diagnostic else None
        vm = WORK['Server'](source, out, kernel, args.cpus, args.review, args.timeout, mask_fwupd_timer=True)
        run(vm, diagnostic)
    except (ValueError, KeyError, IndexError, TypeError, OSError, RuntimeError,
            subprocess.SubprocessError, CHECK['REF'].ObservationError) as exc:
        parser.exit(1, f'Ubuntu Server thread resource check error: {exc}\n')


if __name__ == '__main__':
    main()
