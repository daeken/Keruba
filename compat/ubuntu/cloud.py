#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build and inspect the complete pinned Ubuntu Server AArch64 cloud root offline."""
import argparse
import csv
import hashlib
from io import StringIO
import os
from pathlib import Path
import runpy
import struct
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
SERVER = runpy.run_path(str(HERE / 'server.py'))
EXT4 = SERVER['EXT4']
ARCHIVE, SHA256, URL, EPOCH = (SERVER[name] for name in ('ARCHIVE', 'SHA256', 'URL', 'EPOCH'))
DISK_SHA = '20838389fde688724fb16f2c58a15160ef9874fab31dc10c67aa7eccfbe06679'
UUID = '346ccf2e-7a8a-478a-9a2b-21b763ea7864'
LABEL = 'cloudimg-rootfs'
SIZE_MIB = 2048
BLOCKS_PER_GROUP = 32768
GROUPS = 16
INODES = 65536
UNITS = ('keruba-console.service', 'keruba-console.target')
DEVICES = tuple(f'dev/{name}' for name in (
    'console', 'full', 'mapper/control', 'null', 'ptmx', 'random', 'tty', 'urandom', 'zero',
))
_ATTRIBUTES = (
    ('usr/bin/mtr-packet', 'security.capability'),
    ('usr/bin/ping', 'security.capability'),
    ('usr/lib/aarch64-linux-gnu/gstreamer1.0/gstreamer-1.0/gst-ptp-helper', 'security.capability'),
    ('usr/lib/snapd/snap-confine', 'security.capability'),
    ('var/log/journal', 'system.posix_acl_access'),
    ('var/log/journal', 'system.posix_acl_default'),
)
_STAGED_ENTRIES = 54740
_TMPFS_MIB = 1536

_FORMAT = r'''
set -eu
export E2FSPROGS_FAKE_TIME="$1" LC_ALL=C TZ=UTC
umask 022
image="$8"
size="$2" inodes="$3" uuid="$4" label="$5" features="$6" expected="$7"
shift 8
cd /stage
mkdir -m 0755 root
# The pinned formatter's RAM staging filesystem cannot restore ACLs.
tar --numeric-owner --same-owner --same-permissions --delay-directory-restore \
    --no-acls --no-xattrs --no-selinux -C root "$@" -xf -
# This fixture has one unpartitioned VirtIO disk. It has no udev label
# links and does not use cloud-specific discard and commit policies.
test -f root/etc/fstab && test ! -L root/etc/fstab
test "$(wc -l < root/etc/fstab)" -eq 1
grep -q '^LABEL=cloudimg-rootfs[[:space:]]' root/etc/fstab
printf '/dev/vda / ext4 defaults 0 1\n' > root/etc/fstab
touch -m -d "@$E2FSPROGS_FAKE_TIME" root/etc/fstab
name=root/etc/systemd/system
[ -d "$name" ] && [ ! -L "$name" ]
touch -m -r "$name" systemd-system-time
for unit in keruba-console.service keruba-console.target; do
    test ! -e "$name/$unit" && test ! -L "$name/$unit"
    install -m 0644 "/out/$unit" "$name/$unit"
    touch -m -d "@$E2FSPROGS_FAKE_TIME" "$name/$unit"
done
touch -m -r systemd-system-time "$name"
touch -m -d "@$E2FSPROGS_FAKE_TIME" root
entries=$(find root -mindepth 1 -printf . | wc -c)
[ "$entries" -eq "$expected" ] || { printf 'Staged %s entries, expected %s\n' "$entries" "$expected" >&2; exit 1; }
truncate -s "$size" "$image"
mke2fs -q -F -t ext4 -b 4096 -g 32768 -I 256 -N "$inodes" -m 0 -U "$uuid" -L "$label" \
  -E "hash_seed=$uuid,root_owner=0:0,nodiscard,lazy_itable_init=0,lazy_journal_init=0" \
  -O "$features" -J size=64 -d root "$image"
# Restore archive file capabilities and ACLs, then verify the Linux xattr values.
debugfs -w -f /out/attributes/set "$image" 2>/dev/null
while read -r index name key; do
    debugfs -R "ea_get -f /stage/attribute-$index /$name $key" "$image" 2>/dev/null
    cmp "/out/attributes/$index" "/stage/attribute-$index"
done < /out/attributes/list
# Normalize staging-dependent atime and ctime, updating inode checksums.
seq "$inodes" | awk '{print "testi <" $1 ">"}' > tests
debugfs -f tests "$image" > allocated 2>/dev/null
awk -v epoch="$E2FSPROGS_FAKE_TIME" '/Inode [0-9]+ is marked in use/ {
    print "set_inode_field <" $2 "> atime " epoch
    print "set_inode_field <" $2 "> ctime " epoch
}' allocated > normalize
debugfs -w -f normalize "$image" >/dev/null 2>&1
if [ "$image" != /out/root.img ]; then cp --sparse=always "$image" /out/root.img; fi
'''


