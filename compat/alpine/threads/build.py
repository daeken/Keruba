#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a native Alpine pthread PIE and a read-only ext4 root from cached inputs."""

import argparse
import gzip
import hashlib
import io
from pathlib import Path
import runpy
import shutil
import struct
import subprocess
import tarfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
FIXTURE = runpy.run_path(str(HERE.parent / 'fixture.py'))
X86 = runpy.run_path(str(ROOT / 'compat/x86_64/alpine/base.py'))
SMOKE = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))
HEADERS = Path.home() / 'keruba-oracle/m4-busybox/inputs/apk/musl-dev-1.2.5-r14.apk'
HEADER_PINS = ROOT / 'compat/m4/busybox-toolchain.sha256'
ARCHIVES = {
    'aarch64': (FIXTURE['ARCHIVE'], FIXTURE['SHA256']),
    'x86_64': (X86['CACHE'] / X86['ARCHIVE'], X86['SHA256']),
}
MACHINES = {'aarch64': 183, 'x86_64': 62}
PROGRAM = 'usr/local/bin/musl-thread'
GUEST = 'usr/local/bin/musl-thread-run'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unpack_headers(package, out):
    pin = next(line.split()[0] for line in HEADER_PINS.read_text().splitlines()
               if line.split()[-1] == HEADERS.name)
    data = FIXTURE['_verified_archive'](package, pin)
    # An APK has multiple gzip members for the signature, metadata and files.
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz', ignore_zeros=True) as tar:
        for member in tar:
            name = Path(member.name)
            if not member.isfile() or name.parts[:2] != ('usr', 'include'):
                continue
            relative = Path(*name.parts[2:])
            if '..' in relative.parts or not relative.parts:
                raise ValueError(f'invalid musl header path {name}')
            target = out / relative
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(tar.extractfile(member).read())
    if not (out / 'pthread.h').is_file():
        raise ValueError('musl development archive has no pthread.h')


def check_pie(data, arch, loader, *, expected_tls=1):
    header = struct.Struct('<16sHHIQQQIHHHHHH')
    segment = struct.Struct('<IIQQQQQQ')
    if len(data) < header.size:
        raise ValueError('truncated pthread PIE')
    ident, kind, machine, _, _, offset, _, _, size, stride, count, *_ = header.unpack_from(data)
    if (ident[:7] != b'\x7fELF\x02\x01\x01' or (kind, machine, size, stride) !=
            (3, MACHINES[arch], header.size, segment.size) or offset < size or count < 1
            or offset + stride * count > len(data)):
        raise ValueError(f'expected a native {arch} ET_DYN executable')
    interpreters = []
    tls = 0
    for i in range(count):
        kind, _, start, _, _, length, _, _ = segment.unpack_from(data, offset + i * stride)
        if kind == 3:
            interpreters.append(data[start:start + length])
        elif kind == 7:
            tls += 1
    if interpreters != [loader.encode() + b'\0'] or tls != expected_tls:
        raise ValueError(f'expected the pinned musl interpreter and {expected_tls} TLS segments')


