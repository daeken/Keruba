#!/usr/bin/env python3
"""Build and check disposable, unpartitioned ext4 images with offline e2fsprogs."""
import argparse
import hashlib
import io
import os
from pathlib import Path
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
ROOT = Path(__file__).resolve().parents[2]
BOOT_APPLETS = tuple('ash awk basename cat chmod chown clear cmp cp cut date dd diff dirname du echo env false find grep gunzip gzip head hexdump id kill ln ls mkdir mkfifo mknod mv nproc printf ps pwd readlink realpath rm rmdir sed seq sh sleep sort stat stty sync tail tar taskset tee test touch tr true truncate tty uname uniq uptime vi wc which whoami xargs mount umount df'.split())
UUID = '11111111-2222-4333-8444-555555555555'

_CREATE = r'''set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC
mkdir /work
cd /work
tar xf -
truncate -s "$1" image
mke2fs -q -F -t ext4 -b 4096 -I 256 -N "$2" -m 0 -U "$3" -E "hash_seed=$3,root_owner=0:0,nodiscard,lazy_itable_init=0" -O "$4" image
if [ "$5" = populated ]; then
  debugfs -w -f commands image >&2
fi
e2fsck -fn image >&2
cat image
'''
_CHECK = r'''set -eu
cat > /tmp/image
LC_ALL=C e2fsck -fn /tmp/image
'''
_COMMANDS = '''cd /
write /work/hello hello
mkdir etc
write /work/config etc/fixture.conf
ln hello hello-hardlink
set_inode_field hello links_count 2
symlink hello-link hello
mkdir bin
write /work/busybox bin/busybox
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


def _tar_input(empty, busybox, boot=False):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode='w') as archive:
        if not empty:
            executable = Path(busybox).read_bytes()
            if hashlib.sha256(executable).hexdigest() != BUSYBOX_SHA256:
                raise ValueError('busybox does not match the pinned SHA-256')
            payloads = [('hello', HELLO, 0o644),
                        ('config', b'keruba=ext4\n', 0o644),
                        ('commands', _COMMANDS.encode(), 0o644),
                        ('busybox', executable, 0o755)]
            if boot:
                payloads.extend([
                    ('inittab', (ROOT / 'compat/shell/inittab').read_bytes(), 0o644),
                    ('profile', (ROOT / 'compat/shell/profile').read_bytes(), 0o644),
                    ('passwd', b'root:x:0:0:root:/root:/bin/sh\n', 0o644),
                    ('group', b'root:x:0:\n', 0o644),
                ])
                commands = _COMMANDS + 'mkdir dev/pts\n' + ''.join(
                    f'symlink bin/{name} busybox\n' for name in BOOT_APPLETS if name != 'sh')
                commands += ''.join(f'write /work/{name} etc/{name}\n'
                                    for name in ('inittab', 'profile', 'passwd', 'group'))
                payloads = [(name, commands.encode() if name == 'commands' else content, mode)
                            for name, content, mode in payloads]
            for name, content, mode in payloads:
                info = tarfile.TarInfo(name)
                info.size, info.mode, info.mtime = len(content), mode, 0
                archive.addfile(info, io.BytesIO(content))
    return data.getvalue()


def create(output, size_mib=16, inodes=256, empty=False, busybox=BUSYBOX, boot=False, modern=False, journal=False):
    """Create a new image exclusively; return its SHA-256. Never overwrite a file."""
    if not isinstance(size_mib, int) or not 8 <= size_mib <= 128:
        raise ValueError('size_mib must be an integer from 8 through 128')
    if inodes not in ((256, 512, 4096) if modern or journal else (256, 512)):
        raise ValueError('inodes must be 256 or 512 (4096 also supported with modern=True or journal=True)')
    if empty and boot:
        raise ValueError('empty and boot are mutually exclusive')
    payload = _tar_input(empty, busybox, boot)
    output = Path(output)
    # Build elsewhere first, then exclusively create the requested output.
    with tempfile.NamedTemporaryFile() as generated:
        proc = subprocess.run(_docker(_CREATE, size_mib * 1024 * 1024, inodes,
                                      UUID, JOURNAL_FEATURES if journal else MODERN_FEATURES if modern else FEATURES,
                                      'empty' if empty else 'populated'),
                              input=payload, stdout=generated, stderr=subprocess.PIPE)
        if proc.returncode:
            raise RuntimeError('fixture creation failed:\n' + proc.stderr.decode(errors='replace'))
        generated.flush()
        check(generated.name)
        generated.seek(0)
        digest = hashlib.sha256()
        with output.open('xb') as target:
            while chunk := generated.read(1024 * 1024):
                digest.update(chunk)
                target.write(chunk)
    return digest.hexdigest()


def check(image):
    """Run e2fsck -fn against a container-side copy; return its output or raise."""
    with Path(image).open('rb') as source:
        source.seek(1024 + 0x3a)
        state = source.read(2)
        source.seek(1024 + 0x60)
        incompat = int.from_bytes(source.read(4), 'little')
        source.seek(0)
        proc = subprocess.run(_docker(_CHECK), stdin=source, stdout=subprocess.PIPE,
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
            or not lines[-1].startswith('/tmp/image: ') or not lines[-1].endswith(' blocks')):
        raise RuntimeError(f'unclean ext4 image or unexpected e2fsck output (s_state={state.hex()}):\n{output}')
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    gen = sub.add_parser('create')
    gen.add_argument('output', type=Path)
    gen.add_argument('--size-mib', type=int, default=16)
    gen.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    gen.add_argument('--modern', action='store_true')
    gen.add_argument('--journal', action='store_true', help='use modern features with an internal journal')
    choice = gen.add_mutually_exclusive_group()
    choice.add_argument('--empty', action='store_true')
    choice.add_argument('--boot', action='store_true')
    gen.add_argument('--busybox', type=Path, default=BUSYBOX)
    verify = sub.add_parser('check')
    verify.add_argument('image', type=Path)
    args = parser.parse_args()
    if args.command == 'create':
        if args.inodes == 4096 and not (args.modern or args.journal):
            parser.error('--inodes 4096 requires --modern or --journal')
        print(create(args.output, args.size_mib, args.inodes, args.empty, args.busybox, args.boot, modern=args.modern, journal=args.journal))
    else:
        print(check(args.image), end='')


if __name__ == '__main__':
    main()
