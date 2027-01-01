#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot a local Bash console under systemd on Ubuntu Base or Ubuntu Server."""
import argparse
import hashlib
import io
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
WORK = HERE.parents[1] / 'target/integration'
CONSOLE = runpy.run_path(str(HERE / 'console.py'))
SERVER = runpy.run_path(str(HERE / 'server.py'))
BASE, SMOKE = CONSOLE['BASE'], CONSOLE['SMOKE']
EXT4 = BASE['EXT4']
UUID = 'd409614c-6339-4391-8329-daf877b0f062'
DISK_SHA = 'f36c4f0f49fd1049ccd06b70b4a5eceba4f417cd21be417f30eb84105c72e1e7'

# Select the local console without changing the Server image's default
# target or activating its network provisioning and login services.
CLOUD_OPTIONS = (
    'systemd.unit=keruba-console.target systemd.getty_auto=no cloud-init=disabled '
    'systemd.mask=ssh.socket systemd.mask=ssh.service systemd.mask=sshd.service '
    'systemd.mask=sshd@.service systemd.mask=sshd-keygen.service '
    # The serial-only virt machine exposes one raw disk and no local keyboard.
    'systemd.mask=multipathd.service systemd.mask=multipathd.socket '
    'systemd.mask=dm-event.socket systemd.mask=lvm2-monitor.service systemd.mask=keyboard-setup.service '
    'systemd.mask=systemd-resolved.service systemd.mask=systemd-resolved-monitor.socket '
    'systemd.mask=systemd-resolved-varlink.socket systemd.mask=netplan-configure.service '
    'systemd.mask=finalrd.service systemd.mask=dracut-shutdown.service '
    'systemd.mask=update-notifier-download.timer systemd.mask=update-notifier-download.service'
)


# No interface is provisioned in the local cloud console. Linux otherwise
# starts an unrelated wait-online job which times out after the shell opens.
OFFLINE_CONSOLE = 'systemd.mask=systemd-networkd-wait-online.service'


def command(qemu, kernel, disk, cpus, *, cloud=False, legacy=False):
    argv = SERVER['command'](CONSOLE, qemu, kernel, disk, cpus)
    if cloud:
        argv[argv.index('-append') + 1] += ' ' + CLOUD_OPTIONS
        if not legacy:
            argv[argv.index('-append') + 1] += ' ' + OFFLINE_CONSOLE
    return argv


# Preserve the Base directories' mtimes when adding files below them. The
# pinned tar payload has no newline in directory names.
_OVERLAY_ROOT = r'''
find root -type d -printf '%T@ %p\n' > base-dirs
tar --numeric-owner --same-owner --same-permissions --keep-old-files -xf overlay.tar -C root
while IFS=' ' read -r mtime path; do
    touch -m -d "@$mtime" "$path"
done < base-dirs
'''


def _overlay(base_members, source, destination, *, files=SERVER['FILES'],
             lib_dir=SERVER['LIB_DIR'], libraries=SERVER['LIBRARIES']):
    expected = SERVER['_selected_paths'](files, lib_dir)
    seen = set()
    with (tarfile.open(fileobj=source, mode='r|xz') as server,
          tarfile.open(fileobj=destination, mode='w') as overlay):
        for member in server:
            name = member.name
            if name not in expected and not SERVER['_library'](name, lib_dir, libraries):
                continue
            if name in seen:
                raise ValueError(f'duplicate Ubuntu Server entry {name}')
            seen.add(name)
            if name in base_members:
                continue
            if not (member.isdir() or member.isfile() or member.issym() or member.islnk()):
                raise ValueError(f'unsupported Ubuntu Server entry {name}')
            overlay.addfile(member, server.extractfile(member) if member.isfile() else None)
        if missing := expected - seen:
            raise ValueError('missing Ubuntu Server entries: ' + ', '.join(sorted(missing)))

        directory = 'etc/systemd/system'
        units = ('keruba-console.target', 'keruba-console.service')
        default = f'{directory}/default.target'
        additions = {default, *(f'{directory}/{unit}' for unit in units)}
        if additions & (base_members | seen):
            raise ValueError('local console units conflict with Ubuntu archive entries')
        for unit in units:
            SERVER['_add_file'](overlay, f'{directory}/{unit}', (HERE / unit).read_bytes(), 0o644)
        link = tarfile.TarInfo(default)
        link.type, link.linkname, link.mtime = tarfile.SYMTYPE, units[0], SERVER['EPOCH']
        overlay.addfile(link)


def _payload(destination, base_archive, server_archive, scratch, *, base_sha=None,
             server_sha=SERVER['SHA256'], overlay_builder=_overlay):
    ubuntu = BASE['ALPINE']['_verified_archive'](
        base_archive, BASE['SHA256'] if base_sha is None else base_sha)
    with tarfile.open(fileobj=io.BytesIO(ubuntu), mode='r:gz') as base:
        base_members = {member.name.removeprefix('./') for member in base}
    with (Path(server_archive).expanduser().open('rb') as source,
          tempfile.TemporaryFile(dir=scratch) as overlay):
        SERVER['_verify'](source, expected=server_sha)
        source.seek(0)
        overlay_builder(base_members, source, overlay)
        with tarfile.open(fileobj=destination, mode='w') as payload:
            for name, data in (('archive.tar.gz', io.BytesIO(ubuntu)), ('overlay.tar', overlay)):
                size = data.seek(0, os.SEEK_END)
                data.seek(0)
                entry = tarfile.TarInfo(name)
                entry.size = size
                payload.addfile(entry, data)
    destination.seek(0)


