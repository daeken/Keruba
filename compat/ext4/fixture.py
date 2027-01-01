#!/usr/bin/env python3
"""Build and check disposable, unpartitioned ext4 images with offline e2fsprogs."""
import argparse
import hashlib
import io
import os
from pathlib import Path
import runpy
import struct
import sys
import subprocess
import tarfile
import tempfile

CONTAINER = 'debian@sha256:2c7d65beae867ab7d97e2dac88cd42dc17224fe1bc8e763c350bc2ce34962a1f'
BUSYBOX = Path('~/keruba-oracle/m4-busybox/build/busybox').expanduser()
BUSYBOX_SHA256 = '825568c0ad3370d917553f5979e24086cefaf1db43fa8af362433cd10188bbf5'
HELLO = b'KERUBA-EXT4-RW\n'
FEATURES = 'none,extent,filetype,sparse_super,large_file,extra_isize,dir_nlink'
MODERN_FEATURES = '^has_journal'
JOURNAL_FEATURES = 'has_journal'
# Match the pinned container's modern masks even on hosts whose mke2fs
# enables orphan_file or metadata_csum_seed by default.
NATIVE_MODERN = ('none,ext_attr,resize_inode,dir_index,filetype,extent,64bit,flex_bg,'
                 'sparse_super,large_file,huge_file,dir_nlink,extra_isize,metadata_csum')
ROOT = Path(__file__).resolve().parents[2]
X86 = runpy.run_path(str(ROOT / 'scripts/linux_x86.py'))
BOOT_APPLETS = tuple('ash awk basename cat chmod chown clear cmp cp cut date dd diff dirname du echo env false find grep gunzip gzip head hexdump id kill ln ls mkdir mkfifo mknod mv nproc printf ps pwd readlink realpath rm rmdir sed seq sh sleep sort stat stty sync tail tar taskset tee test touch tr true truncate tty uname uniq uptime vi wc which whoami xargs mount umount df'.split())
UUID = '11111111-2222-4333-8444-555555555555'

_CREATE = r'''set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC
tar xf -
truncate -s "$1" image
if [ "$6" = default ]; then
  mke2fs -q -F -t ext4 -b 4096 -I 256 -N "$2" -m 0 -U "$3" -E "hash_seed=$3,root_owner=0:0,nodiscard,lazy_itable_init=0" -O "$4" image
else
  mke2fs -q -F -t ext4 -b 4096 -I 256 -N "$2" -m 0 -U "$3" -E "hash_seed=$3,root_owner=0:0,nodiscard,lazy_itable_init=0" -O "$4" -g "$6" image
fi
if [ "$5" = populated ]; then
  debugfs -w -f commands image >&2
fi
e2fsck -fn image >&2
cat image
'''
_CHECK = r'''set -eu
cat > "$1"
LC_ALL=C e2fsck -fn "$1"
'''
_COMMANDS = '''cd /
write ./hello hello
mkdir etc
write ./config etc/fixture.conf
ln hello hello-hardlink
set_inode_field hello links_count 2
symlink hello-link hello
mkdir bin
write ./busybox bin/busybox
symlink bin/sh busybox
mkdir sbin
symlink sbin/init /bin/busybox
mkdir tmp
set_inode_field tmp mode 041777
mkdir dev
mkdir proc
mkdir run
mkdir var
mkdir sys
mkdir root
'''


def _docker(script, *args):
    return ['docker', 'run', '--rm', '-i', '--network', 'none', '--pull', 'never',
            CONTAINER, 'sh', '-c', script, 'fixture', *map(str, args)]


def tools(script, *args, native=False):
    """Use isolated scratch files only. No loop devices or host mounts."""
    if not native:
        return _docker('mkdir /work && cd /work || exit 1\n' + script, *args)
    setup = """set -eu
export LC_ALL=C
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
cd "$dir"
"""
    return ['sh', '-c', setup + script, 'fixture', *map(str, args)]


def use_native(x86):
    return x86 and sys.platform == 'linux'