def compile_probe(out, arch, loader_path, loader_data, headers, clang, *, program=HERE / 'pthread.c',
                  expected_tls=1, include_dir=None):
    compiler = SMOKE['executable'](clang)
    linker = shutil.which('ld.lld')
    link = [linker] if linker else [SMOKE['linker_for'](SMOKE['executable']('rustc')), '-flavor', 'gnu']
    common = [f'--target={arch}-linux-musl', '-O2', '-ffreestanding', '-fPIC', '-fno-builtin',
              '-fno-stack-protector', '-fno-unwind-tables', '-fno-asynchronous-unwind-tables',
              '-Wall', '-Wextra', '-Werror']
    if arch == 'aarch64':
        common.append('-march=armv8-a')
    else:
        link += ['-m', 'elf_x86_64']
    if include_dir is None:
        include = out / 'include'
        unpack_headers(headers, include)
    else:
        # Capacity probes use the native stat layout and syscall numbers.
        include = Path(include_dir).resolve(strict=True)
        if not (include / 'bits/stat.h').is_file():
            raise ValueError(f'expected musl development headers in {include}')
    loader = out / 'musl.so'
    loader.write_bytes(loader_data)
    start, source, executable = (out / name for name in ('start.o', 'pthread.o', 'musl-thread'))
    subprocess.run([compiler, *common, '-c', str(HERE.parent / 'probe/start.S'), '-o', str(start)], check=True)
    subprocess.run([compiler, *common, '-std=c17', '-nostdinc', '-isystem', str(include),
                    '-c', str(program), '-o', str(source)], check=True)
    subprocess.run([*link, '--build-id=none', '-z', 'noexecstack', '-z', 'max-page-size=4096',
                    '-pie', '--dynamic-linker', loader_path, str(start), str(source), str(loader),
                    '-o', str(executable)], check=True)
    data = executable.read_bytes()
    check_pie(data, arch, loader_path, expected_tls=expected_tls)
    return data


def build(out, arch, archive, headers, clang):
    out.mkdir(mode=0o700, parents=True)
    expected = ARCHIVES[arch][1]
    data = FIXTURE['_verified_archive'](archive, expected)
    loader_path = f'/lib/ld-musl-{arch}.so.1'
    root = out / 'root.tar.gz'
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as source:
        loader = source.getmember('.' + loader_path)
        if not loader.isfile():
            raise ValueError('musl loader is not a regular file')
        loader_data = source.extractfile(loader).read()
        executable = compile_probe(out, arch, loader_path, loader_data, headers, clang)
        programs = {'./' + PROGRAM: executable, './' + GUEST: (HERE / 'guest.sh').read_bytes()}
        members = source.getmembers()
        if set(programs).intersection(member.name for member in members):
            raise ValueError('probe path already exists in Alpine archive')
        with root.open('xb') as raw, gzip.GzipFile(filename='', mode='wb', fileobj=raw, mtime=0) as compressed, \
             tarfile.open(fileobj=compressed, mode='w') as target:
            for member in members:
                target.addfile(member, source.extractfile(member) if member.isfile() else None)
            for name, content in programs.items():
                item = tarfile.TarInfo(name)
                item.size, item.mode, item.mtime = len(content), 0o755, 1700000000
                target.addfile(item, io.BytesIO(content))
    init = (f'::sysinit:/bin/mount -t proc proc /proc\n'
            f'::wait:/bin/sh /{GUEST}\n'
            f'::once:/bin/busybox poweroff -f\n').encode()
    is_x86 = arch == 'x86_64'
    image = out / 'root.img'
    image_sha = FIXTURE['create_from_archive'](image, root, digest(root.read_bytes()), inittab=init,
                                               tools=X86['tools'] if is_x86 else FIXTURE['EXT4']['tools'],
                                               x86=is_x86, normalize_dirs=True)
    print(digest(loader_data), out / 'musl.so')
    print(digest(executable), out / 'musl-thread')
    print(image_sha, image)
    return image


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('arch', choices=ARCHIVES)
    cli.add_argument('out', type=Path)
    cli.add_argument('--archive', type=Path, help='path to the pinned Alpine minirootfs')
    cli.add_argument('--headers', type=Path, default=HEADERS)
    cli.add_argument('--clang', default='clang')
    args = cli.parse_args()
    try:
        build(args.out.expanduser().resolve(), args.arch, args.archive or ARCHIVES[args.arch][0],
              args.headers, args.clang)
    except (OSError, ValueError, RuntimeError, KeyError, tarfile.TarError, SMOKE['SmokeError'],
            subprocess.SubprocessError) as error:
        cli.exit(1, f'Alpine thread build: {error}\n')


if __name__ == '__main__':
    main()
