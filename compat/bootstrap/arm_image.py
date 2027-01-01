#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a source-free AArch64 developer root from Ubuntu Ports and stock Rust."""

import argparse
import ipaddress
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import tempfile

from fixture import (HERE, PIN, RUST_VERSION, cache_options, digest, install_registry, install_verus,
                     make_disk, publish)


RUST_RELEASE = 'https://static.rust-lang.org/dist/2026-11-27'
HOST = 'aarch64-unknown-linux-gnu'
TARGET = 'aarch64-unknown-none-softfloat'
RUST_COMPONENTS = {
    f'rustc-{RUST_VERSION}-{HOST}': '1c195c642704e29d908f784e4df6b3fd90bc792f8ac8a1b222b1dfa36c8f9e40',
    f'cargo-{RUST_VERSION}-{HOST}': 'c1996df187de68a3b637a211424ad17988c78eed483199067333081f38989ee9',
    f'rust-std-{RUST_VERSION}-{HOST}': '0d3133492cb063e54073458f05dc59d7ec05a944f6942f47854b6aef74b6ec26',
    f'rust-std-{RUST_VERSION}-{TARGET}': 'fe4af234bffaa6b6169de26dee95bd2a9fd46d4e10379d3032d3413da3286b73',
    f'llvm-tools-{RUST_VERSION}-{HOST}': '9d5ffafd47bbdc409ec6e8ae7c8ed12f9b056da495d4af9d1d0ebd9f7e6ca9fa',
}
UBUNTU_PORTS = 'https://ports.ubuntu.com/ubuntu-ports'
UBUNTU_SUITES = ('resolute', 'resolute-updates', 'resolute-security')
PACKAGES = ('bash', 'busybox-static', 'ca-certificates', 'git', 'gcc', 'binutils',
            'python3', 'libc6', 'libc6-dev', 'libstdc++6')


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs)


def text(root, name, data):
    path = root / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(data, encoding='utf-8')


def record_fields(stanza):
    return dict(line.split(': ', 1) for line in stanza.splitlines()
                if not line.startswith(' ') and ': ' in line)


def ubuntu_packages(root, work, keyring):
    # Give APT its own configuration, package lists, cache, and empty status
    # database. Its only trust anchor is the supplied Ubuntu archive keyring.
    apt = work / 'apt'
    for name in ('empty', 'lists/partial', 'archives/partial', 'log'):
        (apt / name).mkdir(parents=True, exist_ok=True)
    for path in (apt, keyring):
        if not re.fullmatch(r'[/A-Za-z0-9_.-]+', str(path)):
            raise ValueError(f'unsupported path for APT configuration: {path}')
    text(apt, 'status', '')
    text(apt, 'sources.list', ''.join(
        f'deb [arch=arm64 signed-by={keyring}] {UBUNTU_PORTS} {suite} main universe\n'
        for suite in UBUNTU_SUITES
    ))
    text(apt, 'apt.conf', f'''APT::Architecture "arm64";
APT::Architectures {{ "arm64"; }};
Dir::Etc::main "{apt}/empty/apt.conf";
Dir::Etc::parts "{apt}/empty";
Dir::Etc::sourcelist "{apt}/sources.list";
Dir::Etc::sourceparts "{apt}/empty";
Dir::State::status "{apt}/status";
Dir::State::lists "{apt}/lists";
Dir::State::extended_states "{apt}/extended_states";
Dir::Cache::archives "{apt}/archives";
Dir::Cache::pkgcache "";
Dir::Cache::srcpkgcache "";
Dir::Log "{apt}/log";
Acquire::Languages "none";
Acquire::Retries "2";
APT::Update::Error-Mode "any";
''')
    env = dict(os.environ, APT_CONFIG=str(apt / 'apt.conf'))
    run('apt-get', 'update', env=env)
    run('apt-get', '-y', '--download-only', '--no-install-recommends',
        'install', *PACKAGES, env=env)
    selections = output('apt-get', '-s', '--no-install-recommends', 'install', *PACKAGES, env=env)
    selected = {}
    pattern = r'Inst (\S+)(?: \[[^\n]*?\])? \((\S+) [^\n]*?\[(arm64|all)\]\)(?: \[[^\n]*\])?'
    for line in selections.splitlines():
        if not line.startswith('Inst '):
            continue
        match = re.fullmatch(pattern, line)
        if not match:
            raise ValueError(f'unrecognized APT installation record: {line}')
        name, version, arch = match.groups()
        selected[(name.split(':')[0], version, arch)] = None
    if not set(PACKAGES).issubset({key[0] for key in selected}):
        raise ValueError('could not identify the resolved arm64 packages')
    for stanza in output('apt-cache', 'dumpavail', env=env).split('\n\n'):
        record = record_fields(stanza)
        identity = tuple(record.get(field) for field in ('Package', 'Version', 'Architecture'))
        if identity in selected:
            selected[identity] = record.get('SHA256')
    resolved = {}
    for deb in sorted((apt / 'archives').glob('*.deb')):
        identity = tuple(output('dpkg-deb', '--show', '--showformat',
                                '${Package}\n${Version}\n${Architecture}\n', deb).splitlines())
        if identity not in selected:
            continue
        sha = digest(deb)
        if sha != selected[identity]:
            raise ValueError(f'signed package checksum mismatch: {deb.name}')
        run('dpkg-deb', '--extract', deb, root)
        resolved[identity] = sha
    if resolved.keys() != selected.keys():
        raise ValueError(f'missing packages: {selected.keys() - resolved.keys()}')
    return [{'name': name, 'version': version, 'architecture': arch, 'sha256': sha}
            for (name, version, arch), sha in sorted(resolved.items())]


