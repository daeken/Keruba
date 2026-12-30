#!/usr/bin/env python3
"""Exercise a Linux-created one-level ext4 indexed directory on direct roots."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import shlex
import shutil
import struct
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fixture
import test_root

LINUX = Path('~/keruba-oracle/6.12.121/out/Image').expanduser()
BLOCK = 4096
COUNT = 64
PAD = 'q' * 130
INDEX_FL = 0x1000
EXTENTS_FL = 0x80000


def name(i):
    return f'item-{i}-{PAD}'


def expected_names(changed=False):
    names = {name(i) for i in range(COUNT)}
    if changed:
        names.remove(name(0))
        names.remove(name(1))
        names.update((f'renamed-0-{PAD}', f'added-{PAD}'))
    return names


class RawExt4:
    """Inspect only the bounded, single-group 4 KiB fixture profile."""
    def __init__(self, image):
        self.data = image.read_bytes()
        self.sb = self.data[1024:2048]
        if len(self.sb) != 1024 or struct.unpack_from('<H', self.sb, 0x38)[0] != 0xef53:
            raise ValueError('invalid ext4 superblock')
        self.inodes, self.blocks = struct.unpack_from('<II', self.sb)
        log = struct.unpack_from('<I', self.sb, 0x18)[0]
        per_group = struct.unpack_from('<I', self.sb, 0x20)[0]
        self.inode_size = struct.unpack_from('<H', self.sb, 0x58)[0]
        first = struct.unpack_from('<I', self.sb, 0x14)[0]
        if (1024 << log) != BLOCK or self.blocks - first > per_group or self.inode_size < 128:
            raise ValueError('expected a single 4 KiB block group')
        if len(self.data) != self.blocks * BLOCK:
            raise ValueError('unexpected image length')
        incompat = struct.unpack_from('<I', self.sb, 0x60)[0]
        desc_size = struct.unpack_from('<H', self.sb, 0xfe)[0] if incompat & 0x80 else 32
        if desc_size < 32 or desc_size > BLOCK:
            raise ValueError('invalid group descriptor size')
        desc = self.data[BLOCK:BLOCK + desc_size]
        table = struct.unpack_from('<I', desc, 8)[0]
        if incompat & 0x80:
            if desc_size < 64:
                raise ValueError('short 64-bit group descriptor')
            table |= struct.unpack_from('<I', desc, 0x28)[0] << 32
        self.table = table

    def block(self, number):
        if not 0 <= number < self.blocks:
            raise ValueError('block outside filesystem')
        return self.data[number * BLOCK:(number + 1) * BLOCK]

    def inode(self, number):
        if not 1 <= number <= self.inodes:
            raise ValueError('inode outside filesystem')
        start = self.table * BLOCK + (number - 1) * self.inode_size
        inode = self.data[start:start + self.inode_size]
        if len(inode) != self.inode_size:
            raise ValueError('inode table outside filesystem')
        return inode

    def directory_blocks(self, inode):
        mode = struct.unpack_from('<H', inode)[0]
        flags = struct.unpack_from('<I', inode, 0x20)[0]
        size = struct.unpack_from('<I', inode, 4)[0] | (struct.unpack_from('<I', inode, 0x6c)[0] << 32)
        if mode & 0xf000 != 0x4000 or not flags & EXTENTS_FL or not size or size % BLOCK:
            raise ValueError('unsupported directory inode')
        count = size // BLOCK
        if count > 256:
            raise ValueError('directory exceeds inspection bound')
        mapping, visited = {}, set()

        def visit(node, expected_depth=None):
            magic, entries, maximum, depth, _ = struct.unpack_from('<HHHHI', node)
            if magic != 0xf30a or entries > maximum or 12 + entries * 12 > len(node) or depth > 3:
                raise ValueError('invalid extent node')
            if expected_depth is not None and depth != expected_depth:
                raise ValueError('invalid extent depth')
            for i in range(entries):
                pos = 12 + 12 * i
                if depth:
                    _, lo, hi, _ = struct.unpack_from('<IIHH', node, pos)
                    child = lo | hi << 32
                    if child in visited:
                        raise ValueError('repeated extent node')
                    visited.add(child)
                    visit(self.block(child), depth - 1)
                else:
                    logical, length, hi, lo = struct.unpack_from('<IHHI', node, pos)
                    if not length or length & 0x8000:
                        raise ValueError('unwritten or empty directory extent')
                    physical = lo | hi << 32
                    for n in range(length):
                        if logical + n in mapping:
                            raise ValueError('overlapping extents')
                        mapping[logical + n] = self.block(physical + n)
        visit(inode[0x28:0x64])
        if set(mapping) != set(range(count)):
            raise ValueError('directory has missing or extra blocks')
        return flags, [mapping[n] for n in range(count)]

    @staticmethod
    def records(block):
        records = []
        pos = 0
        while pos < BLOCK:
            if pos + 8 > BLOCK:
                raise ValueError('truncated directory record')
            ino, size, length, kind = struct.unpack_from('<IHBB', block, pos)
            if size < 8 or size % 4 or pos + size > BLOCK or length > size - 8:
                raise ValueError('invalid directory record')
            if ino:
                records.append((ino, block[pos + 8:pos + 8 + length], kind))
            pos += size
        return records

    def entries(self, number):
        flags, blocks = self.directory_blocks(self.inode(number))
        if flags & INDEX_FL:
            raise ValueError('expected a linear parent directory')
        return [record for block in blocks for record in self.records(block)]

    def lookup(self, number, name):
        matches = [ino for ino, entry, _ in self.entries(number) if entry == name]
        if len(matches) != 1:
            raise ValueError(f'missing or duplicate {name!r}')
        return matches[0]

    def inspect_index(self):
        root_ino = self.lookup(2, b'root')
        index_ino = self.lookup(root_ino, b'index')
        inode = self.inode(index_ino)
        flags, blocks = self.directory_blocks(inode)
        indexed = bool(flags & INDEX_FL)
        result = {'inode': index_ino, 'flags': flags, 'indexed': indexed, 'blocks': len(blocks),
                  'mode': oct(struct.unpack_from('<H', inode)[0] & 0o7777),
                  'data_sha256': hashlib.sha256(b''.join(blocks)).hexdigest()}
        if indexed:
            root = blocks[0]
            dot_ino, dot_rec, dot_len, _ = struct.unpack_from('<IHBB', root, 0)
            parent_ino, parent_rec, parent_len, _ = struct.unpack_from('<IHBB', root, 12)
            if (dot_ino != index_ino or dot_rec != 12 or dot_len != 1 or root[8:9] != b'.'
                    or parent_ino != root_ino or parent_rec != BLOCK - 12 or parent_len != 2
                    or root[20:22] != b'..'):
                raise ValueError('invalid dx_root dot records')
            reserved, version, info_len, levels, info_flags = struct.unpack_from('<IBBBB', root, 24)
            limit, count = struct.unpack_from('<HH', root, 32)
            if reserved or info_len != 8 or levels != 0 or info_flags or count < 2 or count > limit:
                raise ValueError('expected a one-level dx_root with at least two leaves')
            if 32 + count * 8 > BLOCK:
                raise ValueError('dx entries outside root block')
            leaves = [struct.unpack_from('<I', root, 36 + 8 * i)[0] & 0x0fffffff for i in range(count)]
            if sorted(leaves) != list(range(1, len(blocks))):
                raise ValueError('invalid dx leaf block references')
            records = [record for n in leaves for record in self.records(blocks[n])]
            result.update(hash_version=version, indirect_levels=levels,
                          dx_entries=count, leaf_blocks=leaves)
        else:
            records = [record for block in blocks for record in self.records(block)]
            records = [record for record in records if record[1] not in (b'.', b'..')]
        names = [entry.decode('ascii') for _, entry, kind in records if kind == 1]
        if len(names) != len(records) or len(set(names)) != len(names):
            raise ValueError('unexpected type or duplicate directory entry')
        return result, set(names)


def copy_new(source, output):
    with source.open('rb') as src, output.open('xb') as dst:
        shutil.copyfileobj(src, dst)


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False, mode=0o700)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    source = out / 'linux-indexed-source.img'
    print('creating fixture', flush=True)
    fixture.create(source, boot=True, inodes=args.inodes, journal=not args.modern, modern=args.modern)
    p = f'p={PAD}'
    create = [p, 'mkdir /root/index', 'i=0',
              'while [ "$i" -lt 64 ]; do echo "entry-$i" > "/root/index/item-$i-$p"; i=$((i+1)); done',
              'sync /root/index/item-0-$p', 'sync']
    verify_original = [p, 'i=0',
        'while [ "$i" -lt 64 ]; do printf "entry-%s\\n" "$i" | cmp - "/root/index/item-$i-$p"; i=$((i+1)); done']
    verify_changed = [p, 'i=2',
        'while [ "$i" -lt 64 ]; do printf "entry-%s\\n" "$i" | cmp - "/root/index/item-$i-$p"; i=$((i+1)); done',
        'printf "entry-0\\n" | cmp - /root/index/renamed-0-$p',
        'printf "new-entry\\n" | cmp - /root/index/added-$p',
        '[ ! -e /root/index/item-0-$p ]', '[ ! -e /root/index/item-1-$p ]']
    mutate = [p, 'mv /root/index/item-0-$p /root/index/renamed-0-$p',
              'rm /root/index/item-1-$p', 'echo new-entry > /root/index/added-$p',
              'sync /root/index/added-$p', 'sync']

    def boot(label, kernel, disk, steps, readonly=False):
        command = driver['fixture_command'](qemu, kernel, None, disk, cpus=args.cpus,
                                         readonly=readonly, root=True)
        if '-initrd' in command:
            raise RuntimeError('indexed root test unexpectedly has an initrd')
        commands = list(steps)
        if kernel == linux and not readonly:
            commands += ['sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
        # BusyBox's interactive line editor has a bounded command length.
        encoded = '/bin/sh -c ' + shlex.quote('set -e; ' + '; '.join(commands) + '; echo ROOT-TEST-PASS')
        if len(encoded.encode()) > 900:
            raise RuntimeError('guest command exceeds the bounded shell line length')
        (out / f'{label}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        print(f'{label}: boot', flush=True)
        test_root.boot(command, commands, out / f'{label}.serial.log', out / f'{label}.stderr.log', args.timeout)
        (out / f'{label}.e2fsck.txt').write_text(fixture.check(disk))
        print(f'{label}: clean', flush=True)

    boot('linux-create', linux, source, create)
    report, names = RawExt4(source).inspect_index()
    if not report['indexed'] or names != expected_names():
        raise RuntimeError('Linux did not create the expected indexed directory')
    (out / 'index-before.json').write_text(json.dumps(report, indent=2, sort_keys=True) + '\n')
    source_hash = test_root.digest(source)
    (out / 'source.sha256').write_text(source_hash + '\n')
    print(f'Indexed source available: {source} (sha256 {source_hash})', flush=True)

    readonly = out / 'readonly-copy.img'
    copy_new(source, readonly)
    before = test_root.digest(readonly)
    boot('guest-readonly', other, readonly, verify_original, readonly=True)
    if test_root.digest(readonly) != before or test_root.digest(source) != source_hash:
        raise RuntimeError('read-only guest or source changed the indexed image')
    ro_report, ro_names = RawExt4(readonly).inspect_index()
    if not ro_report['indexed'] or ro_names != expected_names():
        raise RuntimeError('read-only guest changed the indexed directory')

    writable = out / 'writable-copy.img'
    copy_new(source, writable)
    boot('guest-metadata', other, writable, ['chmod 750 /root/index', 'sync'])
    metadata, names = RawExt4(writable).inspect_index()
    if report['mode'] == '0o750' or metadata != dict(report, mode='0o750') or names != expected_names():
        raise RuntimeError('metadata update failed to preserve indexed directory data')
    (out / 'index-metadata.json').write_text(json.dumps(metadata, indent=2, sort_keys=True) + '\n')
    boot('guest-write', other, writable, mutate)
    after, names = RawExt4(writable).inspect_index()
    if names != expected_names(changed=True) or after['mode'] != '0o750':
        raise RuntimeError('guest wrote unexpected directory entries')
    if not args.linux_only and after['indexed']:
        raise RuntimeError('Keruba did not clear the index after directory mutations')
    (out / 'index-after.json').write_text(json.dumps(after, indent=2, sort_keys=True) + '\n')
    boot('linux-readback', linux, writable, verify_changed)
    final, names = RawExt4(writable).inspect_index()
    if names != expected_names(changed=True) or (not args.linux_only and final['indexed']):
        raise RuntimeError('Linux readback changed directory entries or index state')
    if test_root.digest(source) != source_hash:
        raise RuntimeError('indexed source image changed')
    print(f'indexed directory interoperability passed: {out}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True, help='new disposable output directory')
    parser.add_argument('--linux-only', action='store_true')
    parser.add_argument('--kernel', type=Path, help='Keruba Image with disk support')
    parser.add_argument('--linux-image', type=Path, default=LINUX)
    profiles = parser.add_mutually_exclusive_group()
    profiles.add_argument('--modern', action='store_true', help='use no-journal modern ext4')
    profiles.add_argument('--journal', action='store_true', help='use journaled ext4 (default)')
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=4096)
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--timeout', type=int, default=120)
    args = parser.parse_args()
    if args.linux_only == bool(args.kernel):
        parser.error('choose exactly one of --linux-only or --kernel')
    if args.timeout <= 0:
        parser.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, struct.error, subprocess.SubprocessError) as error:
        print(f'indexed directory: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
