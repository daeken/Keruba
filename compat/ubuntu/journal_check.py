#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify persistent Ubuntu Server journals inside pinned AArch64 Linux."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import shutil
import stat
import subprocess

HERE = Path(__file__).resolve().parent
SERVER = runpy.run_path(str(HERE / 'server_check.py'))
CLOUD = runpy.run_path(str(HERE / 'cloud_check.py'))
CONSOLE, REF, SMOKE = (SERVER[name] for name in ('CONSOLE', 'REF', 'SMOKE'))
require, sha, write_json = (SERVER[name] for name in ('require', 'sha', 'write_json'))
EXT4 = CONSOLE['BASE']['EXT4']
PROBE = SERVER['PROBE'].encode()
CLOUD_PROBE = CLOUD['JOURNAL_MESSAGE']
PREFIX = b'KERUBA-JOURNAL-'
FILE = PREFIX + b'FILE: '
BOOT_BEGIN = PREFIX + b'BOOT-BEGIN: '
BOOT_END = PREFIX + b'BOOT-END: '
JOURNAL = re.compile(rb'/var/log/journal/[0-9a-f]{32}/system\.journal')
BOOT_ID = re.compile(r'[0-9a-f]{32}')

INIT_MOUNT = b'''#!/bin/busybox sh
set -eu
export LC_ALL=C TERM=dumb SYSTEMD_COLORS=0 TMPDIR=/var/tmp
mounted=0
proc_mounted=0
scratch_mounted=0
finish() {
    status=$?
    trap - EXIT
    if [ "$scratch_mounted" -eq 1 ]; then
        /bin/busybox umount /mnt/var/tmp || status=1
    fi
    if [ "$proc_mounted" -eq 1 ]; then
        /bin/busybox umount /mnt/proc || status=1
    fi
    if [ "$mounted" -eq 1 ]; then
        /bin/busybox umount /mnt || status=1
    fi
    printf 'KERUBA-JOURNAL-STATUS:%s\\n' "$status"
    /bin/busybox poweroff -f
    exit "$status"
}
trap finish EXIT

'''

INIT_X86_DEVICES = b'''\
# The reference kernel assigns the virtio-blk major at boot.
/bin/busybox mount -n -t devtmpfs -o nosuid devtmpfs /dev
for _ in 1 2 3 4 5; do
    test ! -b /dev/vda || break
    /bin/busybox sleep 1
done
'''

INIT_ROOT = b'''\
test "$(/bin/busybox blockdev --getro /dev/vda)" -eq 1
/bin/busybox mount -n -t ext4 -o ro,noload,nodev,nosuid /dev/vda /mnt
mounted=1
/bin/busybox mount -n -t proc -o ro,nodev,nosuid,noexec proc /mnt/proc
proc_mounted=1
# journalctl --verify builds a temporary index of journal objects.
/bin/busybox mount -n -t tmpfs -o nodev,nosuid,noexec,mode=1777,size=64m tmpfs /mnt/var/tmp
scratch_mounted=1
printf 'KERUBA-JOURNAL-MOUNTED-READ-ONLY\\n'
set -- /mnt/var/log/journal/*/system.journal
test "$#" -eq 1
test -f "$1"
test ! -L "$1"
journal=${1#/mnt}
printf 'KERUBA-JOURNAL-FILE: %s\\n' "$journal"
set -- --file="$journal"
'''

INIT_ROTATED = b'''\
for archive in "/mnt${journal%/*}"/system@*.journal; do
    [ -e "$archive" ] || [ -L "$archive" ] || continue
    test -f "$archive"
    test ! -L "$archive"
    printf 'KERUBA-JOURNAL-FILE: %s\\n' "${archive#/mnt}"
    set -- "$@" --file="${archive#/mnt}"
done
'''