def _bind(source, target, *, writable=False):
    fields = ['type=bind', f'src={source}', f'dst={target}']
    if not writable:
        fields.append('readonly')
    result = StringIO()
    csv.writer(result, lineterminator='\n').writerow(fields)
    return result.getvalue().removesuffix('\n')


def _container(bind, script, *args, stage_mib=0, container=EXT4['CONTAINER']):
    command = ['docker', 'run', '--rm', '-i', '--read-only', '--pull', 'never',
               '--network', 'none', '--mount', bind]
    if stage_mib:
        command.extend(['--tmpfs', f'/stage:rw,size={stage_mib}m,mode=0700'])
    return [*command, container, 'sh', '-c', script, 'ubuntu-root', *map(str, args)]


def _canonical_acl(value):
    # libext2fs's Linux encoding uses zero for the omitted ID on unnamed entries.
    if value[:4] != b'\x02\0\0\0' or (len(value) - 4) % 8:
        raise ValueError('unexpected Ubuntu archive POSIX ACL encoding')
    normalized = bytearray(value)
    for offset in range(4, len(value), 8):
        tag, permissions, who = struct.unpack_from('<HHI', value, offset)
        if tag in (1, 4, 16, 32) and who in (0, 0xffffffff):
            struct.pack_into('<HHI', normalized, offset, tag, permissions, 0)
        elif tag not in (2, 8):
            raise ValueError('unexpected Ubuntu archive POSIX ACL tag or identifier')
    return bytes(normalized)


def _attributes(source, output, attributes=_ATTRIBUTES):
    output.mkdir()
    pending = {(name, 'SCHILY.xattr.' + key): index for index, (name, key) in enumerate(attributes)}
    with tarfile.open(fileobj=source, mode='r|xz') as archive:
        for entry in archive:
            for key, value in entry.pax_headers.items():
                index = pending.pop((entry.name, key), None)
                if index is not None:
                    raw = value.encode('utf-8', errors='surrogateescape')
                    if key.startswith('SCHILY.xattr.system.posix_acl_'):
                        raw = _canonical_acl(raw)
                    (output / str(index)).write_bytes(raw)
            if not pending:
                break
    if pending:
        raise ValueError(f'missing Ubuntu archive xattrs: {list(pending)}')
    (output / 'list').write_text(''.join(f'{n} {name} {key}\n' for n, (name, key) in enumerate(attributes)))
    (output / 'set').write_text(''.join(f'ea_set -f /out/attributes/{n} /{name} {key}\n'
                                      for n, (name, key) in enumerate(attributes)))


def sha(image):
    """Hash the logical image bytes directly on the host filesystem."""
    digest = hashlib.sha256()
    with Path(image).open('rb') as source:
        while chunk := source.read(1 << 20):
            digest.update(chunk)
    return digest.hexdigest()


def check(image, *, size_mib=SIZE_MIB, inodes=INODES, label=LABEL,
          container=EXT4['CONTAINER'], native=None):
    """Run read-only e2fsck directly against the external Ubuntu image."""
    if native is None:
        tool = os.environ.get('KERUBA_UBUNTU_FSCK', 'docker')
        if tool not in ('docker', 'native'):
            raise ValueError('KERUBA_UBUNTU_FSCK must be docker or native')
        native = tool == 'native'
    image = Path(image).expanduser().resolve(strict=True)
    with image.open('rb') as source:
        groups = (size_mib * 256 + BLOCKS_PER_GROUP - 1) // BLOCKS_PER_GROUP
        EXT4['_check_generated_geometry'](source, size_mib, BLOCKS_PER_GROUP, groups)
        source.seek(1024)
        if int.from_bytes(source.read(4), 'little') != inodes:
            raise ValueError('unexpected Ubuntu root inode count')
        source.seek(1024 + 0x3a)
        state = source.read(2)
        source.seek(1024 + 0x5c)
        features, incompat = struct.unpack('<II', source.read(8))
        if not features & 4:
            raise ValueError('Ubuntu root ext4 journal is missing')
        if incompat & 4 or state != b'\x01\x00':
            raise RuntimeError('Ubuntu root ext4 needs journal recovery or repair')
    path = str(image) if native else '/image'
    command = (['e2fsck', '-fn', path] if native else
               _container(_bind(image, path), 'LC_ALL=C e2fsck -fn /image', container=container))
    result = subprocess.run(command, env={**os.environ, 'LC_ALL': 'C'},
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    report = result.stdout.decode(errors='replace')
    lines = report.strip().splitlines()
    if (result.returncode != 0 or len(lines) != 7 or not lines[0].startswith('e2fsck ')
            or not all(lines[n].startswith(f'Pass {n}: ') for n in range(1, 6))
            or not lines[-1].startswith(f'{label or path}: ') or not lines[-1].endswith(' blocks')):
        raise RuntimeError(f'Ubuntu root e2fsck failed (exit {result.returncode}):\n{report}')
    return report


def _unchanged_output(output):
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)


