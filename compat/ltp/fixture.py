#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Create a deterministic Ubuntu Base disk containing only the reviewed LTP commands."""
import argparse
import csv
from dataclasses import replace
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
IMAGES = runpy.run_path(str(ROOT / 'compat/x86_64/ubuntu/images.py'))
BASE, CLOUD = IMAGES['BASE'], IMAGES['CLOUD']
RELEASE = '20260930'
TAG_OBJECT = 'a6bade7fde883afac61429197a28a643de239f6b'
COMMIT = '2279d708c817db657611a30c427c7d06c4360049'
ARCHIVE = f'ltp-full-{RELEASE}.tar.xz'
URL = f'https://github.com/linux-test-project/ltp/releases/download/{RELEASE}/{ARCHIVE}'
SOURCE_SHA = 'b9837481134fa6eabce91c2fba57d96695f81360468f83e11e6982584ad4d29d'
ARCHES = {'aarch64': 'arm64', 'x86_64': 'amd64'}
TABLES = ('fd.tsv', 'path.tsv', 'process.tsv')
UUID = {'aarch64': '18c62e71-3f33-464b-9fe4-c070719bbf56',
        'x86_64': '298b2a85-5ca6-43e4-8dd2-32c396f750f6'}
STAGE = """
test ! -e root/opt/ltp
install -d root/opt/ltp/testcases/bin
install -m 0755 bin/* root/opt/ltp/testcases/bin/
find root/opt/ltp -exec touch -d "@$E2FSPROGS_FAKE_TIME" {} +
touch -m -r opt-time root/opt
"""


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def write_json(path, data):
    with path.open('x', encoding='utf-8') as destination:
        json.dump(data, destination, indent=2, sort_keys=True)
        destination.write('\n')


def catalog():
    cases = {}
    for name in TABLES:
        with (HERE / name).open(newline='', encoding='utf-8') as stream:
            rows = csv.DictReader(stream, delimiter='\t', quoting=csv.QUOTE_NONE)
            require(rows.fieldnames == ['id', 'directory', 'surface', 'requires', 'behavior'], name)
            for row in rows:
                key = row['id']
                require(None not in row and all(row.values()) and key not in cases, f'invalid entry {key}')
                for value in (key, row['directory']):
                    require(re.fullmatch(r'[a-z][a-z0-9_]*', value), f'invalid command {value}')
                cases[key] = {**row, 'args': []}
    return cases


def inputs(arch):
    if arch == 'aarch64':
        return BASE['ARCHIVE'], BASE['SHA256'], BASE['BUSYBOX'], BASE['BUSYBOX_SHA256'], b'ttyAMA0'
    return (IMAGES['BASE_ARCHIVE'], IMAGES['BASE_SHA256'], IMAGES['BUSYBOX'],
            IMAGES['BUSYBOX_SHA256'], b'ttyS0')


def recipe(arch):
    deb = ARCHES[arch]
    _, ubuntu, _, busybox, _ = inputs(arch)
    return {'arch': arch, 'release': RELEASE, 'upstream': COMMIT, 'tag_object': TAG_OBJECT,
            'tar_sha256': SOURCE_SHA, 'busybox_sha256': busybox, 'ubuntu_base_sha256': ubuntu,
            'builder': IMAGES['CONTAINERS'][arch],
            'files': {name: sha(HERE / name) for name in (*TABLES, 'guest.sh',
                      'build-in-container.sh', f'{deb}.sha256')}}


def binary_map(arch, build):
    expected = {'config.h', *('bin/' + name for name in catalog())}
    files = {}
    for row in (build / 'SHA256SUMS').read_text().splitlines():
        digest, name = row.split('  ', 1)
        require(name in expected and name not in files, f'unexpected artifact {name}')
        require(sha(build / name) == digest, f'changed artifact {name}')
        if name != 'config.h':
            with (build / name).open('rb') as file:
                header = file.read(20)
            machine = 183 if arch == 'aarch64' else 62
            require(header[:6] == b'\x7fELF\x02\x01' and int.from_bytes(header[18:], 'little') == machine,
                    f'wrong ELF architecture in {name}')
        files[name] = digest
    require(set(files) == expected, 'incomplete LTP build')
    return files


def payload(arch, build):
    source, base_pin, busybox, busybox_pin, tty = inputs(arch)
    base = BASE['_payload'](source, busybox, archive_sha=base_pin, busybox_sha=busybox_pin, tty=tty)
    stream = io.BytesIO(base)
    with tarfile.open(fileobj=stream, mode='a') as tar:
        for member in ['guest.sh', *('bin/' + name for name in catalog())]:
            data = ((HERE if member == 'guest.sh' else build) / member).read_bytes()
            item = tarfile.TarInfo(member)
            item.size = len(data)
            tar.addfile(item, io.BytesIO(data))
    return stream.getvalue()


def create(arch, build, out):
    files = binary_map(arch, build)
    info = dict(recipe(arch), artifacts=files)
    out.mkdir(mode=0o700, parents=True)
    config = replace(IMAGES['PROFILES']['base'], uuid=UUID[arch])
    script = (BASE['_POPULATE_ROOT'] + 'mv guest.sh console.sh\n' + BASE['_BOOTSTRAP']
              + STAGE + BASE['_FORMAT_TO_FILE'])
    with tempfile.TemporaryDirectory(dir=out) as temp:
        image = IMAGES['_small_root'](Path(temp), script, config.size_mib << 20,
                                      config.inodes, config.uuid, input=payload(arch, build))
        IMAGES['_normalize_directory_hash'](config, image)
        IMAGES['_check'](config, image)
        info['disk_sha256'] = sha(image)
        os.link(image, out / 'root.img')
    write_json(out / 'manifest.json', info)
    return info


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', choices=ARCHES)
    parser.add_argument('build', type=Path)
    parser.add_argument('out', type=Path)
    args = parser.parse_args()
    try:
        info = create(args.arch, args.build.resolve(), args.out.resolve())
    except (OSError, ValueError, RuntimeError, tarfile.TarError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'LTP fixture failed: {exc}\n')
    print(info['disk_sha256'], args.out / 'root.img')


if __name__ == '__main__':
    main()
