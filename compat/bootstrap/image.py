#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Prepare a source-free, disposable x86-64 Linux developer root for Keruba."""

import argparse
import ipaddress
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tempfile

from fixture import (HERE, PIN, RUST_VERSION, cache_options, digest, install_registry, install_verus,
                     make_disk, publish)


HOST = 'x86_64-unknown-linux-gnu'
TARGET = 'x86_64-unknown-none'


def output(*args):
    return subprocess.check_output(args, text=True, env={**os.environ, 'LC_ALL': 'C'})


def installed(staging, args):
    def put(src, name):
        dst = staging / name.lstrip('/')
        dst.parent.mkdir(parents=True, exist_ok=True)
        if dst.exists():
            if digest(Path(src)) != digest(dst):
                raise ValueError(f'different inputs for {name}')
            return
        shutil.copyfile(src, dst)
        dst.chmod(0o755 if os.access(src, os.X_OK) else 0o644)

    def text(name, data):
        dst = staging / name.lstrip('/')
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.write_text(data)
        dst.chmod(0o644)

    def symlink(name, target):
        dst = staging / name.lstrip('/')
        dst.parent.mkdir(parents=True, exist_ok=True)
        dst.symlink_to(target)

    def program(src, name):
        # Run only on trusted tools from the build host.
        put(src, name)
        for line in output('ldd', src).splitlines():
            if 'not found' in line:
                raise ValueError(line)
            match = re.search(r'(/[^ ]+) \(0x', line)
            if match:
                path = Path(match[1])
                if not path.resolve().is_relative_to(args.rust):
                    put(path, str(path))

    def tree(src, name, ignore=()):
        dst = staging / name.lstrip('/')
        shutil.copytree(src, dst, ignore=shutil.ignore_patterns('__pycache__', '*.pyc', *ignore),
                        symlinks=True)

    def link_programs(directory, names, target):
        for name in names:
            symlink(f'{directory}/{name}', target)

    for name in ('dev', 'proc', 'sys', 'work', 'run', 'tmp', 'root', 'etc', 'usr/bin', 'opt', 'sbin'):
        (staging / name).mkdir(parents=True, exist_ok=True)
    (staging / 'tmp').chmod(0o1777)
    put(args.busybox, 'bin/busybox')
    symlink('sbin/init', '/bin/busybox')
    link_programs('bin', ('sh', 'sync', 'ls', 'pwd', 'cat', 'mkdir', 'rm', 'mv', 'cp', 'date',
                          'sleep', 'echo', 'true', 'false', 'ln', 'touch', 'chmod', 'grep', 'sed', 'tee',
                          'mount', 'umount', 'uname', 'ps', 'kill', 'dmesg', 'df', 'du'), 'busybox')
    link_programs('usr/bin', ('env', 'basename', 'dirname', 'awk', 'head', 'tail', 'sort', 'tr',
                              'sha256sum', 'readlink', 'find', 'mktemp', 'wc', 'cut', 'stat', 'xargs'),
                  '/bin/busybox')
    program('/bin/bash', 'bin/bash')
    program('/usr/bin/git', 'usr/bin/git')
    symlink('usr/lib/git-core/git', '/usr/bin/git')
    program('/usr/lib/git-core/git-remote-http', 'usr/lib/git-core/git-remote-http')
    symlink('usr/lib/git-core/git-remote-https', 'git-remote-http')
    tree('/usr/share/git-core/templates', 'usr/share/git-core/templates')
    put(args.certs, 'etc/ssl/certs/ca-certificates.crt')
    # Python is used by the network build script to normalize the registry path.
    py = Path('/usr/bin/python3').resolve()
    program(py, 'usr/bin/python3')
    tree(Path('/usr/lib') / py.name, 'usr/lib/' + py.name, ('test', 'tests'))
    program('/usr/bin/x86_64-linux-gnu-ld.bfd', 'usr/bin/ld')
    gcc = args.gcc.resolve()
    version = output(gcc, '-dumpversion').strip()
    gccdir = Path(output(gcc, '-print-libgcc-file-name').strip()).resolve().parent
    if not version.isnumeric() or gccdir.name != version:
        raise ValueError('expected a versioned x86-64 GCC driver')
    program(gcc, 'usr/bin/gcc')
    symlink('usr/bin/cc', 'gcc')
    target = f'usr/lib/gcc/x86_64-linux-gnu/{version}'
    for name in ('libgcc.a', 'libgcc_eh.a', 'libgcc_s.so', 'crtbegin.o', 'crtbeginS.o',
                 'crtend.o', 'crtendS.o'):
        put(gccdir / name, target + '/' + name)
    for name in ('collect2', 'lto-wrapper', 'liblto_plugin.so'):
        if (gccdir / name).exists():
            program(gccdir / name, target + '/' + name)
    # Debian ships the GCC helpers in a separate libexec directory.
    for name in ('collect2', 'lto-wrapper', 'liblto_plugin.so'):
        resolved = Path(output(gcc, '-print-prog-name=' + name).strip()
                        if name != 'liblto_plugin.so' else output(gcc, '-print-file-name=' + name).strip())
        if resolved.is_file():
            program(resolved, f'usr/libexec/gcc/x86_64-linux-gnu/{version}/{name}')
    lib = Path('/usr/lib/x86_64-linux-gnu')
    for name in ('crt1.o', 'Scrt1.o', 'crti.o', 'crtn.o', 'libc.so', 'libc_nonshared.a',
                 'libm.so', 'libmvec.so.1', 'libgcc_s.so.1', 'libdl.a', 'libpthread.a',
                 'libutil.a', 'librt.a', 'libc.so.6', 'libm.so.6', 'ld-linux-x86-64.so.2'):
        put(lib / name, str(lib / name))
    for name in ('libc.so.6', 'libm.so.6', 'libmvec.so.1', 'libgcc_s.so.1', 'ld-linux-x86-64.so.2'):
        put(lib / name, 'lib/x86_64-linux-gnu/' + name)
    for name in ('rustc', 'cargo', 'rustdoc'):
        program(args.rust / 'bin' / name, 'opt/rust/bin/' + name)
    for src in sorted((args.rust / 'lib').glob('*.so*')):
        put(src, 'opt/rust/lib/' + src.name)
    for triple in (HOST, TARGET):
        tree(args.rust / 'lib/rustlib' / triple, 'opt/rust/lib/rustlib/' + triple)
    if args.verus_zip:
        install_verus(staging, args.verus_zip, 'x86-linux')
        put(lib / 'libstdc++.so.6', 'lib/x86_64-linux-gnu/libstdc++.so.6')
    install_registry(staging, args.registry, args.lock)
    text('etc/passwd', 'root:x:0:0:root:/root:/bin/bash\n')
    text('etc/group', 'root:x:0:\n')
    text('etc/nsswitch.conf', 'passwd: files\ngroup: files\nhosts: files dns\n')
    text('etc/resolv.conf', 'nameserver 10.0.2.3\n')
    ip = None
    if not args.cold:
        address = ipaddress.IPv4Address(socket.gethostbyname('github.com'))
        if not address.is_global:
            raise ValueError('expected a public GitHub address')
        ip = str(address)
    text('etc/hosts', '127.0.0.1 localhost\n' + (f'{ip} github.com\n' if ip else ''))
    text('etc/inittab', """::sysinit:/bin/busybox mount -n -t proc proc /proc
ttyS0::wait:/bin/busybox sh /opt/console.sh
::wait:/bin/busybox sync
::wait:/bin/busybox mount -n -t ext4 -o remount,ro /dev/vda /
::once:/bin/busybox poweroff -f
""")
    put(HERE / 'console.sh', 'opt/console.sh')
    put(HERE / 'build.sh', 'opt/build.sh')
    return ip