INIT_VERIFY = b'''
printf 'KERUBA-JOURNAL-VERIFY-BEGIN\\n'
verify_status=0
/bin/busybox chroot /mnt /usr/bin/journalctl --no-pager "$@" --verify \
    >/mnt/var/tmp/verify.log 2>&1 || verify_status=$?
/bin/busybox cat /mnt/var/tmp/verify.log
test "$verify_status" -eq 0
printf 'KERUBA-JOURNAL-VERIFY-END\\n'
'''

INIT_FRESH = b'''\
printf 'KERUBA-JOURNAL-ENTRIES-BEGIN\\n'
/bin/busybox chroot /mnt /usr/bin/journalctl --no-pager "$@" -o cat
printf 'KERUBA-JOURNAL-ENTRIES-END\\n'
'''

INIT_HANDOFF = b'''\
# Enumerate boot IDs directly. Their wall-clock ordering can differ from boot order.
/bin/busybox chroot /mnt /usr/bin/journalctl --no-pager "$@" --field=_BOOT_ID >/mnt/var/tmp/boots
while IFS= read -r boot; do
    printf 'KERUBA-JOURNAL-BOOT-BEGIN: %s\\n' "$boot"
    /bin/busybox chroot /mnt /usr/bin/journalctl --no-pager "$@" -o json \
        --output-fields=SYSLOG_IDENTIFIER,_SYSTEMD_UNIT,MESSAGE "_BOOT_ID=$boot" \
        SYSLOG_IDENTIFIER=keruba-check SYSLOG_IDENTIFIER=systemd-journald SYSLOG_IDENTIFIER=keruba-example
    printf 'KERUBA-JOURNAL-BOOT-END: %s\\n' "$boot"
done </mnt/var/tmp/boots
'''

INIT_UNMOUNT = b'''
/bin/busybox umount /mnt/var/tmp
scratch_mounted=0
/bin/busybox umount /mnt/proc
proc_mounted=0
/bin/busybox umount /mnt
mounted=0
printf 'KERUBA-JOURNAL-UNMOUNTED\\n'
'''


