#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run a dynamically linked musl PID 1 on the two initramfs kernels."""

import argparse
from dataclasses import replace
import io
from pathlib import Path
import runpy
import stat
import subprocess
import tarfile


HERE = Path(__file__).resolve().parent
COMPAT = HERE.parent
PAIRED = runpy.run_path(str(COMPAT / 'blocking/check.py'))
SUITE = PAIRED['Suite'](__doc__, HERE / 'probe.c', 'keruba-shared-anon/1', b'SHARED v1 ',
                        {'requeue': 1, 'pshared': 16, 'join': 16})


def suite_for(cpus):
    return replace(SUITE, cases={'cpus': cpus, **SUITE.cases})


def init_entries(arch, program, library):
    cpio = PAIRED['arm_tools']()
    entry = cpio['Entry']
    return [
        entry('init', stat.S_IFREG | 0o755, program),
        entry('lib', stat.S_IFDIR | 0o755),
        entry(f'lib/ld-musl-{arch}.so.1', stat.S_IFREG | 0o755, library),
        entry('dev', stat.S_IFDIR | 0o755),
        entry('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1),
    ]


def components(args, out, source_file):
    """Compile one musl PID 1 and describe its initramfs inputs."""
    musl = runpy.run_path(str(COMPAT / 'alpine/threads/build.py'))
    archive, pin = musl['ARCHIVES'][args.arch]
    data = musl['FIXTURE']['_verified_archive'](args.archive or archive, pin)
    loader = f'lib/ld-musl-{args.arch}.so.1'
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as source:
        member = source.getmember('./' + loader)
        if not member.isfile():
            raise ValueError('expected a regular file for the musl interpreter')
        library = source.extractfile(member).read()
    headers = args.headers or musl['HEADERS']
    program = musl['compile_probe'](out, args.arch, '/' + loader, library, headers, args.clang,
                                    program=source_file)
    entries = init_entries(args.arch, program, library)
    digest = PAIRED['digest']
    return entries, {
        'arch': args.arch, 'profile': 'initramfs', 'archive_sha256': pin,
        'headers_sha256': digest(headers), 'loader_sha256': musl['digest'](library),
        'init_sha256': musl['digest'](program),
        'clang': PAIRED['version'](args.clang),
        'sources': {str(path.relative_to(COMPAT)): digest(path) for path in
                    (HERE / 'check.py', source_file, COMPAT / 'alpine/threads/build.py',
                     COMPAT / 'alpine/probe/start.S', COMPAT / 'run-busybox-reference.py')},
    }


def build(args):
    out = PAIRED['fresh'](args.out)
    entries, recipe = components(args, out, SUITE.source)
    image = out / 'initramfs.cpio'
    image.write_bytes(PAIRED['arm_tools']()['pack_newc'](entries))
    recipe['payload_sha256'] = PAIRED['digest'](image)
    PAIRED['write_json'](out / 'build.json', recipe)
    print(image)
    return 0


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    tasks = cli.add_subparsers(required=True)
    compiler = tasks.add_parser('build')
    compare = tasks.add_parser('run')
    for command in (compiler, compare):
        command.add_argument('--arch', choices=PAIRED['ARCHES'], required=True)
        command.add_argument('--out', type=Path, required=True, help='fresh output directory')
    compiler.add_argument('--archive', type=Path)
    compiler.add_argument('--headers', type=Path)
    compiler.add_argument('--clang', default='clang')
    compiler.set_defaults(action=build)
    compare.add_argument('--keruba', type=Path, required=True)
    compare.add_argument('--payload', type=Path, required=True)
    compare.add_argument('--linux', type=Path)
    compare.add_argument('--qemu')
    compare.add_argument('--accel', choices=('kvm', 'tcg'))
    compare.add_argument('--cpus', type=int, choices=(1, 4), required=True)
    compare.add_argument('--boots', type=int, choices=(1, 2), default=2)
    compare.add_argument('--timeout', type=float, default=120)
    compare.set_defaults(action=lambda a: PAIRED['run'](a, suite=suite_for(a.cpus)), profile='initramfs')
    args = cli.parse_args(argv)
    try:
        return args.action(args)
    except (OSError, KeyError, ValueError, RuntimeError, subprocess.SubprocessError, tarfile.TarError) as exc:
        cli.exit(2, f'shared anonymous mapping check: {exc}\n')


if __name__ == '__main__':
    raise SystemExit(main())
