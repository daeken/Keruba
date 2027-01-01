#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a RAM-only Alpine shell and run the same initrd on Linux and the Xavier kernel."""
import argparse
from hashlib import sha256
import io
import json
from pathlib import Path
import re
import runpy
import stat
import subprocess
import sys
import tarfile
import tempfile

from xavier_linux import (ARGS, OUT, ROOT, build_images, check, check_platform, linux_shell,
                          linux_smp, rehearsal)

SOURCE = ROOT / 'compat/alpine'
BUILD = runpy.run_path(str(SOURCE / 'threads/build.py'))
THREADS = runpy.run_path(str(SOURCE / 'threads/run.py'))
REF = linux_shell.reference
SMOKE = linux_smp.smoke
ARCHIVE, DIGEST = BUILD['ARCHIVES']['aarch64']
CASES = ','.join(THREADS['CASES'])
THREAD_ARGS = f'keruba.musl_threads={CASES}'
PROMPT = b'keruba-alpine$ '
COMMANDS = (b'uname -a', b'cat /etc/alpine-release', b'nproc', b'id', b'parallel-sums',
            b'stat -f -c "%t %T" / /proc',
            b'local_apk add /opt/apks/*.apk; echo status=$?',
            b'local_apk add --force-non-repository /opt/apks/*.apk',
            b'jq -M -n "6*7"', b'tree -L 1 /opt', b'exit')
LOADER = '/lib/ld-musl-aarch64.so.1'


def entries(source, program, packages):
    """Convert the pinned archive in memory. No member is extracted onto the host."""
    entry = REF.Entry
    items = []
    for member in source:
        name = member.name.removeprefix('./')
        if member.isdir():
            kind, data = stat.S_IFDIR, b''
        elif member.issym():
            kind, data = stat.S_IFLNK, member.linkname.encode('ascii')
        elif member.isfile():
            kind, data = stat.S_IFREG, source.extractfile(member).read()
            if name == 'etc/inittab':
                data = (b'::sysinit:/bin/mount -t proc proc /proc\n'
                        b'::wait:/bin/sh /usr/local/bin/musl-thread-run\n'
                        b'ttyAMA0::wait:-/bin/sh\n'
                        b'::once:/bin/busybox poweroff -f\n')
        else:
            raise ValueError(f'unsupported archive member: {name}')
        items.append(entry(name, kind | member.mode, data, uid=member.uid, gid=member.gid))
    profile = (b"export PS1='keruba-alpine$ ' TERM=dumb LC_ALL=C HISTFILE=/dev/null\n"
               b"printf '\\nAlpine Linux %s / %s\\n' \"$(cat /etc/alpine-release)\" \"$(uname -m)\"\n"
               b'local_apk() { apk --no-network --repositories-file /dev/null "$@"; }\n'
               b"uname -a\n"
               b"echo 'Type exit to shut down.'\n")
    items.extend([
        entry('init', stat.S_IFLNK | 0o777, b'sbin/init'),
        entry('etc/profile.d/keruba.sh', stat.S_IFREG | 0o644, profile),
        entry(BUILD['PROGRAM'], stat.S_IFREG | 0o755, program),
        entry(BUILD['GUEST'], stat.S_IFREG | 0o755, (SOURCE / 'threads/guest.sh').read_bytes()),
        entry('usr/local/bin/parallel-sums', stat.S_IFREG | 0o755, (SOURCE / 'ram/parallel.sh').read_bytes()),
        entry('opt/apks', stat.S_IFDIR | 0o755),
    ])
    for name, major, minor, mode in (
            ('console', 5, 1, 0o600), ('ttyAMA0', 204, 64, 0o600), ('tty', 5, 0, 0o666),
            ('null', 1, 3, 0o666), ('zero', 1, 5, 0o666), ('full', 1, 7, 0o666)):
        items.append(entry('dev/' + name, stat.S_IFCHR | mode, major=major, minor=minor))
    for line in (SOURCE / 'packages.sha256').read_text().splitlines():
        digest, filename = line.split()
        if filename.startswith(('ed-', 'jq-', 'oniguruma-', 'tree-')):
            data = BUILD['FIXTURE']['_verified_archive'](packages / filename, digest)
            items.append(entry('opt/apks/' + filename, stat.S_IFREG | 0o644, data))
    names = {item.name for item in items}
    check(len(names) == len(items) <= 1024, 'duplicate member or oversized initrd namespace')
    check(sum(n.startswith('opt/apks/') for n in names) == 4, 'expected four pinned packages')
    return items


def archive(path, headers, packages, clang):
    data = BUILD['FIXTURE']['_verified_archive'](path, DIGEST)
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as source, tempfile.TemporaryDirectory() as work:
        loader = source.extractfile('.' + LOADER).read()
        probe = BUILD['compile_probe'](Path(work), 'aarch64', LOADER, loader, headers, clang)
        items = entries(source, probe, packages)
    print(f'{len(items)} entries, thread probe {sha256(probe).hexdigest()}')
    return REF.pack_newc(items)


