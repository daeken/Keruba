#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot each retained Ubuntu Server root on the other kernel and run a systemd service."""
import argparse
import json
from pathlib import Path
import re
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
JOURNAL = runpy.run_path(str(HERE / 'journal_check.py'))
CHECK = JOURNAL['CLOUD']
CLOUD, CONSOLE, require, write_json = (CHECK[k] for k in ('CLOUD', 'CONSOLE', 'require', 'write_json'))
SCHEMA = 'keruba-ubuntu-cloud-handoff/2'
BASELINE_SCHEMA = 'keruba-ubuntu-cloud-handoff/1'
BOOT_HISTORY = (
    b"journalctl --no-pager --list-boots | while read -r idx id rest; do "
    b"[[ $idx = IDX ]] || printf 'HANDOFF boot=%s %s\\n' \"$idx\" \"$id\"; done",
    b"current=$(</proc/sys/kernel/random/boot_id) && printf 'HANDOFF current=%s\\n' \"${current//-/}\"",
    b"previous=$(journalctl --no-pager -b -1 -o cat -t keruba-check)"
    b" && [[ $previous != *$'\\n'* ]] && printf 'HANDOFF previous=%s\\n' \"$previous\"",
)
PLATFORM = (
    b"arch=$(dpkg --print-architecture) && printf 'HANDOFF package-arch=%s\\n' \"$arch\"",
    b"python3 -I -c 'import sysconfig; print(\"HANDOFF platform=\" + sysconfig.get_platform(), "
    b"sysconfig.get_config_var(\"MULTIARCH\"), sysconfig.get_config_var(\"EXT_SUFFIX\"))'",
)
SERVICE = (
    b"test ! -e /run/systemd/system/keruba-example.service && printf '%s\\n' "
    b"'[Unit]' 'Description=Keruba Python example' '[Service]' 'Type=oneshot' "
    b"'SyslogIdentifier=keruba-example' "
    b"'ExecStart=/usr/bin/python3 -I -S -c \"import os; print(os.uname().sysname, os.uname().release)\"' "
    b">/run/systemd/system/keruba-example.service && echo 'HANDOFF unit=installed'",
    b"systemctl daemon-reload && systemctl start keruba-example.service && echo 'HANDOFF unit=started'",
    b"journalctl --sync && message=$(journalctl --no-pager -b 0 -t keruba-example -o cat)"
    b" && [[ $message != *$'\\n'* ]] && printf 'HANDOFF python=%s\\n' \"$message\"",
    b"systemctl is-system-running --wait | grep -qx running && echo 'HANDOFF system=running'",
)


def drive(*, legacy=False, platform=CHECK['ARM']):
    requests = CHECK['drive'](True, platform=platform)
    commands = BOOT_HISTORY + (() if legacy else PLATFORM) + SERVICE
    requests[-2:-2] = [(CONSOLE['PROMPT'], line + b'\n') for line in commands]
    return requests


def check_handoff(raw, system, *, legacy=False, platform=CHECK['ARM']):
    """Match the two boot IDs with procfs and collect only active console observations."""
    lines = CHECK['serial_lines'](raw)
    observed = [line.removeprefix('HANDOFF ') for line in lines if line.startswith('HANDOFF ')]
    platform_fields = []
    if not legacy:
        # A reload may return success despite a generator failing to load.
        for line in lines:
            require(not re.search(r'/system-generators/\S+ (?:failed|was killed)\b', line),
                    f'systemd generator error: {line}')
        abi = platform.machine + '-linux-gnu'
        platform_fields = [f'package-arch={platform.package_arch}',
                           f'platform=linux-{platform.machine} {abi} .cpython-314-{abi}.so']
    require(len(observed) == 8 + len(platform_fields), f'missing or duplicated handoff observations: {observed!r}')
    start = CHECK['one_line'](lines, r'CLOUD-CHECK shared=.+', 'missing or repeated Python mapping check')
    end = CHECK['one_line'](lines, r'CLOUD-CHECK END', 'missing or repeated console end')
    require(start < lines.index('HANDOFF ' + observed[0]) < lines.index('HANDOFF ' + observed[-1]) < end,
            'handoff observations outside the active console')
    previous = re.fullmatch(r'boot=-1 ([0-9a-f]{32})', observed[0])
    current = re.fullmatch(r'boot=0 ([0-9a-f]{32})', observed[1])
    require(previous and current and previous[1] != current[1] and observed[2] == 'current=' + current[1],
            'expected the previous boot and a distinct current boot matching /proc')
    uname = CONSOLE['identity'](system, machine=platform.machine).removesuffix(' ' + platform.machine)
    expected = ['previous=' + CHECK['JOURNAL_MESSAGE'].decode(), *platform_fields, 'unit=installed', 'unit=started',
                f'python={uname}', 'system=running']
    require(observed[3:] == expected, f'wrong handoff observations: {observed!r}')
    return {'previous_boot': previous[1], 'current_boot': current[1], 'handoff': observed[3:]}


