#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Open a local SSH terminal on a fresh disposable Alpine disk."""
import argparse
from functools import partial
import hashlib
import io
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tarfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = runpy.run_path(str(HERE / 'base.py'))
DISK = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
CONSOLE = runpy.run_path(str(ROOT / 'scripts/linux_ssh.py'))
SSH = CONSOLE['DRIVER']
REF = DISK['REF']
ERROR = SSH['RunError']
disk_shutdown_error = runpy.run_path(str(HERE.parent / 'disk_shutdown.py'))['disk_shutdown_error']
DROPBEAR = Path.home() / 'keruba-oracle/dropbear/build-c'
PINS = HERE.parent / 'dropbear/artifacts.sha256'
LINUX = Path.home() / 'keruba-oracle' / REF.LINUX_VERSION / 'out/Image'


def require(condition, message):
    if not condition:
        raise ERROR(message)


def additions(authorized, *, dropbear=DROPBEAR, pin_file=PINS):
    pins = {name: sha for sha, name in (line.split() for line in pin_file.read_text().splitlines())}
    for binary in ('dropbear', 'dropbearkey'):
        payload = (dropbear / binary).read_bytes()
        require(hashlib.sha256(payload).hexdigest() == pins[binary], f'unexpected {binary} digest')
        yield 'sbin/' + binary, 0o755, payload
    for action in ('start', 'stop'):
        name = 'console.' + action
        yield 'etc/local.d/' + name, 0o755, (HERE / name).read_bytes()
    yield 'root/.ssh', 0o700, None
    yield 'root/.ssh/authorized_keys', 0o600, authorized + b'\n' if authorized else b''


def make_disk(directory, authorized, *, stage=BASE['stage'], cache=BASE['CACHE'],
              format_archive=partial(BASE['MINI']['create_from_archive'], inittab=BASE['INITTAB']),
              guest_files=additions):
    """Keep only the temporary client public key in the guest filesystem."""
    source = stage(cache)
    archive = directory / 'alpine.tar.gz'
    with tarfile.open(fileobj=io.BytesIO(source), mode='r:gz') as src, \
         tarfile.open(archive, 'x:gz') as dst:
        names = set()
        for item in src:
            names.add(item.name.removeprefix('./').rstrip('/'))
            dst.addfile(item, src.extractfile(item) if item.isfile() else None)
        for name, mode, data in guest_files(authorized):
            require(name not in names, 'unexpected file in Alpine base: ' + name)
            entry = tarfile.TarInfo('./' + name)
            entry.mode, entry.mtime = mode, 1700000000
            if data is None:
                entry.type = tarfile.DIRTYPE
                dst.addfile(entry)
            else:
                entry.size = len(data)
                dst.addfile(entry, io.BytesIO(data))
    image = directory / 'root.img'
    format_archive(image, archive, SSH['sha'](archive))
    archive.unlink()
    return image


def command(qemu, kernel, disk, port, cpus, *, x86=False, accel=None):
    # Use the same loopback-only user network, VirtIO RNG and disk command
    # line as the existing network and storage tests. No initrd.
    if x86:
        profile = DISK['X86']
        argv = profile['qemu_command'](qemu, kernel, None, cpus=cpus, disk=disk, root=True, network=True,
                                     port=port, accel=accel or profile['DEFAULT_ACCEL'])
        return [*argv, '-rtc', 'base=2025-01-01T00:00:00,clock=vm']
    argv = DISK['fixture_command'](qemu, kernel, None, disk, cpus=cpus, root=True)
    net = SSH['qemu_command'](qemu, kernel, '', None, port, cpus=cpus)
    start = argv.index('-nic')
    argv[start:start+2] = net[net.index('-netdev'):net.index('-kernel')]
    return argv


def ready(process, serial, timeout):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        require(process.poll() is None, 'guest exited before login')
        raw = serial.read_bytes()
        require(len(raw) < 1024 * 1024, 'unexpected serial volume')
        if b'alpine:~# ' in raw:
            require(b'Alpine console ready' in raw, 'OpenRC did not start the console')
            return SSH['key_line'](raw)
        try:
            process.wait(timeout=0.1)
        except subprocess.TimeoutExpired:
            pass
    raise ERROR('timed out waiting for the OpenRC boot')