def check_ram(line, expected):
    match = re.fullmatch(rb'Keruba RAM total=(\d+) reserved=(\d+) metadata=(\d+) managed=(\d+) '
                         rb'ranges=(\d+) first=(0x[0-9a-f]+)', line)
    check(match, 'missing physical memory report')
    total, reserved, metadata, managed, ranges, first = (int(x, 0) for x in match.groups())
    check(total == expected and total == reserved + metadata + managed and
          all(x > 0 and not x % 4096 for x in (reserved, metadata, managed, first)) and
          not metadata % (2 << 20) and managed > total * 9 // 10 and 1 <= ranges <= 64,
          'unaccounted or missing RAM')
    return dict(total=total, reserved=reserved, metadata=metadata, managed=managed,
                ranges=ranges, first=first)


def observe(raw, *, linux=False, physical=False, ram_bytes=None):
    """Compare every case, command, status and result. Allow only known terminal queries."""
    check(not (linux and physical), 'Linux is a separate QEMU control')
    lines = raw.split(b'\r\n')
    check(lines[-1] == b'', 'incomplete serial output')
    check(not any(w in raw for w in (b'Kernel panic', b'BUG:', b'Oops:', b'panicked at',
                                      b'Keruba boot refused')), 'kernel error')
    begin = f'MUSL-THREADS ready aarch64 {CASES}'.encode()
    check(lines.count(begin) == 1, 'missing or repeated pthread run')
    index = lines.index(begin)
    check(not any(x.startswith(b'MUSL-') for x in lines[:index]), 'unexpected early output')
    summary = {}
    if linux:
        check(b'Linux version 6.12.121 ' in raw and b'Total of 4 processors activated.' in raw
              and b'Run /init as init process' in raw, 'wrong Linux control')
    else:
        dynamic = ram_bytes is not None
        early = check_platform(raw, 4, physical=physical, dynamic=dynamic)
        start = 7 if dynamic else 6
        check(early[start + 7:index] == [b'Keruba SMP online=4', b''], 'unexpected early startup')
        initrd = re.fullmatch(rb'Keruba initrd 0x93000000\.\.0x[0-9a-f]+, ([1-9]\d*) frames', early[start])
        audit = re.fullmatch(rb'Keruba MMU A=(\d+) B=(\d+) reissued=(\d+) stale=denied zero=4096',
                             early[start + 1])
        check(initrd and audit and audit[1] == audit[3] and audit[1] != audit[2]
              and max(map(int, audit.groups())) < int(initrd[1])
              and re.fullmatch(rb'Keruba EL0 /init entry=0x[0-9a-f]+ sp=0x[0-9a-f]+', early[start + 2]),
              'initrd or initial memory check')
        if dynamic:
            summary['ram'] = check_ram(early[6], ram_bytes)
            check(summary['ram']['managed'] == int(initrd[1]) * 4096, 'frame pool size')
            if ram_bytes >= 4 << 30:
                check(summary['ram']['first'] >= 1 << 32, 'did not exercise high physical memory')
        else:
            check(audit.groups() == (b'0', b'1', b'0') and int(initrd[1]) == 16384, 'fixed bank')
    data = lines[index:]
    if linux:
        # Linux can report entropy initialization while jq is starting.
        data = [line for line in data if not re.fullmatch(rb'\[ *\d+\.\d+\] random: crng init done', line)]
    expected = [begin]
    for case in THREADS['CASES']:
        expected.extend([f'MUSL-THREADS start {case}'.encode(), *THREADS['probe_markers'](case), b'',
                         f'MUSL-THREADS end {case} 0'.encode()])
    expected.extend([b'MUSL-THREADS done', b'', b'Alpine Linux 3.25.1 / aarch64'])
    check(data[:len(expected)] == expected, 'different native thread results or release')
    summary['pthread_cases'] = list(THREADS['CASES'].keys())
    console = data[len(expected):]
    check(len(console) > 2, 'incomplete profile')
    uname = console[0]
    if linux:
        check(re.fullmatch(rb'Linux \(none\) 6\.12\.121 #1 SMP [ -~]+ aarch64 Linux', uname), 'Linux uname')
    else:
        check(uname == b'Linux keruba 6.12.121-keruba Keruba Linux personality aarch64 Linux', 'Keruba uname')
    check(console[1] == b'Type exit to shut down.', 'missing Alpine profile')
    warning = (b'ERROR: You tried to add a non-repository package to system, but it would be lost on next reboot. '
               b'Enable package caching (apk cache --help) or use --force-non-repository if you know what you are doing.')
    results = [
        [uname], [b'3.25.1'], [b'4'], [b'uid=0(root) gid=0(root)'], [b'Four sums correct'],
        [b'1021994 tmpfs', b'9fa0 proc'], [warning, b'status=99'],
        [b'(1/4) Installing ed (1.22.6-r0)', b'(2/4) Installing oniguruma (6.9.10-r0)',
         b'(3/4) Installing jq (1.8.2-r0)', b'(4/4) Installing tree (2.3.2-r0)',
         b'Executing busybox-1.38.0-r9.trigger', b'OK: 9557 KiB in 20 packages'],
        [b'42'], [b'/opt', b'`-- apks', b'', b'2 directories, 0 files'], [],
    ]
    pos = 2
    for command, result in zip(COMMANDS, results, strict=True):
        check(pos < len(console) and console[pos] in (PROMPT + command, PROMPT + b'\x1b[6n' + command),
              f'wrong command or prompt: {command!r}')
        pos += 1
        check(console[pos:pos + len(result)] == result, f'wrong output for {command!r}')
        pos += len(result)
    summary['console_commands'] = len(COMMANDS)
    tail = console[pos:-1]
    if linux:
        check(tail and re.fullmatch(rb'\[ *\d+\.\d+\] reboot: Power down', tail[-1])
              and all(re.fullmatch(rb'\[ *\d+\.\d+\] Flash device refused suspend due to active operation \(state 20\)',
                                   x) for x in tail[:-1]), 'Linux shutdown')
    else:
        check(len(tail) == 8 and tail[-1] == b'Keruba power down', 'shutdown omitted or duplicated')
        drained = re.fullmatch(rb'Keruba MMU drained=(\d+) frame=(\d+) old=(\d+) new=(\d+) zero=4096', tail[-2])
        check(drained and int(drained[1]) and 0 < int(drained[3]) < int(drained[4]), 'missing final scrub')
        summary.update(REF.check_keruba_shutdown(tail[:-2], 4, init_may_run=True))
        check(all(c['timer'] for c in summary['per_cpu']) and summary['migrations'] and summary['overlap_ns'],
              'expected preemptible work on four CPUs')
        summary['retired'] = int(drained[1])
    return summary


