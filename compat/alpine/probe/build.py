#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Cross-link native PIE probes against the pinned Alpine musl loader.

build(out, archive) returns guest-relative paths and executable file bytes. All
intermediate files are confined to out. No download or host mounts are used.
"""
import argparse
import hashlib
import io
from pathlib import Path
import runpy
import shutil
import subprocess
import tarfile

ROOT = Path(__file__).resolve().parents[3]
HERE = Path(__file__).resolve().parent
FIXTURE = runpy.run_path(str(ROOT / 'compat/alpine/fixture.py'))


def build(out: Path, archive: Path, *, arch='aarch64', archive_sha=FIXTURE['SHA256'],
          clang='clang') -> dict[str, bytes]:
    out = Path(out)
    out.mkdir(parents=True, exist_ok=False)
    if arch not in ('aarch64', 'x86_64'):
        raise ValueError('unsupported Alpine probe architecture')
    loader_path = f'/lib/ld-musl-{arch}.so.1'
    data = Path(archive).expanduser().read_bytes()
    if hashlib.sha256(data).hexdigest() != archive_sha:
        raise ValueError('Alpine archive SHA-256 mismatch')
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as tar:
        loader = tar.getmember('.' + loader_path)
        if not loader.isfile():
            raise ValueError('musl loader is not a regular file')
        (out / 'musl.so').write_bytes(tar.extractfile(loader).read())
    clang = shutil.which(clang)
    if not clang:
        raise RuntimeError('clang is required')
    linker = shutil.which('ld.lld')
    if linker:
        link = [linker]
    else:
        smoke = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))
        link = [smoke['linker_for'](smoke['executable']('rustc')), '-flavor', 'gnu']
    common = [f'--target={arch}-linux-gnu', '-O2', '-ffreestanding',
              '-fno-builtin', '-fno-stack-protector', '-fno-unwind-tables',
              '-fno-asynchronous-unwind-tables', '-Wall', '-Wextra', '-Werror']
    if arch == 'aarch64':
        common.insert(1, '-march=armv8-a')
    else:
        link += ['-m', 'elf_x86_64']
    def run(command):
        subprocess.run([str(x) for x in command], check=True)
    for name in ('probe.c', 'library.c', 'plugin.c', 'start.S'):
        run([clang, *common, '-fPIC', '-c', HERE / name, '-o', out / (name + '.o')])
    lib = out / 'libkeruba-probe.so'
    plugin = out / 'libkeruba-plugin.so'
    exe = out / 'keruba-probe'
    flags = ['--build-id=none', '-z', 'noexecstack', '-z', 'max-page-size=4096']
    run([*link, *flags, '-shared', '-soname', 'libkeruba-probe.so',
         out / 'library.c.o', out / 'musl.so', '-o', lib])
    run([*link, *flags, '-shared', '-soname', 'libkeruba-plugin.so',
         out / 'plugin.c.o', out / 'musl.so', '-o', plugin])
    run([*link, *flags, '-pie', '--dynamic-linker', loader_path,
         '-rpath', '/usr/local/lib', out / 'start.S.o', out / 'probe.c.o', lib,
         out / 'musl.so', '-o', exe])
    return {'usr/local/bin/keruba-probe': exe.read_bytes(),
            'usr/local/lib/libkeruba-probe.so': lib.read_bytes(),
            'usr/local/lib/libkeruba-plugin.so': plugin.read_bytes()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--archive', type=Path, default=FIXTURE['ARCHIVE'])
    args = parser.parse_args()
    for name, data in build(args.out, args.archive).items():
        print(name, hashlib.sha256(data).hexdigest())


if __name__ == '__main__':
    main()
