#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Open a local SSH terminal on a fresh disposable Alpine disk."""
import argparse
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
DROPBEAR = Path.home() / 'keruba-oracle/dropbear/build-c'
LINUX = Path.home() / 'keruba-oracle' / REF.LINUX_VERSION / 'out/Image'


def require(condition, message):
    if not condition:
        raise ERROR(message)


def additions(authorized):
    pins = {name: sha for sha, name in
            (line.split() for line in (HERE.parent / 'dropbear/artifacts.sha256').read_text().splitlines())}
    for binary in ('dropbear', 'dropbearkey'):
        payload = (DROPBEAR / binary).read_bytes()
        require(hashlib.sha256(payload).hexdigest() == pins[binary], f'unexpected {binary} digest')
        yield 'sbin/' + binary, 0o755, payload
    for action in ('start', 'stop'):
        name = 'console.' + action
        yield 'etc/local.d/' + name, 0o755, (HERE / name).read_bytes()
    yield 'root/.ssh', 0o700, None
    yield 'root/.ssh/authorized_keys', 0o600, authorized + b'\n'


def make_disk(directory, authorized):
    """Keep only the temporary client public key in the guest filesystem."""
    source = BASE['stage'](BASE['CACHE'])
    archive = directory / 'alpine.tar.gz'
    with tarfile.open(fileobj=io.BytesIO(source), mode='r:gz') as src, \
         tarfile.open(archive, 'x:gz') as dst:
        names = set()
        for item in src:
            names.add(item.name.removeprefix('./').rstrip('/'))
            dst.addfile(item, src.extractfile(item) if item.isfile() else None)
        for name, mode, data in additions(authorized):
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
    BASE['MINI']['create_from_archive'](image, archive, SSH['sha'](archive), inittab=BASE['INITTAB'])
    archive.unlink()
    return image


def command(qemu, kernel, disk, port, cpus):
    # Use the same loopback-only user network, VirtIO RNG and disk command
    # line as the existing network and storage tests. No initrd.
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


def check_client(guest, cpus, system, timeout):
    env = SSH['HOST_ENV']
    release = REF.LINUX_VERSION if system == 'Linux' else '6.12.121-keruba'
    identity = f'Linux {release} aarch64'
    test = ('set -e; uname -srm; '
            'test "$(uname -s)" = "$(cat /proc/sys/kernel/ostype)"; '
            'test "$(uname -r)" = "$(cat /proc/sys/kernel/osrelease)"; '
            'test "$(uname -v)" = "$(cat /proc/sys/kernel/version)"; '
            'hostname; nproc; cat /etc/alpine-release; '
            'readlink /proc/1/exe; cat /run/openrc/softlevel; echo; '
            'echo alpine-pty >/root/ssh-test; apk --version; exit 37')
    expected = (f'{identity}\nalpine\n{cpus}\n3.25.1\n/bin/busybox\ndefault\n'
                'apk-tools 3.0.12-r0, compiled for aarch64.\n').encode()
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


def run(args, directory):
    qemu = SSH['tool']('qemu-system-aarch64')
    version = subprocess.check_output([qemu, '--version'], text=True).splitlines()[0]
    require(version.split()[:4] == ['QEMU', 'emulator', 'version', REF.QEMU_VERSION],
            'unexpected QEMU version')
    system = 'Linux' if args.linux else 'Keruba'
    count = '1 CPU' if args.cpus == 1 else f'{args.cpus} CPUs'
    print(f'Preparing disposable Alpine on {system} with {count}', flush=True)
    if args.linux:
        kernel = LINUX.resolve(strict=True)
        require(SSH['sha'](kernel) == REF.LINUX_IMAGE_SHA, 'unexpected Linux Image')
    elif args.kernel is None:
        kernel = CONSOLE['build_kernel'](disk=True)
    else:
        kernel = args.kernel.expanduser().resolve(strict=True)
    identity = SSH['generate_identity'](args, directory / 'client')
    authorized = SSH['key_line'](identity.with_suffix('.pub').read_bytes())
    disk = make_disk(directory, authorized)
    port = SSH['loopback_port']()
    argv = command(qemu, kernel, disk, port, args.cpus)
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
                status = check_client(guest, args.cpus, system, args.timeout)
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
    raw = serial.read_bytes()
    done = b'Keruba power down' if system == 'Keruba' else b'reboot: Power down'
    require(process.returncode == 0 and not errors.stat().st_size and done in raw
            and b'Alpine console stopped' in raw and b'[ !! ]' not in raw, 'incomplete guest shutdown')
    if not args.linux and args.cpus > 1:
        require(b'Keruba SMP outstanding_at_stop=0' in raw and
                f'Keruba SMP parked={args.cpus-1} '.encode() in raw, 'incomplete SMP shutdown')
    BASE['MINI']['EXT4']['check'](disk)
    print('Clean shutdown and filesystem check', flush=True)
    return status


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    boot = parser.add_mutually_exclusive_group()
    boot.add_argument('--kernel', type=Path, help='existing Keruba network and disk Image')
    boot.add_argument('--linux', action='store_true', help='use pinned AArch64 Linux as a reference')
    parser.add_argument('--check', action='store_true', help='exercise command and PTY instead of a login')
    parser.add_argument('--timeout', type=int, default=240, help='seconds per noninteractive operation')
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=4)
    parser.set_defaults(ssh_keygen='ssh-keygen')
    args = parser.parse_args()
    if not 1 <= args.timeout <= 900:
        parser.error('timeout must be between 1 and 900 seconds')
    if not args.check and not sys.stdin.isatty():
        parser.error('login requires a terminal, use --check for a batch test')
    try:
        with SSH['protected_session'](), SSH['private_directory'](prefix='keruba-alpine-') as directory:
            try:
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