def smoke(qemu, folder, linux, cpus=4, *, ram_mib=None):
    qemu = SMOKE.executable(qemu)
    initrd = folder / 'alpine.cpio'
    args = f'{ARGS} keruba.cpus={cpus} {THREAD_ARGS}'
    if linux:
        REF.require_digest(linux, REF.LINUX_IMAGE_SHA)
        command = REF.qemu_command(qemu, linux.resolve(), initrd, cpus=cpus)
        command[-1] += ' ' + THREAD_ARGS
        tag = f'linux-{cpus}'
    else:
        tag = f'virt-{cpus}-alpine'
        command = rehearsal(qemu, folder, cpus, initrd, tag, args, memory_mib=ram_mib or 2048)
    output = folder / tag
    output.mkdir(exist_ok=True)
    (output / 'record.json').unlink(missing_ok=True)
    drive = [(PROMPT, c + b'\n') for c in COMMANDS]
    raw, err, rc = SMOKE.boot(command, 120, output, drive)
    check(not err and rc == 0, f'{tag} failed, see {output}')
    observed = observe(raw, linux=linux is not None, ram_bytes=ram_mib and ram_mib << 20)
    record = {'command': [str(a) for a in command], 'serial': sha256(raw).hexdigest(),
              'kernel': REF.digest(linux if linux else folder / 'Image'), 'archive': REF.digest(initrd),
              'observed': observed}
    (output / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(f'{tag} passed all six musl tests, four sums, tmpfs and apk checks, jq and tree')


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--archive', type=Path, default=ARCHIVE)
    cli.add_argument('--packages', type=Path)
    cli.add_argument('--headers', type=Path, default=BUILD['HEADERS'])
    cli.add_argument('--clang', default='clang')
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--smoke', action='store_true')
    cli.add_argument('--linux', type=Path)
    cli.add_argument('--ram-mib', type=int, help='use the dynamic RAM profile and this much memory in QEMU')
    args = cli.parse_args()
    packages = args.packages or args.archive.parent / 'packages'
    initrd = archive(args.archive, args.headers, packages, args.clang)
    if args.ram_mib is not None and not 2048 <= args.ram_mib <= 32768:
        cli.error('--ram-mib must be between 2048 and 32768')
    profile = 'dynamic-ram' if args.ram_mib else 'large-initrd'
    folder = build_images(OUT / ('ram' if args.ram_mib else 'alpine'), 'xavier,paired,' + profile,
                          {'alpine.cpio': initrd})
    if args.smoke:
        smoke(args.qemu, folder, None, ram_mib=args.ram_mib)
    if args.linux:
        smoke(args.qemu, folder, args.linux)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, KeyError, tarfile.TarError, subprocess.SubprocessError,
            REF.RunError, SMOKE.SmokeError, BUILD['SMOKE']['SmokeError']) as error:
        sys.exit(f'Xavier Alpine: {error}')