def initramfs(busybox, *, handoff=False, x86=False):
    image = Path(busybox).expanduser().read_bytes()
    machine = 'x86-64' if x86 else 'AArch64'
    expected = EXT4['X86']['BUSYBOX_SHA'] if x86 else EXT4['BUSYBOX_SHA256']
    require(hashlib.sha256(image).hexdigest() == expected, f'unexpected pinned {machine} BusyBox digest')
    entry = REF.Entry
    init = INIT_MOUNT + (INIT_X86_DEVICES if x86 else b'') + INIT_ROOT
    init += (INIT_ROTATED if handoff else b'') + INIT_VERIFY
    init += (INIT_HANDOFF if handoff else INIT_FRESH) + INIT_UNMOUNT
    entries = [
        entry('bin', stat.S_IFDIR | 0o755),
        entry('bin/busybox', stat.S_IFREG | 0o755, image),
        entry('dev', stat.S_IFDIR | 0o755),
        entry('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1),
        entry('dev/null', stat.S_IFCHR | 0o666, major=1, minor=3),
    ]
    if not x86:
        entries.append(entry('dev/vda', stat.S_IFBLK | 0o600, major=CONSOLE['DISK']['VDA_MAJOR'], minor=0))
    entries.extend([
        entry('mnt', stat.S_IFDIR | 0o755),
        entry('init', stat.S_IFREG | 0o755, init),
    ])
    return REF.pack_newc(entries)


def check_stages(lines, files, entry_stages):
    mounted = PREFIX + b'MOUNTED-READ-ONLY'
    verify_start, verify_end = PREFIX + b'VERIFY-BEGIN', PREFIX + b'VERIFY-END'
    expected = [mounted, *files, verify_start, verify_end, *entry_stages,
                PREFIX + b'UNMOUNTED', PREFIX + b'STATUS:0']
    require([line for line in lines if line.startswith(PREFIX)] == expected,
            'unexpected verifier stages or nonzero guest status')
    require(any(line.partition(b'] ')[2].startswith(f'Linux version {REF.LINUX_VERSION} '.encode())
                for line in lines[:lines.index(mounted)]), 'missing pinned reference Linux startup')
    reported = lines[lines.index(verify_start) + 1:lines.index(verify_end)]
    require(sorted(reported) == sorted(b'PASS: ' + file[len(FILE):] for file in files),
            'journalctl --verify did not report a single PASS for each system journal')
    require(lines.index(expected[-1]) < len(lines) - 1 and lines[-1].endswith(b'reboot: Power down')
            and not any(b'Kernel panic' in line for line in lines), 'verifier did not power down cleanly')


def serial_lines(raw):
    # Accept serial CRLF while preserving any CR inside a journal line.
    return [line.rstrip(b'\r') for line in raw.removesuffix(b'\n').split(b'\n')]


def check_serial(raw, probe=PROBE):
    lines = serial_lines(raw) if probe == CLOUD_PROBE else raw.replace(b'\r', b'').splitlines()
    files = [line for line in lines if line.startswith(FILE)]
    require(len(files) == 1 and JOURNAL.fullmatch(files[0][len(FILE):]),
            'expected exactly one persistent system.journal path')
    begin, end = PREFIX + b'ENTRIES-BEGIN', PREFIX + b'ENTRIES-END'
    check_stages(lines, files, [begin, end])
    entries = lines[lines.index(begin) + 1:lines.index(end)]
    require(entries.count(probe) == 1, 'missing or repeated exact Ubuntu Server probe in the journal')
    require(entries.count(b'Journal stopped') == 1 and entries.index(probe) < entries.index(b'Journal stopped'),
            'missing, repeated or out-of-order journal shutdown entry')
    return files[0][len(FILE):].decode()


def check_handoff_entries(lines, boot, python):
    entries = [json.loads(line) for line in lines]
    require(all(isinstance(entry, dict) and entry.get('_BOOT_ID') == boot for entry in entries),
            f'unexpected journal record boot ID for {boot}')
    markers = [(i, entry.get('MESSAGE')) for i, entry in enumerate(entries)
               if entry.get('SYSLOG_IDENTIFIER') == 'keruba-check']
    stops = [i for i, entry in enumerate(entries)
             if entry.get('SYSLOG_IDENTIFIER') == 'systemd-journald' and entry.get('MESSAGE') == 'Journal stopped']
    service = [(i, entry) for i, entry in enumerate(entries)
               if entry.get('SYSLOG_IDENTIFIER') == 'keruba-example']
    require(len(markers) == 1 and markers[0][1] == CLOUD_PROBE.decode(),
            f'missing or repeated exact keruba-check marker for boot {boot}')
    require(len(stops) == 1 and markers[0][0] < stops[0],
            f'missing, repeated or out-of-order journal shutdown for boot {boot}')
    if python is None:
        require(not service, f'unexpected Python service in previous boot {boot}')
    else:
        require(len(service) == 1 and service[0][1].get('MESSAGE') == python
                and service[0][1].get('_SYSTEMD_UNIT') == 'keruba-example.service'
                and markers[0][0] < service[0][0] < stops[0],
                f'missing, repeated or unexpected Python systemd service message for boot {boot}')


def check_handoff_serial(raw, previous_boot, current_boot, expected_python):
    require(BOOT_ID.fullmatch(previous_boot) and BOOT_ID.fullmatch(current_boot) and previous_boot != current_boot,
            'expected distinct handoff boot IDs')
    python = expected_python.decode()
    require(python in (f'Linux {REF.LINUX_VERSION}', f"Linux {CONSOLE['KERUBA_RELEASE']}"),
            'unexpected handoff Python identity')
    lines = serial_lines(raw)
    files = [line for line in lines if line.startswith(FILE)]
    paths = [file[len(FILE):] for file in files]
    require(paths and JOURNAL.fullmatch(paths[0]), 'expected exactly one persistent system.journal path')
    directory = paths[0].rsplit(b'/', 1)[0]
    require(len(set(paths)) == len(paths) and all(
        re.fullmatch(re.escape(directory) + rb'/system@[^/\x00-\x20]+\.journal', path) for path in paths[1:]),
        'unexpected or repeated rotated system journal path')
    boot_ids = [line[len(BOOT_BEGIN):] for line in lines if line.startswith(BOOT_BEGIN)]
    require(sorted(boot_ids) == sorted([previous_boot.encode(), current_boot.encode()]),
            'journal did not contain exactly the two recorded handoff boot IDs')
    boot_stages = [(BOOT_BEGIN + boot, BOOT_END + boot) for boot in boot_ids]
    check_stages(lines, files, [stage for pair in boot_stages for stage in pair])
    for boot, (begin, end) in zip(boot_ids, boot_stages):
        boot = boot.decode()
        check_handoff_entries(lines[lines.index(begin) + 1:lines.index(end)], boot,
                              python if boot == current_boot else None)
    return {'journal': paths[0].decode(), 'rotated_journals': [path.decode() for path in paths[1:]],
            'previous_boot': previous_boot, 'current_boot': current_boot, 'python': python}


def retained_inputs(directory):
    run = directory.expanduser().resolve(strict=True)
    report = json.loads((run / 'result.json').read_text())
    require(report['schema'] == 'keruba-ubuntu-server/1' and report['probe'] == PROBE.decode()
            and report['systemd_version'] == SERVER['SYSTEMD_VERSION'], 'unexpected Ubuntu Server run format')
    require(report['cpus'] == list(SERVER['COUNTS']) and type(report['partial']) is bool,
            'unexpected Ubuntu Server run CPU plan')
    systems = ('linux',) if report['partial'] else SERVER['SYSTEMS']
    remaining = {(system, cpus) for system in systems for cpus in SERVER['COUNTS']}
    inputs = []
    for boot in report['boots']:
        system, cpus = boot['system'], boot['cpus']
        case = f'{cpus}cpu-{system}'
        require(type(cpus) is int and (system, cpus) in remaining and boot['case'] == case,
                'unexpected or repeated server boot')
        remaining.remove((system, cpus))
        evidence = run / case
        serial = evidence / 'serial.bin'
        require((evidence / 'status.json').read_bytes() == b'0\n' and sha(serial) == boot['serial_sha256'],
                f'saved boot status or serial digest differs in {evidence}')
        SERVER['check_serial'](serial.read_bytes(), system, cpus)
        require(re.fullmatch(r'[0-9a-f]{64}', boot['after']), f'invalid recorded post-shutdown digest for {case}')
        inputs.append((case, evidence / 'root.img', boot['after']))
    require(not remaining, 'missing Ubuntu Server boots')
    return run, inputs


def retained_cloud_inputs(directory):
    run = directory.expanduser().resolve(strict=True)
    report = json.loads((run / 'result.json').read_text())
    machine = json.loads((run / 'machine.json').read_text())
    systems, counts = list(CLOUD['SYSTEMS']), list(CLOUD['COUNTS'])
    require(report['schema'] == machine['schema'] == CLOUD['SCHEMA'] and report['partial'] is False,
            'expected a complete Ubuntu cloud run')
    python = report['python']
    require(type(python) is bool and machine['python'] is python
            and all(record['systems'] == systems and record['cpus'] == counts
                    and all(type(cpus) is int for cpus in record['cpus'])
                    for record in (machine, report)),
            'expected both kernels at both CPU counts and matching Python selection')

    cloud = CLOUD['CLOUD']
    cloud_sha = cloud['sha']
    qemu = machine['qemu']
    require(Path(qemu).is_absolute() and Path(qemu).is_file()
            and cloud_sha(Path(qemu)) == machine['qemu_sha256'] == report['qemu_sha256'],
            'cloud run QEMU executable digest changed')
    before = cloud_sha(run / 'pristine.img')
    require(before == cloud['DISK_SHA'] == report['disk_sha256'], 'cloud run pristine disk digest changed')
    kernels = {system: cloud_sha(run / f'{system}.Image') for system in systems}
    require(kernels == report['kernels'] and kernels['linux'] == REF.LINUX_IMAGE_SHA,
            'cloud run kernel image digest changed')

    stdin = b''.join(data for _, data in CLOUD['drive'](python))
    remaining = {(system, cpus) for system in systems for cpus in counts}
    inputs = []
    for boot in report['boots']:
        system, cpus = boot['system'], boot['cpus']
        case = f'{cpus}cpu-{system}'
        require(type(cpus) is int and (system, cpus) in remaining and boot['case'] == case,
                'unexpected or repeated cloud boot')
        remaining.remove((system, cpus))
        evidence = run / case
        disk = evidence / 'root.img'
        command = CLOUD['SYSTEMD_CONSOLE']['command'](qemu, run / f'{system}.Image', disk, cpus, cloud=True)
        require(boot['before'] == before
                and json.loads((evidence / 'launch.json').read_text()) == {'argv': command, 'before': before},
                f'wrong QEMU command or pristine disk in {evidence}')
        require((evidence / 'stdin.bin').read_bytes() == stdin, f'wrong serial input in {evidence}')
        require((evidence / 'status.json').read_bytes() == b'0\n'
                and not (evidence / 'qemu-stderr.bin').read_bytes(), f'QEMU failed in {evidence}')
        serial = evidence / 'serial.bin'
        require(cloud_sha(serial) == boot['serial_sha256'], f'cloud run serial digest changed in {evidence}')
        try:
            observations = CLOUD['check_serial'](serial.read_bytes(), system, cpus, python)
        except ValueError as error:
            raise ValueError(f'{serial}: {error}') from error
        require(all(boot[key] == value for key, value in observations.items()),
                f'cloud run observations differ in {evidence}')
        require(cloud_sha(disk) == boot['after'], f'cloud run post-shutdown disk digest changed in {evidence}')
        inputs.append((case, disk, boot['after']))
    require(not remaining, 'missing Ubuntu cloud boots')
    return run, inputs


def verify_disk(out, qemu, kernel, initrd, source, expected, timeout, *, probe=PROBE, handoff=None,
                review=False, command_for=None):
    initial = sha(source)
    require(expected is None or initial == expected, f'post-shutdown disk digest differs for {source}')
    copy = out / 'journal.img'
    if not review:
        out.mkdir()
        shutil.copyfile(source, copy)
        require(sha(copy) == initial, f'private verifier disk differs from its source {source}')
    require(not copy.samefile(source), f'verifier disk aliases its source {source}')
    if command_for is None:
        command_for = CONSOLE['DISK']['fixture_command']
    command = command_for(qemu, kernel, initrd, copy, readonly=True)
    launch = {'argv': command, 'source': str(source), 'before_sha256': initial}
    serial = out / 'serial.bin'
    try:
        if review:
            require(json.loads((out / 'launch.json').read_text()) == launch, 'wrong verifier command or source')
            require((out / 'status.json').read_bytes() == b'0\n'
                    and not (out / 'qemu-stderr.bin').read_bytes(), 'recorded verifier QEMU failed')
            raw = serial.read_bytes()
        else:
            write_json(out / 'launch.json', launch)
            raw, stderr, status = SMOKE['boot'](command, timeout, out)
            write_json(out / 'status.json', status)
            require(status == 0 and not stderr, 'verifier QEMU failed')
        journal = check_handoff_serial(raw, *handoff) if handoff is not None else {'journal': check_serial(raw, probe)}
    except (SMOKE['SmokeError'], ValueError) as error:
        raise ValueError(f'{serial}: {error}') from error
    finally:
        source_after = initial if review else sha(source)
        copy_after = sha(copy)
        require(source_after == copy_after == initial, f'disk digest changed during verification of {source}')
    return {'case': out.name, 'source': str(source), **journal, 'before_sha256': initial,
            'source_after_sha256': source_after, 'verifier_after_sha256': copy_after,
            'serial_sha256': sha(serial)}


def run(args):
    server_run = cloud_run = handoff_run = None
    if args.handoff_run is not None:
        handoff = runpy.run_path(str(HERE / 'cloud_handoff.py'))
        handoff_run, inputs = handoff['retained_handoff_inputs'](args.handoff_run, args.cloud_run, args.qemu)
        cloud_run = args.cloud_run.expanduser().resolve(strict=True)
    elif args.server_run is not None:
        server_run, inputs = retained_inputs(args.server_run)
    elif args.cloud_run is not None:
        cloud_run, inputs = retained_cloud_inputs(args.cloud_run)
    else:
        inputs = [(f'input-{i}', source.expanduser().resolve(strict=True), None)
                  for i, source in enumerate(args.disk, 1)]
    out = args.out.expanduser().resolve()
    qemu = CONSOLE['qemu_binary'](args.qemu)
    initrd = out / 'verify.cpio'
    archive = initramfs(args.busybox, handoff=handoff_run is not None)
    if args.review:
        require(sha(out / 'linux.Image') == REF.LINUX_IMAGE_SHA, 'verifier kernel changed')
        require(initrd.read_bytes() == archive, 'verifier initramfs changed')
    else:
        kernel = CONSOLE['linux_image'](args.linux_image)
        out.mkdir(mode=0o700, parents=True)
        initrd.write_bytes(archive)
        shutil.copyfile(kernel, out / 'linux.Image')
    results = []
    probe = CLOUD_PROBE if cloud_run is not None else PROBE
    for case, source, expected, *boot in inputs:
        print(f'Checking persistent journal in {case}', flush=True)
        results.append(verify_disk(out / case, qemu, out / 'linux.Image', initrd, source, expected,
                                   args.timeout, probe=probe, handoff=boot or None, review=args.review))
    report = out / 'result.json'
    summary = {'schema': 'keruba-ubuntu-journal/1', 'server_run': str(server_run) if server_run else None,
               'linux_sha256': REF.LINUX_IMAGE_SHA, 'qemu_sha256': sha(Path(qemu)),
               'initramfs_sha256': sha(initrd), 'journals': results}
    if cloud_run is not None:
        summary['cloud_run'] = str(cloud_run)
    if handoff_run is not None:
        summary['handoff_run'] = str(handoff_run)
    if args.review:
        require(json.loads(report.read_text()) == summary, 'journal record changed on independent review')
    else:
        write_json(report, summary)
    print(f'PASS {len(results)} persistent Ubuntu journal checks ({report})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new directory for private verifier disks and logs, or a retained run')
    cli.add_argument('--review', action='store_true', help='recheck a retained run without booting QEMU')
    inputs = cli.add_mutually_exclusive_group(required=True)
    inputs.add_argument('--server-run', type=Path, help='retained server_check.py run directory')
    inputs.add_argument('--cloud-run', type=Path, help='complete retained cloud_check.py run directory')
    inputs.add_argument('--disk', type=Path, action='append', help='direct test disk for development, repeatable')
    cli.add_argument('--handoff-run', type=Path, help='retained cloud_handoff.py run directory, requires --cloud-run')
    cli.add_argument('--busybox', type=Path, default=EXT4['BUSYBOX'], help='pinned static AArch64 BusyBox')
    cli.add_argument('--linux-image', type=Path, default=CONSOLE['LINUX'])
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--timeout', type=int, default=90, help='seconds per verifier boot')
    args = cli.parse_args(argv)
    if args.handoff_run is not None and args.cloud_run is None:
        cli.error('--handoff-run requires --cloud-run')
    if not 1 <= args.timeout <= 900:
        cli.error('choose a boot timeout between 1 and 900 seconds')
    try:
        run(args)
    except (OSError, RuntimeError, TypeError, ValueError, KeyError, subprocess.SubprocessError) as error:
        cli.exit(1, f'Ubuntu journal check failed: {error}\n')


if __name__ == '__main__':
    main()