def _tar_input(empty, busybox, boot=False, *, x86=False):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w') as archive:
        if not empty:
            executable = Path(busybox).expanduser().read_bytes()
            expected = X86['BUSYBOX_SHA'] if x86 else BUSYBOX_SHA256
            if hashlib.sha256(executable).hexdigest() != expected:
                raise ValueError('busybox does not match the pinned SHA-256')
            payloads = [('hello', HELLO, 0o644),
                        ('config', b'keruba=ext4\n', 0o644),
                        ('commands', _COMMANDS.encode(), 0o644),
                        ('busybox', executable, 0o755)]
            if boot:
                payloads.extend([
                    ('inittab', (ROOT / 'compat/shell/inittab').read_bytes().replace(
                        b'ttyAMA0', b'ttyS0' if x86 else b'ttyAMA0'), 0o644),
                    ('profile', (ROOT / 'compat/shell/profile').read_bytes(), 0o644),
                    ('passwd', b'root:x:0:0:root:/root:/bin/sh\n', 0o644),
                    ('group', b'root:x:0:\n', 0o644),
                ])
                commands = _COMMANDS + 'mkdir dev/pts\n' + ''.join(
                    f'symlink bin/{name} busybox\n' for name in BOOT_APPLETS if name != 'sh')
                commands += ''.join(f'write ./{name} etc/{name}\n'
                                    for name in ('inittab', 'profile', 'passwd', 'group'))
                payloads = [(name, commands.encode() if name == 'commands' else content, mode)
                            for name, content, mode in payloads]
            for name, content, mode in payloads:
                info = tarfile.TarInfo(name)
                info.size, info.mode, info.mtime = len(content), mode, 0
                archive.addfile(info, io.BytesIO(content))
    return data.getvalue()


def _geometry(size_mib, modern, journal, blocks_per_group):
    """Validate the bounded fixture geometry and return blocks/group and groups."""
    maximum = 512 if modern or journal else 128
    if not isinstance(size_mib, int) or not 8 <= size_mib <= maximum:
        raise ValueError(f'size_mib must be an integer from 8 through {maximum}')
    if blocks_per_group is not None:
        if not (modern or journal):
            raise ValueError('blocks_per_group requires modern=True or journal=True')
        if (type(blocks_per_group) is not int or not 1024 <= blocks_per_group <= 32768
                or blocks_per_group % 8):
            raise ValueError('blocks_per_group must be a multiple of 8 from 1024 through 32768')
    group_blocks = blocks_per_group if blocks_per_group is not None else 32768
    blocks = size_mib * 256
    groups = (blocks + group_blocks - 1) // group_blocks
    if groups > 4:
        raise ValueError('fixture geometry must have at most four block groups')
    return group_blocks, groups


