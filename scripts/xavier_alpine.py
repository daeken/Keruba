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

from xavier_linux import (ARGS, OUT, ROOT, build_images, check, check_platform, header, linux_shell,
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


def entries(source, program, packages, *, arch='aarch64', ethernet=False):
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
                data = b'::sysinit:/bin/mount -t proc proc /proc\n'
                if ethernet:
                    data += b'::sysinit:/bin/sh /usr/local/sbin/keruba-resolver\n'
                data += (b'::wait:/bin/sh /usr/local/bin/musl-thread-run\n'
                         b'ttyAMA0::wait:-/bin/sh\n'
                         b'::once:/bin/busybox poweroff -f\n')
                if arch == 'x86_64':
                    data = data.replace(b'ttyAMA0', b'ttyS0')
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
    tty = ('ttyS0', 4, 64, 0o600) if arch == 'x86_64' else ('ttyAMA0', 204, 64, 0o600)
    for name, major, minor, mode in (
            ('console', 5, 1, 0o600), tty, ('tty', 5, 0, 0o666),
            ('null', 1, 3, 0o666), ('zero', 1, 5, 0o666), ('full', 1, 7, 0o666)):
        items.append(entry('dev/' + name, stat.S_IFCHR | mode, major=major, minor=minor))
    pins = ROOT / 'compat/x86_64/alpine' if arch == 'x86_64' else SOURCE
    for line in (pins / 'packages.sha256').read_text().splitlines():
        digest, filename = line.split()
        if filename.startswith(('ed-', 'jq-', 'oniguruma-', 'tree-')):
            data = BUILD['FIXTURE']['_verified_archive'](packages / filename, digest)
            items.append(entry('opt/apks/' + filename, stat.S_IFREG | 0o644, data))
    names = {item.name for item in items}
    check(len(names) == len(items), 'duplicate archive member')
    check(sum(n.startswith('opt/apks/') for n in names) == 4, 'expected four pinned packages')
    return items


def board_probes(out, headers, clang, ethernet=False, *, standalone=None):
    """Link the same static musl programs for the Linux control and the kit."""
    out.mkdir(parents=True, exist_ok=True)
    include = out / 'include'
    BUILD['unpack_headers'](headers, include)
    files = ('crt1.o', 'crti.o', 'libc.a', 'crtn.o')
    pins = {name: sha for sha, name in
            (line.split() for line in BUILD['HEADER_PINS'].read_text().splitlines() if line)}
    def package(path, name):
        data = BUILD['FIXTURE']['_verified_archive'](path, pins[name])
        return tarfile.open(fileobj=io.BytesIO(data), mode='r:gz', ignore_zeros=True)

    with package(headers, BUILD['HEADERS'].name) as apk:
        for name in files:
            item = apk.getmember('usr/lib/' + name)
            check(item.isfile(), 'expected a regular musl object')
            (out / name).write_bytes(apk.extractfile(item).read())
    # Static musl's printf also needs the compiler's quad precision helpers.
    gcc = 'gcc-14.2.0-r6.apk'
    with package(headers.parent / gcc, gcc) as apk:
        obj = apk.getmember('usr/lib/gcc/aarch64-alpine-linux-musl/14.2.0/libgcc.a')
        check(obj.isfile(), 'expected a regular compiler runtime')
        (out / 'libgcc.a').write_bytes(apk.extractfile(obj).read())
    compiler = BUILD['SMOKE']['executable'](clang)
    linker = BUILD['SMOKE']['linker_for'](BUILD['SMOKE']['executable']('rustc'))
    programs = [standalone] if standalone else ['storage-read']
    if ethernet:
        programs.append('ethernet')
    for name in programs:
        source = ROOT / 'compat/xavier' / (name + '.c')
        obj = out / (name + '.o')
        subprocess.run([compiler, '--target=aarch64-linux-musl', '-std=c11', '-O2', '-Wall',
                        '-Wextra', '-Werror', '-fno-stack-protector', '-nostdlibinc', '-isystem',
                        include, '-c', source, '-o', obj], check=True)
        binary = out / name
        subprocess.run([linker, '-flavor', 'gnu', '-static', '-s', '--build-id=none',
                        '-o', binary, out / 'crt1.o', out / 'crti.o', obj,
                        out / 'libc.a', out / 'libgcc.a', out / 'crtn.o'], check=True)
        result = binary.read_bytes()
        print(name, sha256(result).hexdigest())
        yield REF.Entry('usr/local/bin/' + name, stat.S_IFREG | 0o755, result)


def archive(path, headers, packages, clang, *, capacity=False, shared=False, arch='aarch64',
            include_dir=None, storage=False, ethernet=False):
    digest = BUILD['ARCHIVES'][arch][1]
    loader_path = f'/lib/ld-musl-{arch}.so.1'
    if arch == 'x86_64' and include_dir is None:
        raise ValueError('x86-64 capacity tests require x86-64 musl headers')
    data = BUILD['FIXTURE']['_verified_archive'](path, digest)
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as source, tempfile.TemporaryDirectory() as work:
        loader = source.extractfile('.' + loader_path).read()
        probe = BUILD['compile_probe'](Path(work), arch, loader_path, loader, headers, clang,
                                       include_dir=include_dir)
        items = entries(source, probe, packages, arch=arch, ethernet=ethernet)
        if storage or ethernet:
            check(arch == 'aarch64', 'physical device tests require Xavier')
            items.extend(board_probes(Path(work) / 'board', headers, clang, ethernet))
        if ethernet:
            items.append(REF.Entry('usr/local/sbin/keruba-resolver', stat.S_IFREG | 0o755,
                                   (ROOT / 'compat/xavier/resolver.sh').read_bytes()))
            if not any(item.name == 'etc/resolv.conf' for item in items):
                items.append(REF.Entry('etc/resolv.conf', stat.S_IFLNK | 0o777, b'/etc/keruba-resolv.conf'))
        tools = [('ram-check', 0), ('inode-check', 1)] if capacity else []
        if shared:
            tools.append(('shared-check', 0))
        for tool, tls in tools:
            out = Path(work) / tool
            out.mkdir()
            data = BUILD['compile_probe'](out, arch, loader_path, loader, headers, clang,
                                          program=SOURCE / 'ram' / (tool + '.c'), expected_tls=tls,
                                          include_dir=include_dir)
            items.append(REF.Entry('usr/local/bin/' + tool, stat.S_IFREG | 0o755, data))
        if arch == 'x86_64':
            build = runpy.run_path(str(ROOT / 'compat/x86_64/smoke/build.py'))['build']
            low = build(Path(work) / 'map32', ('map32',), clang)['map32'].read_bytes()
            items.append(REF.Entry('usr/local/bin/map32', stat.S_IFREG | 0o755, low))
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


def capacity_commands(mib, files):
    check(1 <= files <= 9_999_999 and 1 <= mib <= 65535, 'invalid capacity test size')
    return [f'ram-check {mib}'.encode(), f'inode-check {files} /tmp --large'.encode()]


def check_capacity(lines, mib, files, *, managed=None):
    """Validate two complete passes, including every accounting event."""
    per_round = 256 * mib
    size = f'mib={mib} page_size=4096 pages={per_round}'.encode()
    check(len(lines) == 12 and lines[0] == b'RAM BEGIN ' + size and lines[10] == b'RAM PASS ' + size,
          'incomplete RAM check')
    counts = []
    for i, (which, phase) in enumerate([(0, 'baseline'), (1, 'resident'), (1, 'unmapped'),
                                         (2, 'resident'), (2, 'unmapped')]):
        prefix = f'RAM SYSINFO round={which} phase={phase} '.encode()
        match = re.fullmatch(prefix + rb'totalram=(\d+) freeram=(\d+) mem_unit=(\d+)', lines[1 + 2*i])
        check(match, 'missing RAM accounting event')
        total, free, unit = map(int, match.groups())
        check(0 < unit and 0 < free <= total, 'invalid RAM accounting')
        counts.append((total * unit, free * unit))
    check(len({row[0] for row in counts}) == 1, 'RAM total changed')
    if managed is not None:
        check(counts[0][0] == managed, 'sysinfo and allocator disagree')
    for which in (1, 2):
        start = 2 + 4 * (which - 1)
        suffix = f' round={which} pages={per_round}'.encode()
        check(lines[start] == b'RAM ZERO_WRITE' + suffix and lines[start+2] == b'RAM VERIFY_UNMAP' + suffix,
              'missing write or readback')
        if managed is not None:
            check(counts[which*2][1] == counts[0][1], 'unmap did not restore free RAM')
            check(counts[0][1] - counts[which*2-1][1] >= mib << 20, 'missing resident pages')
    prompt = capacity_commands(mib, files)[1]
    check(lines[11] in (PROMPT + prompt, PROMPT + b'\x1b[6n' + prompt), 'inode test did not start')
    return dict(mapping_mib=mib, pages_per_pass=per_round, total_bytes=counts[0][0],
                free_bytes=[free for _, free in counts], files=files)


def inode_results(count):
    suffix = f'files={count} over65535={int(count > 65535)}'
    return [s.encode() for s in (
        f'INODE-CHECK START files={count}',
        'INODE-CHECK VERIFIED phase=initial ' + suffix,
        f'INODE-CHECK REUSED files={(count+1)//2} unlinked-open=ok',
        'INODE-CHECK VERIFIED phase=replacement ' + suffix,
        'INODE-CHECK LARGE bytes=17825792',
        'INODE-CHECK SPARSE offset=8589934592',
        f'INODE-CHECK PASS files={count}',
    )]


def guest_start(lines, arch, memory, archive_bytes):
    """Validate the ordinary virt or q35 boot up to the first user command."""
    expected = memory
    if arch == 'x86_64':
        check(len(lines) == 9 and re.fullmatch(rb'Keruba x86_64 / PVH 0x[0-9a-f]+', lines[0]),
              'expected q35 boot')
        pvh = re.fullmatch(rb'Keruba PVH RAM total_bytes=(\d+) usable_bytes=(\d+) '
                           rb'reserved_bytes=(\d+) banks=(\d+)', lines[1])
        module = re.fullmatch(rb'Keruba PVH initrd physical (0x[0-9a-f]+)\.\.(0x[0-9a-f]+)', lines[2])
        check(module and int(module[2], 0) - int(module[1], 0) == archive_bytes and
              int(module[1], 0) >= 512 << 20, 'PVH initrd placement')
        # The q35 E820 excludes a low firmware hole and ACPI tables.
        check(pvh and memory - (2 << 20) < int(pvh[1]) < memory and
              int(pvh[1]) == int(pvh[2]) + int(pvh[3]), 'PVH RAM inventory')
        expected = int(pvh[1])
        lines = lines[3:]
        user = b'CPL3'
    else:
        check(len(lines) == 7 and re.fullmatch(rb'Keruba arm64 / FDT 0x[0-9a-f]+', lines[0]),
              'expected virt boot')
        lines = lines[1:]
        user = b'EL0'
    ram = check_ram(lines[0], expected)
    if arch == 'x86_64':
        check(int(pvh[3]) == ram['reserved'] and 1 <= int(pvh[4]) <= 64, 'PVH reservation')
    if memory >= 4 << 30:
        check(ram['first'] >= 1 << 32, 'did not exercise high physical memory')
    archive = re.fullmatch(rb'Keruba initrd (0x[0-9a-f]+)\.\.(0x[0-9a-f]+), (\d+) frames', lines[1])
    check(archive and int(archive[2], 0) - int(archive[1], 0) == archive_bytes and
          int(archive[3]) * 4096 == ram['managed'], 'archive or frame count')
    audit = re.fullmatch(rb'Keruba MMU A=(\d+) B=(\d+) reissued=(\d+) stale=denied zero=4096', lines[2])
    check(audit and audit[1] == audit[3] and audit[1] != audit[2]
          and max(map(int, audit.groups())) < int(archive[3]), 'memory audit')
    check(re.fullmatch(rb'Keruba ' + user + rb' /init entry=0x[0-9a-f]+ sp=0x[0-9a-f]+', lines[3])
          and lines[4:] == [b'Keruba SMP online=4', b''], 'wrong user entry or CPU count')
    return ram


def linux_output(raw, arch):
    # These asynchronous notices may interrupt the prompt itself.
    notices = [rb'random: crng init done']
    if arch == 'x86_64':
        notices.extend([rb'tsc: Refined TSC clocksource calibration: \d+\.\d+ MHz',
                        rb'clocksource: tsc: mask: 0x[0-9a-f]+ max_cycles: 0x[0-9a-f]+, max_idle_ns: \d+ ns',
                        rb'clocksource: Switched to clocksource tsc'])
    return re.sub(rb'\[ *\d+\.\d+\] (?:' + b'|'.join(notices) + rb')\r\n', b'', raw)


def observe(raw, *, linux=False, physical=False, ram_bytes=None, capacity=None,
            guest=None, archive_bytes=None, shared=None, map32=False, repeats=()):
    """Validate a complete boot, including shutdown and any extra physical workloads."""
    return _observe(raw, linux, physical, ram_bytes, capacity, guest, archive_bytes, shared,
                    map32, repeats, through_start=False)


def first_capacity_prefix(raw, ram_bytes, capacity):
    """Check the first physical memory run only through the inode probe's START marker."""
    return _observe(raw, False, True, ram_bytes, capacity, None, None, None, False, (),
                    through_start=True)


def _observe(raw, linux, physical, ram_bytes, capacity, guest, archive_bytes, shared, map32,
             repeats, *, through_start):
    """Compare every case, command, status and result. Allow only known terminal queries."""
    check(not repeats or (physical and capacity and shared), 'extra workloads require a full board run')
    check(not (linux and physical), 'Linux is a separate QEMU control')
    check(guest in (None, 'x86_64', 'aarch64') and not (guest and physical), 'unknown guest')
    arch = guest or 'aarch64'
    check(not map32 or arch == 'x86_64', 'wrong architecture for map32')
    if linux:
        raw = linux_output(raw, arch)
    lines = raw.replace(b'\r\n', b'\n').split(b'\n') if guest else raw.split(b'\r\n')
    check(lines[-1] == b'', 'incomplete serial output')
    check(not any(w in raw for w in (b'Kernel panic', b'BUG:', b'Oops:', b'panicked at',
                                      b'Keruba boot refused')), 'kernel error')
    begin = f'MUSL-THREADS ready {arch} {CASES}'.encode()
    check(lines.count(begin) == 1, 'missing or repeated pthread run')
    index = lines.index(begin)
    check(not any(x.startswith(b'MUSL-') for x in lines[:index]), 'unexpected early output')
    summary = {}
    if linux:
        check(b'Linux version 6.12.121 ' in raw and b'Total of 4 processors activated' in raw
              and b'Run /init as init process' in raw, 'wrong Linux control')
    elif guest:
        summary['ram'] = guest_start(lines[:index], arch, ram_bytes, archive_bytes)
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
    expected = [begin]
    for case in THREADS['CASES']:
        expected.extend([f'MUSL-THREADS start {case}'.encode(), *THREADS['probe_markers'](case), b'',
                         f'MUSL-THREADS end {case} 0'.encode()])
    expected.extend([b'MUSL-THREADS done', b'', f'Alpine Linux 3.25.1 / {arch}'.encode()])
    check(data[:len(expected)] == expected, 'different native thread results or release')
    summary['pthread_cases'] = list(THREADS['CASES'].keys())
    console = data[len(expected):]
    check(len(console) > 2, 'incomplete profile')
    uname = console[0]
    if linux:
        check(re.fullmatch(rb'Linux \(none\) 6\.12\.121 #1 SMP [ -~]+ ' + arch.encode() + b' Linux', uname), 'Linux uname')
    else:
        check(uname == f'Linux keruba 6.12.121-keruba Keruba Linux personality {arch} Linux'.encode(), 'Keruba uname')
    check(console[1] == b'Type exit to shut down.', 'missing Alpine profile')
    warning = (b'ERROR: You tried to add a non-repository package to system, but it would be lost on next reboot. '
               b'Enable package caching (apk cache --help) or use --force-non-repository if you know what you are doing.')
    results = [
        [uname], [b'3.25.1'], [b'4'], [b'uid=0(root) gid=0(root)'], [b'Four sums correct'],
        [b'1021994 tmpfs', b'9fa0 proc'], [warning, b'status=99'],
        [b'(1/4) Installing ed (1.22.6-r0)', b'(2/4) Installing oniguruma (6.9.10-r0)',
         b'(3/4) Installing jq (1.8.2-r0)', b'(4/4) Installing tree (2.3.2-r0)',
         b'Executing busybox-1.38.0-r9.trigger', b'OK: 9257 KiB in 20 packages' if arch == 'x86_64' else b'OK: 9557 KiB in 20 packages'],
        [b'42'], [b'/opt', b'`-- apks', b'', b'2 directories, 0 files'], [],
    ]
    pos = 2
    for command, result in zip(COMMANDS, results, strict=True):
        if command == b'exit':
            for number, (settings, shared_mib) in enumerate([(capacity, shared), *repeats]):
                results_for_run = summary if not number else {}
                if settings:
                    first, _ = capacity_commands(*settings)
                    check(pos < len(console) and console[pos] in (PROMPT + first, PROMPT + b'\x1b[6n' + first),
                          'missing capacity check')
                    pos += 1
                    info = check_capacity(console[pos:pos+12], *settings,
                                          managed=summary.get('ram', {}).get('managed'))
                    pos += 12
                    expected = inode_results(settings[1])
                    if through_start:
                        check(console[pos:] == [expected[0], b''], 'expected only the inode start marker')
                        summary['inode_check_started'] = info.pop('files')
                        summary['memory_check'] = info
                        return summary
                    check(console[pos:pos + len(expected)] == expected, 'inode or file readback')
                    results_for_run['capacity'] = info
                    pos += len(expected)
                if shared_mib is not None:
                    cmd = f'shared-check {shared_mib}'.encode()
                    check(pos < len(console) and console[pos] in (PROMPT + cmd, PROMPT + b'\x1b[6n' + cmd),
                          'missing shared-memory test')
                    block = console[pos+1:pos+9]
                    counters = observe_shared(b'\n'.join(block), shared_mib, linux=linux)
                    if 'ram' in summary:
                        check(counters['baseline']['total'] == summary['ram']['managed'],
                              'shared sysinfo and allocator disagree')
                    results_for_run['shared'] = counters
                    pos += 9
                if number:
                    summary.setdefault('repeats', []).append(results_for_run)
        if command == b'exit' and map32:
            check(pos + 1 < len(console) and console[pos] in (PROMPT + b'map32', PROMPT + b'\x1b[6nmap32')
                  and console[pos+1] == b'map32-ok', 'low-address mapping')
            summary['map32'] = True
            pos += 2
        check(pos < len(console) and console[pos] in (PROMPT + command, PROMPT + b'\x1b[6n' + command),
              f'wrong command or prompt: {command!r}')
        pos += 1
        check(console[pos:pos + len(result)] == result, f'wrong output for {command!r}')
        pos += len(result)
    summary['console_commands'] = len(COMMANDS) + (2 if capacity else 0) + (shared is not None) + map32
    summary['console_commands'] += sum(2 * bool(c) + (s is not None) for c, s in repeats)
    tail = console[pos:-1]
    if linux:
        if arch == 'x86_64' and tail and re.fullmatch(
                rb'\[ *\d+\.\d+\] ACPI: PM: Preparing to enter system sleep state S5', tail[0]):
            tail = tail[1:]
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


def smoke(qemu, folder, linux, cpus=4, *, ram_mib=None, capacity=None, shared=None, ethernet=False):
    qemu = SMOKE.executable(qemu)
    initrd = folder / 'alpine.cpio'
    args = f'{ARGS} keruba.cpus={cpus} {THREAD_ARGS}'
    if linux:
        REF.require_digest(linux, REF.LINUX_IMAGE_SHA)
        command = REF.qemu_command(qemu, linux.resolve(), initrd, cpus=cpus)
        command[-1] += ' ' + THREAD_ARGS
        if ram_mib:
            command[command.index('-m')+1] = f'{ram_mib}M'
        tag = f'linux-{cpus}'
    else:
        tag = f'virt-{cpus}-alpine'
        command = rehearsal(qemu, folder, cpus, initrd, tag, args, memory_mib=ram_mib or 2048,
                            ethernet=ethernet)
    output = folder / tag
    output.mkdir(exist_ok=True)
    (output / 'record.json').unlink(missing_ok=True)
    commands = list(COMMANDS)
    if capacity:
        commands[-1:-1] = capacity_commands(*capacity)
    if shared is not None:
        commands.insert(-1, f'shared-check {shared}'.encode())
    drive = [(PROMPT, c + b'\n') for c in commands]
    raw, err, rc = SMOKE.boot(command, 3600 if capacity else 120, output, drive)
    check(not err and rc == 0, f'{tag} failed, see {output}')
    observed = observe(raw, linux=linux is not None, ram_bytes=ram_mib and ram_mib << 20,
                       capacity=capacity, shared=shared)
    record = {'command': [str(a) for a in command], 'serial': sha256(raw).hexdigest(),
              'kernel': REF.digest(linux if linux else folder / 'Image'), 'archive': REF.digest(initrd),
              'observed': observed}
    (output / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(f'{tag} passed all six musl tests, four sums, tmpfs and apk checks, jq and tree')
    if shared is not None:
        print(f'{tag} verified {shared} MiB through fork, mprotect, shared futex and reuse')
    if capacity:
        print(f'{tag} verified {capacity[0]} MiB twice, {capacity[1]} files, unlink/reuse and sparse I/O')


def observe_shared(raw, mib, *, linux):
    check(not any(word in raw for word in (b'SHARED FAIL', b'Kernel panic', b'panicked at',
                                           b'Keruba boot refused', b'Oops:')), 'shared guest error')
    suffix = f'mib={mib} pages={mib * 256}'.encode()
    lines = [line for line in raw.splitlines() if line.startswith(b'SHARED ')]
    check(len(lines) == 8 and lines[0] == b'SHARED BEGIN ' + suffix and
          lines[4] == b'SHARED FORK bidirectional=ok mprotect=ok futex=ok' and
          lines[-1] == b'SHARED PASS ' + suffix, 'incomplete shared-memory check')
    counters = {}
    for index, phase in [(1, 'baseline'), (2, 'mapped'), (3, 'forked'), (5, 'unmapped'), (6, 'reused')]:
        prefix = f'SHARED SYSINFO phase={phase} '.encode()
        match = re.fullmatch(prefix + rb'totalram=(\d+) freeram=(\d+) mem_unit=(\d+)', lines[index])
        check(match, 'missing shared-memory accounting')
        total, free, unit = map(int, match.groups())
        check(0 < free <= total and unit > 0, 'invalid shared-memory accounting')
        counters[phase] = dict(total=total * unit, free=free * unit)
    check(len({n['total'] for n in counters.values()}) == 1, 'RAM total changed')
    if not linux:
        free = {phase: n['free'] for phase, n in counters.items()}
        check(free['baseline'] - free['mapped'] >= mib << 20, 'shared frames missing from sysinfo')
        # The child has private process state and three metadata pages
        # per 2 MiB region, even though it shares the data pages.
        extra = (8 << 20) + ((mib + 1) // 2 + 1) * 3 * 4096
        check(0 <= free['mapped'] - free['forked'] < extra, 'fork copied shared frames')
        check(free['baseline'] == free['unmapped'] == free['reused'], 'shared frames not returned')
    return counters


def smoke_shared(qemu, folder, linux, mib, *, ram_mib=None, ethernet=False):
    qemu = SMOKE.executable(qemu)
    initrd = folder / 'alpine.cpio'
    cpus = 2
    tag = f'{"linux" if linux else "virt"}-shared-{mib}'
    if linux:
        REF.require_digest(linux, REF.LINUX_IMAGE_SHA)
        command = REF.qemu_command(qemu, linux.resolve(), initrd, cpus=cpus)
        command[command.index('-m') + 1] = f'{ram_mib or 2048}M'
    else:
        command = rehearsal(qemu, folder, cpus, initrd, tag, f'{ARGS} keruba.cpus={cpus}',
                            memory_mib=ram_mib or 2048, ethernet=ethernet)
    output = folder / tag
    output.mkdir(exist_ok=True)
    (output / 'record.json').unlink(missing_ok=True)
    drive = [(PROMPT, f'shared-check {mib}\n'.encode()), (PROMPT, b'exit\n')]
    raw, err, rc = SMOKE.boot(command, 3600 if mib > 128 else 120, output, drive)
    check(not err and rc == 0, f'{tag} failed, see {output}')
    check((b'reboot: Power down' if linux else b'Keruba power down') in raw, 'missing guest shutdown')
    observed = observe_shared(raw, mib, linux=linux is not None)
    record = {'command': [str(a) for a in command], 'serial': sha256(raw).hexdigest(),
              'kernel': REF.digest(linux if linux else folder / 'Image'), 'archive': REF.digest(initrd),
              'mib': mib, 'sysinfo': observed}
    (output / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print(f'{tag} verified {mib} MiB through fork, mprotect, shared futex and reuse')


def smoke_program(qemu, image, program, entry):
    """Run exactly the standalone musl executable that will go to the board."""
    with tempfile.TemporaryDirectory(prefix='keruba-xavier-probe-') as name:
        folder = Path(name)
        kernel = image.read_bytes()
        header(kernel)
        (folder / 'Image').write_bytes(kernel)
        initrd = folder / 'probe.cpio'
        initrd.write_bytes(REF.pack_newc([REF.Entry('init', stat.S_IFREG | 0o755, entry.data)]))
        command = rehearsal(qemu, folder, 4, initrd, 'probe', ARGS + ' keruba.cpus=4', ethernet=True)
        raw = subprocess.check_output(command, timeout=90)
        print('Image', sha256(kernel).hexdigest(), flush=True)
        sys.stdout.buffer.write(raw)
        check_platform(raw, 4, physical=False, dynamic=True)
        lines = raw.splitlines()
        for marker in (b'Keruba init wait status 0', b'Keruba SMP outstanding_at_stop=0',
                       b'Keruba power down'):
            check(lines.count(marker) == 1, f'missing or repeated {marker!r}')
        if program == 'cpu-timing':
            for phase in (b'mode=', b'heartbeat ', b'burner '):
                check(sum(line.startswith(b'CPU-TIMING ' + phase) for line in lines) == 1,
                      f'missing CPU timing phase {phase!r}')
        else:
            check(lines.count(program.encode() + b': PASS') == 1, f'{program} test failed')


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('--archive', type=Path, default=ARCHIVE)
    cli.add_argument('--packages', type=Path)
    cli.add_argument('--headers', type=Path, default=BUILD['HEADERS'])
    cli.add_argument('--clang', default='clang')
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--smoke', action='store_true')
    cli.add_argument('--linux', type=Path)
    cli.add_argument('--probe-image', type=Path, metavar='IMAGE',
                     help='also run the standalone test on an existing Ethernet Image in QEMU')
    standalone = cli.add_mutually_exclusive_group()
    standalone.add_argument('--mmap-file', type=Path, metavar='OUTPUT',
                            help='build the file mapping test for a mounted filesystem')
    standalone.add_argument('--exec-disk', type=Path, metavar='OUTPUT',
                            help='build the large executable test for a mounted filesystem')
    standalone.add_argument('--mmap-placement', type=Path, metavar='OUTPUT',
                            help='build the standalone mmap placement and timing test')
    standalone.add_argument('--cpu-timing', type=Path, metavar='OUTPUT',
                            help='build the standalone CPU and scheduling latency test')
    standalone.add_argument('--stream-copy', type=Path, metavar='OUTPUT',
                            help='build the standalone pipe and local socket transfer test')
    standalone.add_argument('--ssh-launcher', type=Path, metavar='OUTPUT',
                            help='build only the one-session SSH launcher for the test peer')
    cli.add_argument('--ethernet', action='store_true',
                     help='also drive Xavier EQOS and request an IPv4 lease (includes --storage)')
    cli.add_argument('--storage', action='store_true',
                     help='take over Xavier eMMC and PCIe C0 for read-only block access')
    cli.add_argument('--ram-mib', type=int, help='use the dynamic RAM profile and this much memory in QEMU')
    cli.add_argument('--capacity', type=int, nargs=2, metavar=('MIB', 'FILES'),
                     help='also verify a large private mapping twice and a directory of FILES entries')
    cli.add_argument('--shared', type=int, metavar='MIB',
                     help='also check anonymous MAP_SHARED, fork and futex wake (at least 3 MiB)')
    args = cli.parse_args()
    programs = {'ssh-once': args.ssh_launcher, 'stream-copy': args.stream_copy,
                'cpu-timing': args.cpu_timing, 'mmap-placement': args.mmap_placement,
                'mmap-file': args.mmap_file, 'exec-disk': args.exec_disk}
    selected = [(name, dest) for name, dest in programs.items() if dest is not None]
    if args.probe_image and (not selected or args.ssh_launcher or args.mmap_file or args.exec_disk):
        cli.error('--probe-image needs --stream-copy, --cpu-timing or --mmap-placement')
    if selected:
        (program, output), = selected
        if any([args.smoke, args.linux, args.ethernet, args.storage, args.ram_mib,
                args.capacity, args.shared, args.packages]):
            cli.error('standalone tests are a separate build')
        with tempfile.TemporaryDirectory(prefix='keruba-' + program + '-') as temp:
            entry, = board_probes(Path(temp), args.headers, args.clang, standalone=program)
        with output.open('xb') as out:
            out.write(entry.data)
        if args.probe_image:
            smoke_program(args.qemu, args.probe_image, program, entry)
        return
    if args.ethernet:
        args.storage = True
    if args.storage and args.ram_mib is None:
        args.ram_mib = 2048
    if args.shared is not None and not 3 <= args.shared < min(65536, args.ram_mib or 2048):
        cli.error('--shared requires at least 3 MiB and room in guest RAM')
    if args.capacity:
        if not args.ram_mib or args.capacity[0] >= args.ram_mib:
            cli.error('--capacity requires --ram-mib with room for the workload')
        capacity_commands(*args.capacity)
    packages = args.packages or args.archive.parent / 'packages'
    if args.ram_mib is not None and not 2048 <= args.ram_mib <= 32768:
        cli.error('--ram-mib must be between 2048 and 32768')
    initrd = archive(args.archive, args.headers, packages, args.clang, capacity=bool(args.capacity),
                     shared=args.shared is not None, storage=args.storage, ethernet=args.ethernet)
    if args.ethernet:
        name, profile = 'ethernet-alpine', 'xavier-ethernet'
    elif args.storage:
        name, profile = 'storage-alpine', 'xavier-storage'
    elif args.shared is not None and not args.capacity:
        name, profile = 'shared', 'xavier,dynamic-ram'
    elif args.ram_mib:
        name, profile = 'ram', 'xavier,dynamic-ram'
    else:
        name, profile = 'alpine', 'xavier,large-initrd'
    features = profile + ',paired'
    folder = build_images(OUT / name, features, {'alpine.cpio': initrd})
    if args.shared is not None and not args.capacity:
        if args.smoke:
            smoke_shared(args.qemu, folder, None, args.shared, ram_mib=args.ram_mib,
                         ethernet=args.ethernet)
        if args.linux:
            smoke_shared(args.qemu, folder, args.linux, args.shared, ram_mib=args.ram_mib)
        return
    if args.smoke:
        smoke(args.qemu, folder, None, ram_mib=args.ram_mib, capacity=args.capacity,
              shared=args.shared, ethernet=args.ethernet)
    if args.linux:
        smoke(args.qemu, folder, args.linux, ram_mib=args.ram_mib, capacity=args.capacity, shared=args.shared)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, KeyError, tarfile.TarError, subprocess.SubprocessError,
            REF.RunError, SMOKE.SmokeError, BUILD['SMOKE']['SmokeError']) as error:
        sys.exit(f'Xavier Alpine: {error}')