def check_client(guest, cpus, system, timeout, *, arch='aarch64'):
    env = SSH['HOST_ENV']
    release = REF.LINUX_VERSION if system == 'Linux' else '6.12.121-keruba'
    identity = f'Linux {release} {arch}'
    test = ('set -e; uname -srm; '
            'test "$(uname -s)" = "$(cat /proc/sys/kernel/ostype)"; '
            'test "$(uname -r)" = "$(cat /proc/sys/kernel/osrelease)"; '
            'test "$(uname -v)" = "$(cat /proc/sys/kernel/version)"; '
            'hostname; nproc; cat /etc/alpine-release; '
            'readlink /proc/1/exe; cat /run/openrc/softlevel; echo; '
            'echo alpine-pty >/root/ssh-test; apk --version; exit 37')
    expected = (f'{identity}\nalpine\n{cpus}\n3.25.1\n/bin/busybox\ndefault\n'
                f'apk-tools 3.0.12-r0, compiled for {arch}.\n').encode()
    result = subprocess.run(guest.command(test), input=b'', capture_output=True, env=env, timeout=timeout)
    require(result.returncode == 37 and result.stdout == expected and not result.stderr,
            f'command status {result.returncode}, stdout {result.stdout!r}, stderr {result.stderr!r}')
    tty = 'set -e; uname -srm; tty; cat /root/ssh-test; exit 0'
    # Closing stdin as soon as ssh starts would hang up the guest PTY before
    # its child can acquire a controlling terminal. Hold it open until exit.
    reader, writer = os.pipe()
    try:
        pty = subprocess.run(guest.command(tty, pty=True), stdin=reader, capture_output=True,
                             env={**env, 'TERM': 'dumb'}, timeout=timeout)
    finally:
        os.close(reader)
        os.close(writer)
    expected_pty = f'{identity}\r\n/dev/pts/0\r\nalpine-pty\r\n'.encode()
    require(pty.returncode == 0 and pty.stdout == expected_pty and not pty.stderr,
            f'PTY status {pty.returncode}, stdout {pty.stdout!r}, stderr {pty.stderr!r}')
    print('PASS command, exit 37 and /dev/pts/0', flush=True)
    return 0


def check_shutdown(raw, system, cpus, qemu_status, stderr_size):
    error = disk_shutdown_error(raw)
    require(error is None, error)
    done = b'Keruba power down' if system == 'Keruba' else b'reboot: Power down'
    require(qemu_status == 0 and not stderr_size and done in raw
            and b'Alpine console stopped' in raw and b'[ !! ]' not in raw, 'incomplete guest shutdown')
    if system == 'Keruba' and cpus > 1:
        require(b'Keruba SMP outstanding_at_stop=0' in raw and
                f'Keruba SMP parked={cpus-1} '.encode() in raw, 'incomplete SMP shutdown')


def run(args, directory, *, x86=False, make_image=make_disk):
    profile = DISK['X86']
    qemu = SSH['tool'](args.qemu if x86 else 'qemu-system-aarch64')
    if not x86:
        version = subprocess.check_output([qemu, '--version'], text=True).splitlines()[0]
        require(version.split()[:4] == ['QEMU', 'emulator', 'version', REF.QEMU_VERSION],
                'unexpected QEMU version')
    system = 'Linux' if args.linux else 'Keruba'
    count = '1 CPU' if args.cpus == 1 else f'{args.cpus} CPUs'
    print(f'Preparing disposable Alpine on {system} with {count}', flush=True)
    if args.linux:
        kernel = (args.linux_image if x86 else LINUX).expanduser().resolve(strict=True)
        expected = profile['LINUX_SHA'] if x86 else REF.LINUX_IMAGE_SHA
        require(SSH['sha'](kernel) == expected, 'unexpected Linux Image')
    elif args.kernel is None:
        kernel = CONSOLE['build_kernel'](disk=True, x86=x86)
    else:
        kernel = args.kernel.expanduser().resolve(strict=True)
    identity = SSH['generate_identity'](args, directory / 'client')
    authorized = SSH['key_line'](identity.with_suffix('.pub').read_bytes())
    disk = make_image(directory, authorized)
    port = SSH['loopback_port']()
    argv = command(qemu, kernel, disk, port, args.cpus, x86=x86, accel=args.accel if x86 else None)
    serial = directory / 'serial.log'
    errors = directory / 'qemu-stderr.log'
    known = directory / 'known_hosts'
    print('Booting the disk and waiting for OpenRC', flush=True)
    with serial.open('xb') as log, errors.open('xb') as err, subprocess.Popen(
        argv, stdin=subprocess.PIPE, stdout=log, stderr=err,
        cwd=directory, env=SSH['HOST_ENV'], start_new_session=True,
    ) as process:
        try:
            public = ready(process, serial, args.timeout)
            SSH['write_private'](known, f'[127.0.0.1]:{port} '.encode() + public + b'\n')
            guest = SSH['Guest'](process, SSH['tool']('ssh'), port, identity, known, None, None)
            if args.check:
                status = check_client(guest, args.cpus, system, args.timeout, arch='x86_64' if x86 else 'aarch64')
            else:
                print('Opening the local guest. This disk is discarded on exit.', flush=True)
                remote = guest.command('cd /root && exec /bin/sh -l', pty=True)
                remote[1:1] = ['-e', 'none']
                status = CONSOLE['terminal_session'](remote, sys.stdin.fileno())
            process.stdin.write(b'exit\n')
            process.stdin.flush()
            process.wait(timeout=args.timeout)
        finally:
            with SSH['finish_cleanup']():
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(timeout=3)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()
    check_shutdown(serial.read_bytes(), system, args.cpus, process.returncode, errors.stat().st_size)
    BASE['MINI']['EXT4']['check'](disk, x86=x86)
    print('Clean shutdown and filesystem check', flush=True)
    return status


