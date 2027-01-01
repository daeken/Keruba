# SPDX-License-Identifier: MIT
"""Inputs shared by the Linux-hosted developer disk assemblers."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tomllib
import zipfile


HERE = Path(__file__).resolve().parent
PIN = HERE.parents[1] / 'verification/toolchain.lock.json'
SIZE = 2048 << 20
RUST_VERSION = '1.100.1'
FEATURES = ('none,ext_attr,resize_inode,dir_index,filetype,extent,64bit,flex_bg,sparse_super,'
            'large_file,huge_file,dir_nlink,extra_isize,metadata_csum,has_journal')
INDEX = 'index.crates.io-1949cf8c6b5b557f'


def digest(path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def install_verus(root, archive, asset, lock=PIN):
    pin = json.loads(lock.read_text())
    if pin['rust'] != RUST_VERSION:
        raise ValueError('the Verus lock requires a different Rust release')
    expected = pin['verus']['assets_sha256'][asset]
    if digest(archive) != expected:
        raise ValueError(f'wrong {asset} Verus release checksum')
    output_dir = root / 'opt/verus'
    output_dir.mkdir()
    with zipfile.ZipFile(archive) as bundle:
        for name in ('version.json', 'rust_verify', 'z3', 'libverus_builtin.rlib',
                     'libverus_builtin_macros.so', 'libverus_state_machines_macros.so',
                     'libvstd.rlib', 'vstd.vir'):
            dest = output_dir / name
            with bundle.open(f'verus-{asset}/{name}') as src, dest.open('xb') as out:
                shutil.copyfileobj(src, out)
            dest.chmod(0o755 if name in ('rust_verify', 'z3') else 0o644)
    return expected


def registry_sources(lock):
    for package in tomllib.loads(lock.read_text())['package']:
        if 'source' not in package:
            continue
        if package['source'] != 'registry+https://github.com/rust-lang/crates.io-index':
            raise ValueError('only public crates.io dependencies are supported')
        name, version = package['name'], package['version']
        if not re.fullmatch(r'[a-z0-9_-]+', name) or not re.fullmatch(r'[A-Za-z0-9.+-]+', version):
            raise ValueError(f'unexpected crate identity: {name} {version}')
        if not re.fullmatch(r'[0-9a-f]{64}', package['checksum']):
            raise ValueError(f'invalid checksum for {name}')
        yield name, version, package['checksum']


def cache_options(parser):
    cache = parser.add_mutually_exclusive_group(required=True)
    cache.add_argument('--registry', type=Path, help='public Cargo registry cache')
    cache.add_argument('--cold', action='store_true',
                       help='leave Cargo empty and use guest DNS to fetch Git and crates.io dependencies')


def install_registry(root, registry, lock):
    if registry is None:
        # Reject a private or malformed dependency before making the disk.
        if not list(registry_sources(lock)):
            raise ValueError('cold build requires at least one locked crate')
        (root / 'opt/cargo').mkdir(parents=True)
        return


    def copy(relative, expected=None):
        src = registry / relative
        if expected and digest(src) != expected:
            raise ValueError(f'crate checksum mismatch: {src.name}')
        dest = root / 'opt/cargo/registry' / relative
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, dest)

    copy(Path('index') / INDEX / 'config.json')
    for name, version, checksum in registry_sources(lock):
        if len(name) < 3:
            prefix = str(len(name))
        elif len(name) == 3:
            prefix = f'3/{name[0]}'
        else:
            prefix = f'{name[:2]}/{name[2:4]}'
        copy(Path('index') / INDEX / '.cache' / prefix / name)
        copy(Path('cache') / INDEX / f'{name}-{version}.crate', checksum)


def make_disk(root, disk):
    if any((root / 'work').iterdir()) or (root / 'root/.gitconfig').exists():
        raise ValueError('expected a source-free workspace and no personal Git configuration')
    with disk.open('xb') as stream:
        stream.truncate(SIZE)
    subprocess.run(['mke2fs', '-q', '-F', '-t', 'ext4', '-b', '4096', '-I', '256', '-N', '65536',
                    '-m', '0', '-g', '32768', '-E', 'lazy_itable_init=0,lazy_journal_init=0',
                    '-O', FEATURES, '-L', 'keruba-build', '-d', root, disk], check=True)
    report = subprocess.check_output(['e2fsck', '-fn', disk], env=dict(os.environ, LC_ALL='C'),
                                     text=True)
    if report.count('Pass ') != 5 or len(report.strip().splitlines()) != 6:
        raise ValueError(report)
    print(report.splitlines()[-1], flush=True)


def publish(staged, image, report):
    # Link the new files into place without replacing an existing result.
    source = staged.with_suffix('.json')
    with source.open('x', encoding='utf-8') as stream:
        json.dump(report, stream, indent=2, sort_keys=True)
        stream.write('\n')
    os.link(staged, image)
    try:
        os.link(source, image.with_suffix('.json'))
    except OSError:
        image.unlink()
        raise
    print(f'{image} {report["image"]}', flush=True)