def _publish(source, output):
    """Publish an exactly pinned sparse disk exclusively."""
    digest = hashlib.sha256()
    zero = bytes(1 << 20)
    with tempfile.NamedTemporaryFile(dir=output.parent) as sparse:
        while chunk := source.read(len(zero)):
            digest.update(chunk)
            if chunk == zero:
                sparse.seek(len(chunk), os.SEEK_CUR)
            else:
                sparse.write(chunk)
        actual = digest.hexdigest()
        if actual != DISK_SHA:
            raise ValueError(f'expected the pristine Ubuntu systemd console disk, got SHA-256 {actual}')
        sparse.truncate()
        sparse.flush()
        os.link(sparse.name, output)
    return actual


def create(output, base_archive=BASE['ARCHIVE'], server_archive=SERVER['ARCHIVE']):
    """Create a journaled ext4 image offline from the verified local archives."""
    output = Path(output).expanduser()
    if output.exists() or output.is_symlink():
        raise FileExistsError(output)
    with (tempfile.TemporaryFile(dir=output.parent) as payload,
          tempfile.NamedTemporaryFile(dir=output.parent) as image):
        _payload(payload, base_archive, server_archive, output.parent)
        size, inodes = BASE['SIZE_MIB'], BASE['INODES']
        script = BASE['_POPULATE_ROOT'] + _OVERLAY_ROOT + BASE['_FORMAT']
        command = EXT4['tools'](script, size << 20, inodes, UUID)
        result = subprocess.run(command, stdin=payload, stdout=image, stderr=subprocess.PIPE)
        if result.returncode:
            raise RuntimeError('formatter failed:\n' + result.stderr.decode(errors='replace'))
        image.flush()
        EXT4['_check_generated_geometry'](image, size, 32768, 2)
        image.seek(1024)
        if int.from_bytes(image.read(4), 'little') != inodes:
            raise RuntimeError('formatter changed the requested inode count')
        image.seek(1024 + 0x5c)
        if not int.from_bytes(image.read(4), 'little') & 0x4:
            raise RuntimeError('formatter did not create the journal')
        EXT4['check'](image.name)
        image.seek(0)
        return _publish(image, output)


def prepare_disk(output, source=None):
    if source is None:
        return create(output)
    with Path(source).expanduser().open('rb') as original:
        return _publish(original, Path(output))


def run(args):
    if args.disk_dir is not None:
        if args.writable is not None:
            raise ValueError('--disk-dir selects a disposable disk and cannot be used with --writable')
        # Do not recreate a missing mount point or fall back to the checkout.
        work = args.disk_dir.expanduser().resolve(strict=True)
        if not work.is_dir():
            raise ValueError(f'expected a directory for the temporary disk: {work}')
    else:
        work = WORK
    qemu = CONSOLE['qemu_binary'](args.qemu)
    if args.linux:
        kernel = CONSOLE['linux_image']()
    elif args.cloud:
        kernel = CONSOLE['keruba_image'](args.kernel, server_root=True)
    else:
        kernel = CONSOLE['keruba_image'](args.kernel)

    def launch(disk):
        bridge = CONSOLE['DISK']['SHELL']['bridge']
        return bridge(command(qemu, kernel, disk, args.cpus, cloud=args.cloud), prompts=(CONSOLE['PROMPT'],))

    if args.writable is not None:
        disk = args.writable.expanduser().resolve(strict=True)
        if not disk.is_file():
            raise ValueError(f'expected a writable Ubuntu systemd console image file: {disk}')
        print(f'Opening a local root shell. Changes will persist in {disk}.', file=sys.stderr)
        return launch(disk)
    if args.disk_dir is None:
        work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work, prefix='keruba-systemd-console-') as staging:
        disk = Path(staging) / 'root.img'
        prepare = runpy.run_path(str(HERE / 'cloud.py'))['prepare_disk'] if args.cloud else prepare_disk
        prepare(disk, args.disk)
        print('Opening a local root shell. This guest disk is discarded on exit.', file=sys.stderr)
        return launch(disk)


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    sub = cli.add_subparsers(dest='action', required=True)
    build = sub.add_parser('create', help='build the pinned Ubuntu systemd console image offline')
    build.add_argument('output', type=Path)
    boot = sub.add_parser('run', help='open a serial root Bash shell')
    for parser in (build, boot):
        parser.add_argument('--cloud', action='store_true',
                            help='use the entire Ubuntu Server cloud root instead of Base with selected Server files')
    kernel = boot.add_mutually_exclusive_group()
    kernel.add_argument('--kernel', type=Path, help='prebuilt network Keruba Image with --large-root or --server-root for --cloud')
    kernel.add_argument('--linux', action='store_true', help='boot the pinned Linux reference')
    disks = boot.add_mutually_exclusive_group()
    disks.add_argument('--disk', type=Path, help='pristine image to copy (default: build offline)')
    disks.add_argument('--writable', type=Path, help='boot and modify an existing systemd console image in place')
    boot.add_argument('--disk-dir', type=Path,
                      help='existing directory for the temporary disk (default: target/integration)')
    boot.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    boot.add_argument('--qemu', default='qemu-system-aarch64')
    args = cli.parse_args(argv)
    try:
        if args.action == 'create':
            build_disk = runpy.run_path(str(HERE / 'cloud.py'))['create'] if args.cloud else create
            print(build_disk(args.output), args.output)
            return 0
        return run(args)
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, subprocess.SubprocessError) as exc:
        cli.exit(1, f'Ubuntu systemd console failed: {exc}\n')


if __name__ == '__main__':
    sys.exit(main())