def install_rust(root, work, temporary):
    downloads = work / 'rust-downloads'
    downloads.mkdir(parents=True, exist_ok=True)
    for component, expected in RUST_COMPONENTS.items():
        archive = downloads / f'{component}.tar.xz'
        if not archive.exists():
            pending = temporary / archive.name
            run('curl', '--fail', '--silent', '--show-error', '--location', '--retry', '2',
                f'{RUST_RELEASE}/{archive.name}', '-o', pending)
            if digest(pending) != expected:
                raise ValueError(f'Rust release checksum mismatch: {archive.name}')
            shutil.move(pending, archive)
        if digest(archive) != expected:
            raise ValueError(f'Rust release checksum mismatch: {archive.name}')
        run('tar', '-xJf', archive, '-C', temporary, '--no-same-owner')
        source = temporary / component
        run('sh', source / 'install.sh', f'--prefix={root / "opt/rust"}', '--disable-ldconfig',
            cwd=source)
        shutil.rmtree(source)


def configure(root, github):
    for directory in ('dev', 'etc', 'proc', 'root', 'run', 'sys', 'tmp', 'usr/bin', 'usr/sbin', 'work'):
        (root / directory).mkdir(parents=True, exist_ok=True)
    for name in ('bin', 'sbin', 'lib'):
        path = root / name
        # The Ubuntu packages use merged /usr. Accept an existing equivalent
        # link or fold in any files originally delivered under the old path.
        if path.is_dir() and not path.is_symlink():
            shutil.copytree(path, root / 'usr' / name, dirs_exist_ok=True, symlinks=True)
            shutil.rmtree(path)
        if not path.is_symlink():
            path.symlink_to(f'usr/{name}')
        if os.readlink(path) not in (f'usr/{name}', f'/usr/{name}'):
            raise ValueError(f'unexpected merged-/usr link {path}')
    (root / 'tmp').chmod(0o1777)
    for name in ('sh', 'sync', 'ls', 'pwd', 'cat', 'mkdir', 'rm', 'mv', 'cp', 'date',
                 'sleep', 'echo', 'true', 'false', 'ln', 'touch', 'chmod', 'grep', 'sed', 'tee',
                 'mount', 'umount', 'uname', 'ps', 'kill', 'dmesg', 'df', 'du', 'env',
                 'basename', 'dirname', 'awk', 'head', 'tail', 'sort', 'tr', 'sha256sum',
                 'readlink', 'find', 'mktemp', 'wc', 'cut', 'stat', 'xargs', 'which'):
        path = root / 'usr/bin' / name
        if not (path.is_file() or path.is_symlink()):
            path.symlink_to('busybox')
    cc = root / 'usr/bin/cc'
    if not (cc.exists() or cc.is_symlink()):
        cc.symlink_to('gcc')
    (root / 'usr/sbin/init').symlink_to('/bin/busybox')
    text(root, 'etc/passwd', 'root:x:0:0:root:/root:/bin/bash\n')
    text(root, 'etc/group', 'root:x:0:\n')
    text(root, 'etc/nsswitch.conf', 'passwd: files\ngroup: files\nhosts: files dns\n')
    text(root, 'etc/resolv.conf', 'nameserver 10.0.2.3\n')
    text(root, 'etc/hosts', '127.0.0.1 localhost\n' + (f'{github} github.com\n' if github else ''))
    certificates = sorted((root / 'usr/share/ca-certificates/mozilla').glob('*.crt'))
    if not certificates:
        raise ValueError('Ubuntu Mozilla certificate bundle is missing')
    text(root, 'etc/ssl/certs/ca-certificates.crt', ''.join(p.read_text() for p in certificates))
    text(root, 'etc/inittab', '''::sysinit:/bin/busybox mount -n -t proc proc /proc
ttyAMA0::wait:/bin/busybox sh /opt/console.sh
::wait:/bin/busybox sync
::wait:/bin/busybox mount -n -t ext4 -o remount,ro /dev/vda /
::once:/bin/busybox poweroff -f
''')
    for script in ('console.sh', 'build.sh'):
        dest = root / 'opt' / script
        shutil.copyfile(HERE / script, dest)
        dest.chmod(0o755)