def boot_case(case, source, before, command, timeout, requests, *, launch=CHECK['launch_case']):
    case.mkdir(mode=0o700)
    disk = case / 'root.img'
    CLOUD['_copy_file'](source, disk)
    require(not source.samefile(disk) and CLOUD['sha'](disk) == before, f'wrong handoff copy of {source}')
    launch(case, command, timeout, requests, before)
    require(CLOUD['sha'](source) == before, f'source changed during handoff of {source}')


def check(directory, cloud_run, qemu, *, review, timeout=1800):
    src, inputs = JOURNAL['retained_cloud_inputs'](cloud_run)
    baseline = src / 'result.json'
    report = json.loads(baseline.read_text())
    require(report['python'] is True, 'the cloud run needs --python')
    qemu = CONSOLE['qemu_binary'](qemu)
    require(CLOUD['sha'](Path(qemu)) == report['qemu_sha256'], 'QEMU differs from cloud run')
    out = directory.expanduser().resolve()
    if not review:
        out.mkdir(mode=0o700, parents=True)
    result = out / 'result.json'
    recorded = json.loads(result.read_text()) if review else None
    schema = recorded['schema'] if review else SCHEMA
    legacy = review and schema == BASELINE_SCHEMA
    require(legacy or schema == SCHEMA, 'unexpected handoff evidence schema')
    requests = drive(legacy=legacy)
    boots = []
    for name, source, before in inputs:
        count, previous = name.split('cpu-')
        cpus = int(count)
        system = 'keruba' if previous == 'linux' else 'linux'
        case = out / f'{name}-to-{system}'
        disk = case / 'root.img'
        command = CHECK['SYSTEMD_CONSOLE']['command'](qemu, src / f'{system}.Image', disk, cpus, cloud=True)
        print(f'Checking Ubuntu Server handoff on {case.name}', flush=True)
        if not review:
            boot_case(case, source, before, command, timeout, requests)
        boot = CHECK['inspect_case'](case, command, before, system, cpus, True, requests)
        require(boot['after'] != before and not disk.samefile(source), f'no separate updated disk in {case}')
        serial = case / 'serial.bin'
        try:
            handoff = check_handoff(serial.read_bytes(), system, legacy=legacy)
        except ValueError as error:
            raise ValueError(f'{serial}: {error}') from error
        boots.append({**boot, 'from': previous, **handoff})
    results = {'schema': schema, 'cloud_result_sha256': CLOUD['sha'](baseline), 'kernels': report['kernels'],
               'qemu_sha256': report['qemu_sha256'], 'boots': boots}
    if review:
        require(results == recorded, 'handoff record changed on independent review')
    else:
        write_json(result, results)
    print(f'PASS {len(boots)} Ubuntu Server handoffs, systemd services and filesystem checks ({result})')
    return out, boots


def retained_handoff_inputs(directory, cloud_run, qemu):
    """Review both sets of boot evidence before opening any private verifier disks."""
    out, boots = check(directory, cloud_run, qemu, review=True)
    return out, [(b['case'], out / b['case'] / 'root.img', b['after'], b['previous_boot'], b['current_boot'],
                  CONSOLE['identity'](b['system']).removesuffix(' aarch64').encode()) for b in boots]


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new directory for private boot disks and logs, or retained run for --review')
    cli.add_argument('--cloud-run', required=True, type=Path, help='complete cloud_check.py --python run')
    cli.add_argument('--review', action='store_true', help='recheck the recorded run without booting QEMU')
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--timeout', type=int, default=1800, help='seconds per boot')
    args = cli.parse_args(argv)
    if args.timeout < 1:
        cli.error('choose a positive per-boot timeout')
    try:
        check(args.out, args.cloud_run, args.qemu, review=args.review, timeout=args.timeout)
    except (OSError, RuntimeError, TypeError, ValueError, KeyError, subprocess.SubprocessError) as error:
        cli.exit(1, f'Ubuntu Server handoff failed: {error}\n')


if __name__ == '__main__':
    main()