def _check_generated_geometry(source, size_mib, group_blocks, groups):
    """Reject formatter geometry changes rather than silently producing a different image."""
    source.seek(1024)
    sb = source.read(1024)
    if len(sb) != 1024 or struct.unpack_from('<H', sb, 0x38)[0] != 0xef53:
        raise RuntimeError('formatter did not produce an ext4 superblock')
    blocks = struct.unpack_from('<I', sb, 0x04)[0]
    incompat = struct.unpack_from('<I', sb, 0x60)[0]
    if incompat & 0x80:
        blocks |= struct.unpack_from('<I', sb, 0x150)[0] << 32
    first = struct.unpack_from('<I', sb, 0x14)[0]
    log_block = struct.unpack_from('<I', sb, 0x18)[0]
    actual_bpg = struct.unpack_from('<I', sb, 0x20)[0]
    if (blocks != size_mib * 256 or first != 0 or log_block != 2 or actual_bpg != group_blocks
            or (blocks - first + actual_bpg - 1) // actual_bpg != groups):
        raise RuntimeError('formatter changed the requested filesystem geometry')


def create(output, size_mib=16, inodes=256, empty=False, busybox=None, boot=False, modern=False,
           journal=False, blocks_per_group=None, *, x86=False, native=None):
    """Create a new image exclusively; return its SHA-256. Never overwrite a file."""
    group_blocks, groups = _geometry(size_mib, modern, journal, blocks_per_group)
    if inodes not in ((256, 512, 4096) if modern or journal else (256, 512)):
        raise ValueError('inodes must be 256 or 512 (4096 also supported with modern=True or journal=True)')
    if empty and boot:
        raise ValueError('empty and boot are mutually exclusive')
    native = use_native(x86) if native is None else native
    features = JOURNAL_FEATURES if journal else MODERN_FEATURES if modern else FEATURES
    if native and (modern or journal):
        features = NATIVE_MODERN + (',has_journal' if journal else '')
    if busybox is None:
        busybox = X86['GUESTBIN'] / 'busybox' if x86 else BUSYBOX
    payload = _tar_input(empty, busybox, boot, x86=x86)
    output = Path(output)
    # Build elsewhere first, then exclusively create the requested output.
    with tempfile.NamedTemporaryFile() as generated:
        proc = subprocess.run(tools(_CREATE, size_mib * 1024 * 1024, inodes,
                                      UUID, features,
                                      'empty' if empty else 'populated',
                                      blocks_per_group if blocks_per_group is not None else 'default', native=native),
                              input=payload, stdout=generated, stderr=subprocess.PIPE)
        if proc.returncode:
            raise RuntimeError('fixture creation failed:\n' + proc.stderr.decode(errors='replace'))
        generated.flush()
        _check_generated_geometry(generated, size_mib, group_blocks, groups)
        check(generated.name, native=native)
        generated.seek(0)
        digest = hashlib.sha256()
        # Keep empty regions sparse on hosts that support file holes.
        # The digest covers every logical byte, including skipped zeros.
        zero = bytes(1024 * 1024)
        with output.open('xb') as target:
            while chunk := generated.read(len(zero)):
                digest.update(chunk)
                if chunk == zero:
                    target.seek(len(chunk), 1)
                else:
                    target.write(chunk)
            target.truncate()
    return digest.hexdigest()


def check(image, *, x86=False, native=None):
    """Run e2fsck -fn against a private copy and return its output or raise."""
    native = use_native(x86) if native is None else native
    with Path(image).open('rb') as source:
        source.seek(1024 + 0x3a)
        state = source.read(2)
        source.seek(1024 + 0x60)
        incompat = int.from_bytes(source.read(4), 'little')
        source.seek(0)
        copy = './image' if native else '/tmp/image'
        proc = subprocess.run(tools(_CHECK, copy, native=native), stdin=source, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT)
    output = proc.stdout.decode(errors='replace')
    if incompat & 0x4:
        raise RuntimeError(f'ext4 journal recovery required (incompat={incompat:#x}):\n{output}')
    if proc.returncode:
        raise RuntimeError(f'e2fsck failed (exit {proc.returncode}):\n{output}')
    # e2fsck -fn can exit zero while reporting stale counters after a
    # forced reboot. Require a clean superblock and the complete five
    # passes with no additional diagnostics in this pinned C locale.
    lines = output.strip().splitlines()
    if (state != b'\x01\x00' or len(lines) != 7 or not lines[0].startswith('e2fsck ')
            or not all(lines[n].startswith(f'Pass {n}: ') for n in range(1, 6))
            or not lines[-1].startswith(copy + ': ') or not lines[-1].endswith(' blocks')):
        raise RuntimeError(f'unclean ext4 image or unexpected e2fsck output (s_state={state.hex()}):\n{output}')
    return output


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    gen = sub.add_parser('create')
    gen.add_argument('output', type=Path)
    gen.add_argument('--size-mib', type=int, default=16)
    gen.add_argument('--blocks-per-group', type=int)
    gen.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    gen.add_argument('--modern', action='store_true')
    gen.add_argument('--journal', action='store_true', help='use modern features with an internal journal')
    choice = gen.add_mutually_exclusive_group()
    choice.add_argument('--empty', action='store_true')
    choice.add_argument('--boot', action='store_true')
    gen.add_argument('--busybox', type=Path)
    verify = sub.add_parser('check')
    verify.add_argument('image', type=Path)
    for mode in (gen, verify):
        mode.add_argument('--x86_64', action='store_true',
                          help='select the x86-64 profile with native e2fsprogs on Linux')
    args = parser.parse_args(argv)
    if args.command == 'create':
        if args.inodes == 4096 and not (args.modern or args.journal):
            parser.error('--inodes 4096 requires --modern or --journal')
        try:
            _geometry(args.size_mib, args.modern, args.journal, args.blocks_per_group)
        except ValueError as error:
            parser.error(str(error))
        print(create(args.output, size_mib=args.size_mib, inodes=args.inodes, empty=args.empty,
                     busybox=args.busybox, boot=args.boot, modern=args.modern, journal=args.journal,
                     blocks_per_group=args.blocks_per_group, x86=args.x86_64))
    else:
        print(check(args.image, x86=args.x86_64), end='')


if __name__ == '__main__':
    main()