def validate_root(root):
    executables = ('usr/bin/busybox', 'usr/bin/bash', 'usr/bin/git', 'usr/bin/python3',
                   'usr/bin/cc', 'usr/lib/git-core/git-remote-http',
                   'usr/lib/ld-linux-aarch64.so.1', 'opt/rust/bin/rustc', 'opt/rust/bin/cargo',
                   f'opt/rust/lib/rustlib/{HOST}/bin/llvm-objcopy')
    if (root / 'opt/verus').is_dir():
        executables += ('opt/verus/rust_verify', 'opt/verus/z3')
    for name in executables:
        with (root / name).open('rb') as stream:
            header = stream.read(20)
        if header[:6] != b'\x7fELF\x02\x01' or int.from_bytes(header[18:20], 'little') != 183:
            raise ValueError(f'expected a little-endian AArch64 executable: {name}')


def build(args):
    image = args.image.absolute()
    manifest = image.with_suffix('.json')
    for path in (image, manifest):
        if path.exists() or path.is_symlink():
            raise FileExistsError(path)
    if args.cold and args.github:
        raise ValueError('a cold build must resolve GitHub in the guest')
    github = None
    if not args.cold:
        address = ipaddress.IPv4Address(args.github or socket.gethostbyname('github.com'))
        if not address.is_global:
            raise ValueError('github.com must use a public IPv4 address')
        github = str(address)
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    keyring = args.keyring.resolve(strict=True)
    with tempfile.TemporaryDirectory(dir=image.parent, prefix='.arm-image-') as dirname:
        temporary = Path(dirname)
        root = temporary / 'root'
        root.mkdir()
        packages = ubuntu_packages(root, work, keyring)
        install_rust(root, work, temporary)
        verus = (install_verus(root, args.verus_zip, 'arm64-linux', args.verus_lock)
                 if args.verus_zip else None)
        install_registry(root, args.registry, args.lock)
        configure(root, github)
        validate_root(root)
        staged = temporary / 'root.img'
        make_disk(root, staged)
        report = {'image': digest(staged), 'github': github, 'cold': args.cold, 'packages': packages,
                  'rust': RUST_COMPONENTS, 'lock': digest(args.lock), 'verus': verus,
                  'verus_lock': digest(args.verus_lock) if verus else None,
                  'ubuntu': {'suites': UBUNTU_SUITES, 'keyring': digest(keyring)},
                  'scripts': {name: digest(root / 'opt' / name) for name in ('build.sh', 'console.sh')}}
        publish(staged, image, report)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image', type=Path)
    parser.add_argument('--work', type=Path, required=True, help='APT and Rust download cache')
    cache_options(parser)
    parser.add_argument('--lock', type=Path, default=HERE.parents[1] / 'kernel/linux-net/Cargo.lock')
    parser.add_argument('--keyring', type=Path,
                        default=Path('/usr/share/keyrings/ubuntu-archive-keyring.gpg'))
    parser.add_argument('--github', help='public IPv4 address for github.com (default: DNS lookup)')
    parser.add_argument('--verus-zip', type=Path, help='pinned arm64-linux verifier ZIP')
    parser.add_argument('--verus-lock', type=Path,
                        default=PIN)
    build(parser.parse_args())
