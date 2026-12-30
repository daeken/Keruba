#!/usr/bin/env python3
"""Create a Linux legacy-orphan specimen and compare recovery across guests."""
import argparse
import json
from pathlib import Path
import re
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
import test_host

LINUX = Path('~/keruba-oracle/6.12.121/out/Image').expanduser()


def copy_new(source, target):
    with source.open('rb') as src, target.open('xb') as dst:
        shutil.copyfileobj(src, dst)


def disk_state(image, inodes=()):
    """Read the primary superblock and inode allocation/next-orphan fields."""
    with image.open('rb') as stream:
        stream.seek(1024)
        sb = stream.read(1024)
        if len(sb) != 1024 or struct.unpack_from('<H', sb, 0x38)[0] != 0xef53:
            raise RuntimeError('invalid ext4 superblock')
        u32 = lambda off: struct.unpack_from('<I', sb, off)[0]
        block_size = 1024 << u32(0x18)
        per_group = u32(0x28)
        inode_size = struct.unpack_from('<H', sb, 0x58)[0]
        incompat = u32(0x60)
        desc_size = struct.unpack_from('<H', sb, 0xfe)[0] if incompat & 0x80 else 32
        if block_size != 4096 or not per_group or inode_size < 128 or desc_size < 32:
            raise RuntimeError('unsupported ext4 geometry')
        free_blocks = u32(0x0c) | ((u32(0x158) << 32) if incompat & 0x80 else 0)
        result = {'last_orphan': u32(0xe8), 'needs_recovery': bool(incompat & 4),
                  'free_inodes': u32(0x10), 'free_blocks': free_blocks, 'inodes': {}}

        def inode(number):
            if not 1 <= number <= u32(0):
                raise RuntimeError(f'invalid orphan inode {number}')
            group, index = divmod(number - 1, per_group)
            stream.seek(block_size + group * desc_size)
            desc = stream.read(desc_size)
            if len(desc) != desc_size:
                raise RuntimeError('truncated group descriptor')
            bitmap, table = struct.unpack_from('<I', desc, 4)[0], struct.unpack_from('<I', desc, 8)[0]
            if incompat & 0x80 and desc_size >= 64:
                bitmap |= struct.unpack_from('<I', desc, 0x24)[0] << 32
                table |= struct.unpack_from('<I', desc, 0x28)[0] << 32
            stream.seek(bitmap * block_size + index // 8)
            bits = stream.read(1)
            stream.seek(table * block_size + index * inode_size)
            data = stream.read(inode_size)
            if len(bits) != 1 or len(data) != inode_size:
                raise RuntimeError('truncated inode or bitmap')
            return {'allocated': bool(bits[0] & (1 << (index % 8))),
                    'links': struct.unpack_from('<H', data, 0x1a)[0],
                    'size': (struct.unpack_from('<I', data, 4)[0]
                             | (struct.unpack_from('<I', data, 0x6c)[0] << 32)),
                    'sectors': struct.unpack_from('<I', data, 0x1c)[0],
                    'next': struct.unpack_from('<I', data, 0x14)[0]}

        chain = []
        cursor = result['last_orphan']
        while cursor:
            if cursor in chain or len(chain) >= 1024:
                raise RuntimeError('invalid or excessively long orphan chain')
            chain.append(cursor)
            entry = inode(cursor)
            result['inodes'][str(cursor)] = entry
            cursor = entry['next']
        for number in inodes:
            result['inodes'][str(number)] = inode(number)
        result['chain'] = chain
        return result


def run(args):
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    driver = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
    clean, forced = out / 'clean.img', out / 'forced.img'
    digest = fixture.create(clean, boot=True, journal=True, inodes=args.inodes,
                            blocks_per_group=args.blocks_per_group)
    (out / 'clean.sha256').write_text(digest + '\n')
    copy_new(clean, forced)

    def boot(label, kernel, image, steps, readonly=False):
        command = driver['fixture_command'](qemu, kernel, None, image, cpus=args.cpus,
                                         root=True, readonly=readonly)
        if '-initrd' in command:
            raise RuntimeError('direct-root boot unexpectedly includes an initrd')
        (out / f'{label}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        print(f'{label}: boot', flush=True)
        test_root.boot(command, steps, out / f'{label}.serial.log',
                       out / f'{label}.stderr.log', args.timeout)

    steps = ["printf 'permanent marker\\n' > /root/orphan-marker",
             "printf 'first orphan data\\n' > /root/orphan-one",
             "printf 'second orphan data\\n' > /root/orphan-two",
             'sync',
             'echo ORPHAN-INODES:$(stat -c %i /root/orphan-one):$(stat -c %i /root/orphan-two)',
             'exec 7<>/root/orphan-one 8<>/root/orphan-two',
             'rm /root/orphan-one /root/orphan-two',
             '/bin/busybox sleep 600 & child=$!',
             '[ -e /proc/$child/fd/7 ] && [ -e /proc/$child/fd/8 ]',
             'sync', '[ -e /proc/$child/fd/7 ] && [ -e /proc/$child/fd/8 ]',
             'exec 7>&- 8>&-', "printf 'permanent marker\\n' | cmp - /root/orphan-marker"]
    boot('forced', linux, forced, steps)
    forced_hash = test_root.digest(forced)
    (out / 'forced.sha256').write_text(forced_hash + '\n')
    try:
        fixture.check(forced)
    except RuntimeError as error:
        (out / 'forced.e2fsck.txt').write_text(str(error) + '\n')
        (out / 'forced.chk').write_text(str(error) + '\n')
        if 'journal recovery required' not in str(error):
            raise
    else:
        raise RuntimeError('forced image unexpectedly passed strict check')
    logdump = "cat > /tmp/image; debugfs -R 'logdump -a' /tmp/image 2>&1"
    with forced.open('rb') as src:
        result = subprocess.run(fixture._docker(logdump), stdin=src, capture_output=True, check=True)
    (out / 'forced.logdump.txt').write_bytes(result.stdout + result.stderr)
    if test_root.digest(forced) != forced_hash:
        raise RuntimeError('offline inspection changed forced image')
    serial = (out / 'forced.serial.log').read_bytes().replace(b'\r', b'')
    found = re.findall(rb'^ORPHAN-INODES:(\d+):(\d+)$', serial, re.M)
    if len(found) != 1:
        raise RuntimeError('could not determine unique orphan inode numbers; see forced.serial.log')
    numbers = tuple(map(int, found[0]))
    state = disk_state(forced, numbers)
    (out / 'forced.state.json').write_text(json.dumps(state, indent=2) + '\n')
    if (len(set(numbers)) != 2 or not state['needs_recovery']
            or not set(numbers).issubset(state['chain'])
            or any(not state['inodes'][str(i)]['allocated'] or
                   state['inodes'][str(i)]['links'] != 0 for i in numbers)):
        raise RuntimeError('forced image lacks two allocated zero-link legacy orphan inodes; see forced.state.json')

    def strict_check(label, image):
        try:
            report = fixture.check(image)
        except RuntimeError as error:
            (out / f'{label}.e2fsck.txt').write_text(str(error) + '\n')
            raise
        (out / f'{label}.e2fsck.txt').write_text(report)

    verify = ["printf 'permanent marker\\n' | cmp - /root/orphan-marker",
              '[ ! -e /root/orphan-one ] && [ ! -L /root/orphan-one ]',
              '[ ! -e /root/orphan-two ] && [ ! -L /root/orphan-two ]']
    results = []
    for label, kernel in (('recovered-linux', linux), ('recovered-keruba', other)):
        image = out / f'{label}.img'
        copy_new(forced, image)
        commands = list(verify)
        if kernel == linux:
            commands += ['sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
        boot(label, kernel, image, commands)
        strict_check(label, image)
        (out / f'{label}.sha256').write_text(test_root.digest(image) + '\n')
        recovered = disk_state(image, numbers)
        (out / f'{label}.state.json').write_text(json.dumps(recovered, indent=2) + '\n')
        if (recovered['needs_recovery'] or recovered['last_orphan'] or
                any(recovered['inodes'][str(i)]['allocated'] for i in numbers)):
            raise RuntimeError(f'{label} did not reclaim both orphan inodes')
        results.append(recovered)
        if test_root.digest(forced) != forced_hash:
            raise RuntimeError('recovery changed forced source')
    if any(results[0][key] != results[1][key] for key in ('free_inodes', 'free_blocks')):
        raise RuntimeError('Linux and guest recovery free counters differ')
    if not args.linux_only:
        test_host.rust_test(out, test_host.host_cargo(), 'orphan-interruptions',
                            'ext4::journal::recovery::orphan::tests::interruption_during_orphan_cleanup',
                            {'KERUBA_EXT4_ORPHAN': str(forced),
                             'KERUBA_EXT4_ORPHAN_RECOVERED': str(out / 'recovered-linux.img')})
    image = out / 'recovered-keruba.img'
    before = test_root.digest(image)
    boot('readback', linux, image, verify, readonly=True)
    strict_check('readback', image)
    after = test_root.digest(image)
    (out / 'readback.sha256').write_text(after + '\n')
    if after != before or test_root.digest(forced) != forced_hash:
        raise RuntimeError('readback changed a preserved image')
    print(f'orphan recovery passed: {out}', flush=True)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--out', required=True, type=Path, help='new disposable local output directory')
    p.add_argument('--linux-only', action='store_true')
    p.add_argument('--kernel', type=Path, help='Keruba disk-enabled Image')
    p.add_argument('--linux-image', type=Path, default=LINUX)
    p.add_argument('--qemu', default='qemu-system-aarch64')
    p.add_argument('--blocks-per-group', type=int)
    p.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    p.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    p.add_argument('--timeout', type=int, default=120)
    args = p.parse_args()
    if args.linux_only == bool(args.kernel):
        p.error('choose exactly one of --linux-only or --kernel')
    if args.timeout <= 0:
        p.error('--timeout must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f'orphan recovery: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