def build(args):
    dest = args.image.absolute()
    if dest.exists() or dest.is_symlink():
        raise FileExistsError(dest)
    with tempfile.TemporaryDirectory(dir=dest.parent) as temp:
        root = Path(temp) / 'root'
        root.mkdir()
        ip = installed(root, args)
        image = Path(temp) / 'build.img'
        make_disk(root, image)
        files = {str(f.relative_to(root)): digest(f) for f in sorted(root.rglob('*'))
                 if not f.is_symlink() and f.is_file()}
        links = {str(f.relative_to(root)): os.readlink(f) for f in sorted(root.rglob('*'))
                 if f.is_symlink()}
        manifest = dict(image=digest(image), github=ip, cold=args.cold, files=files, symlinks=links,
                        lock=digest(args.lock), verus=digest(args.verus_zip) if args.verus_zip else None,
                        verus_lock=digest(PIN) if args.verus_zip else None)
        publish(image, dest, manifest)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path)
    parser.add_argument('--rust', type=Path, required=True, help='trusted Linux Rust toolchain prefix')
    cache_options(parser)
    parser.add_argument('--lock', type=Path, default=HERE.parents[1] / 'kernel/linux-net/Cargo.lock')
    parser.add_argument('--gcc', type=Path, default=Path('/usr/bin/gcc'))
    parser.add_argument('--busybox', type=Path, required=True)
    parser.add_argument('--verus-zip', type=Path, help='pinned x86-linux verifier ZIP')
    parser.add_argument('--certs', type=Path, default=Path('/etc/ssl/certs/ca-certificates.crt'))
    opts = parser.parse_args()
    opts.rust = opts.rust.resolve(strict=True)
    if not output(opts.rust / 'bin/rustc', '-V').startswith(f'rustc {RUST_VERSION} '):
        parser.error('the guest requires the pinned Linux Rust 1.100.1 toolchain')
    build(opts)