def _publish(image, output):
    digest = sha(image)
    if digest != DISK_SHA:
        raise ValueError(f'expected the pristine Ubuntu cloud root disk, got SHA-256 {digest}')
    os.link(image, output)
    return digest


def _format(source, work, *, size_mib=SIZE_MIB, inodes=INODES, uuid=UUID, label=LABEL,
            attributes=_ATTRIBUTES, entries=_STAGED_ENTRIES, container=EXT4['CONTAINER'],
            format_in_tmpfs=False):
    for unit in UNITS:
        (work / unit).write_bytes((HERE / unit).read_bytes())
    _attributes(source, work / 'attributes', attributes)
    source.seek(0)
    image = work / 'root.img'
    image.touch(mode=0o600, exist_ok=False)
    stage_mib = _TMPFS_MIB
    path = '/out/root.img'
    if format_in_tmpfs:
        stage_mib += size_mib
        path = '/stage/root.img'
    command = _container(_bind(work, '/out', writable=True), _FORMAT, EPOCH, size_mib << 20,
                         inodes, uuid, label, EXT4['NATIVE_MODERN'] + ',has_journal', entries,
                         path, *(f'--exclude={name}' for name in DEVICES),
                         stage_mib=stage_mib, container=container)
    with subprocess.Popen(['xz', '--decompress', '--stdout'], stdin=source,
                          stdout=subprocess.PIPE) as unpack:
        try:
            result = subprocess.run(command, stdin=unpack.stdout,
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        finally:
            unpack.stdout.close()
        if result.returncode != 0 or unpack.wait() != 0:
            raise RuntimeError('cloud root formatter failed:\n' + result.stdout.decode(errors='replace'))
    return image


def create(output, archive=ARCHIVE):
    """Create the full archive image on the destination volume and pin its bytes."""
    output = Path(output).expanduser().absolute()
    _unchanged_output(output)
    with Path(archive).expanduser().open('rb') as source:
        SERVER['_verify'](source)
        source.seek(0)
        with tempfile.TemporaryDirectory(prefix='keruba-cloud-', dir=output.parent) as folder:
            image = _format(source, Path(folder))
            check(image)
            return _publish(image, output)


def _copy_file(source, target):
    if sys.platform == 'darwin':
        clone = subprocess.run(['cp', '-c', str(source), str(target)], capture_output=True)
        if clone.returncode == 0:
            return
    zero = bytes(1 << 20)
    with source.open('rb') as original, target.open('wb') as copy:
        while chunk := original.read(len(zero)):
            if chunk == zero:
                copy.seek(len(chunk), os.SEEK_CUR)
            else:
                copy.write(chunk)
        copy.truncate()


def prepare_disk(output, source=None):
    """Create a new private pristine root disk, cloning when available."""
    if source is None:
        return create(output)
    output = Path(output).expanduser().absolute()
    _unchanged_output(output)
    source = Path(source).expanduser().resolve(strict=True)
    if source.stat().st_size != SIZE_MIB << 20:
        raise ValueError('unexpected pristine cloud root image size')
    with tempfile.TemporaryDirectory(prefix='keruba-cloud-', dir=output.parent) as folder:
        image = Path(folder) / 'root.img'
        _copy_file(source, image)
        return _publish(image, output)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest='action', required=True)
    build = actions.add_parser('create', help='format the pinned cloud root archive on the destination volume')
    build.add_argument('output', type=Path)
    build.add_argument('--archive', type=Path, default=ARCHIVE)
    verify = actions.add_parser('check', help='run read-only e2fsck on the supplied cloud root disk')
    verify.add_argument('image', type=Path)
    args = parser.parse_args(argv)
    try:
        if args.action == 'create':
            print(create(args.output, args.archive), args.output)
        else:
            print(check(args.image), end='')
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu cloud root failed: {exc}\n')


if __name__ == '__main__':
    main()