def main(*, x86=False, make_image=make_disk, cache=BASE['CACHE'], create_template=None):
    parser = argparse.ArgumentParser(description=__doc__)
    boot = parser.add_mutually_exclusive_group()
    boot.add_argument('--kernel', type=Path, help='existing Keruba network and disk kernel')
    boot.add_argument('--linux', action='store_true', help='use pinned Linux as a reference')
    parser.add_argument('--check', action='store_true', help='exercise command and PTY instead of a login')
    parser.add_argument('--timeout', type=int, default=240, help='seconds per noninteractive operation')
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=4)
    if x86:
        profile = DISK['X86']
        parser.add_argument('--cache', default=cache, type=Path)
        parser.add_argument('--guestbin', default=profile['GUESTBIN'], type=Path)
        parser.add_argument('--linux-image', type=Path, help='pinned reference bzImage for --linux')
        parser.add_argument('--qemu', default=profile['DEFAULT_QEMU'])
        parser.add_argument('--accel', choices=('kvm', 'tcg'), default=profile['DEFAULT_ACCEL'])
        disk = parser.add_mutually_exclusive_group()
        disk.add_argument('--disk', type=Path, help='copy a pristine SSH template without staging packages')
        disk.add_argument('--create-disk', type=Path, help='create a keyless SSH template and exit')
    parser.set_defaults(ssh_keygen='ssh-keygen')
    args = parser.parse_args()
    if x86 and args.create_disk:
        try:
            create_template(args.create_disk.expanduser(), cache=args.cache, dropbear=args.guestbin.expanduser())
        except (ERROR, OSError, subprocess.SubprocessError, RuntimeError, ValueError) as exc:
            print(f'Alpine console failed: {exc}', file=sys.stderr)
            return 1
        return 0
    if x86 and args.linux_image is None:
        args.linux_image = args.guestbin / 'bzImage'
    elif x86 and not args.linux:
        parser.error('--linux-image requires --linux')
    if not 1 <= args.timeout <= 900:
        parser.error('timeout must be between 1 and 900 seconds')
    if not args.check and not sys.stdin.isatty():
        parser.error('login requires a terminal, use --check for a batch test')
    try:
        with SSH['protected_session'](), SSH['private_directory'](prefix='keruba-alpine-') as directory:
            try:
                if x86:
                    image = partial(make_image, cache=args.cache, dropbear=args.guestbin.expanduser(),
                                    template=args.disk)
                    return run(args, directory, x86=True, make_image=image)
                return run(args, directory)
            except (ERROR, OSError, subprocess.SubprocessError, RuntimeError):
                CONSOLE['print_boot_tail'](directory)
                raise
    except SSH['Interrupted'] as exc:
        return 128 + exc.signum
    except (ERROR, OSError, subprocess.SubprocessError, RuntimeError, ValueError) as exc:
        print(f'Alpine console failed: {exc}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
