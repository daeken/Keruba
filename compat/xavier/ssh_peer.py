#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""One authenticated test or HDMI session between the Studio and the Xavier."""
import argparse
import contextlib
import hashlib
import io
import ipaddress
import os
from pathlib import Path
import re
import resource
import select
import socket
import subprocess
import sys
import tarfile
import tempfile
import time

PORT = 18459
REMOTE = """set -eu
uname -a
id
cat /etc/alpine-release
cat /sys/devices/system/cpu/online
grep ' / ext4 rw,' /proc/mounts
cat /var/lib/xavier-ext4-marker
printf 'Keruba physical SSH OK\\n'
"""


def bundle(launcher, public, display=None, pointer=None, tide=None):
    """Only the public key and test executables cross the wire."""
    files = [('authorized_keys', 0o600, public), ('ssh-once', 0o700, launcher)]
    if display is not None:
        files.append(('display-capture', 0o700, display))
    if pointer is not None:
        if display is None:
            raise ValueError('the pixel pointer requires a display session')
        files.append(('keruba-seat-pixel', 0o700, pointer))
    if tide is not None:
        if pointer is None or len(tide) != 3:
            raise ValueError('Tide needs the pointer, client, shader and launcher')
        client, shader, script = tide
        files.extend([('tide-client', 0o700, client), ('tide.ptx', 0o600, shader),
                      ('play-tide', 0o700, script)])
    tar = io.BytesIO()
    with tarfile.open(fileobj=tar, mode='w') as archive:
        for name, mode, data in files:
            item = tarfile.TarInfo(name)
            item.size, item.mode = len(data), mode
            archive.addfile(item, io.BytesIO(data))
    return tar.getvalue()


def line(connection, end, limit):
    buf = bytearray()
    while end not in buf:
        data = connection.recv(4096)
        if not data or len(buf) + len(data) > limit:
            raise ValueError('truncated or excessive data')
        buf.extend(data)
    return bytes(buf)


def accept(server, board):
    connection, address = server.accept()
    if address[0] != board:
        connection.close()
        raise ValueError('unexpected peer')
    connection.settimeout(15)
    return connection


def exchange(args, data):
    with socket.socket() as server:
        server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        server.bind((args.host, PORT - 1))
        server.listen(1)
        server.settimeout(150)
        print(f'Bundle ready bytes={len(data)} sha256={hashlib.sha256(data).hexdigest()}', flush=True)
        with accept(server, args.board) as wire:
            header = line(wire, b'\r\n\r\n', 4096)
            if header.split(b'\r\n')[0] not in (b'GET /once HTTP/1.1', b'GET /once HTTP/1.0'):
                raise ValueError('expected GET /once')
            wire.sendall(b'HTTP/1.0 200 OK\r\nConnection: close\r\nContent-Length: %d\r\n\r\n' % len(data))
            wire.sendall(data)
        print('Bundle sent. Verify its digest over serial before extracting.', flush=True)
        with accept(server, args.board) as wire:
            host = line(wire, b'\n', 128)
    if (hashlib.sha256(host).hexdigest() != args.host_digest
            or not re.fullmatch(rb'ssh-ed25519 [A-Za-z0-9+/]{68}\n', host)):
        raise ValueError('host public key differs from serial console')
    return host


def round_trip(command, mode):
    from root_peer import payload

    expected = payload()
    path = '/var/lib/xavier-ssh.bin'
    remote = f'set -eu\nf={path}\n'
    if mode == 'save':
        remote += """umask 077
[ ! -e "$f" ]
p=$(mktemp /var/lib/ssh-payload.XXXXXX)
cat >"$p"
fsync "$p"
mv "$p" "$f"
sync
"""
    remote += 'cat "$f"\n'
    result = subprocess.run([*command, remote], input=expected if mode == 'save' else b'',
                            stdout=subprocess.PIPE, timeout=100, check=True)
    if result.stdout != expected:
        raise ValueError(f'unexpected SSH payload ({len(result.stdout)} bytes)')
    print(f'SSH {mode} verified {len(expected)} bytes sha256={hashlib.sha256(expected).hexdigest()}')


def terminal(command):
    prompt = b'keruba-ssh$ '
    steps = [b'stty rows 32 cols 96; stty size', b'tty', b'uname -a', b'cat /etc/alpine-release',
             b'whoami', b'cat /proc/$PPID/comm', b'cat /sys/devices/system/cpu/online',
             b"grep ' / ext4 ' /proc/mounts", b'cat /var/lib/xavier-ext4-marker', b'exit 23']
    command.append("PS1='keruba-ssh$ ' TERM=dumb HISTFILE=/dev/null exec /bin/sh -i")
    transcript = bytearray()
    phase = cursor = 0
    deadline = time.monotonic() + 40
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          env={**os.environ, 'TERM': 'dumb'}) as proc:
        try:
            while True:
                if not select.select([proc.stdout], [], [], max(0, deadline - time.monotonic()))[0]:
                    raise TimeoutError(f'terminal step {phase}')
                data = os.read(proc.stdout.fileno(), 4096)
                if not data:
                    break
                transcript.extend(data)
                if len(transcript) > 16384:
                    raise ValueError('unexpectedly long terminal output')
                if phase < len(steps) and prompt in transcript[cursor:]:
                    proc.stdin.write(steps[phase] + b'\n')
                    proc.stdin.flush()
                    cursor = len(transcript)
                    phase += 1
            status = proc.wait(timeout=max(0, deadline - time.monotonic()))
        finally:
            if proc.poll() is None:
                proc.kill()
            print(transcript.decode('ascii', errors='replace').replace('\r\n', '\n'), end='')
    lines = transcript.splitlines()
    required = [b'32 96', b'3.25.1', b'root', b'dropbear', b'0-3', b'keruba-xavier-ext4-persistence-v1']
    if (status != 23 or phase != len(steps) or not all(value in lines for value in required)
            or not any(re.fullmatch(rb'/dev/pts/\d+', value) for value in lines)
            or b'-keruba ' not in transcript or b' / ext4 rw,' not in transcript):
        raise ValueError(f'interactive shell differed (step {phase}, exit {status})')
    print('Interactive SSH verified, exit status 23')


def run(args, work):
    client, known = work / 'client', work / 'known_hosts'
    subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'keruba-test',
                    '-f', client], check=True, stdin=subprocess.DEVNULL, timeout=15)
    display = args.display.read_bytes() if args.display else None
    pointer = args.pointer.read_bytes() if args.pointer else None
    tide = [path.read_bytes() for path in args.tide] if args.tide else None
    data = bundle(args.launcher.read_bytes(), client.with_suffix('.pub').read_bytes(), display, pointer, tide)
    host = exchange(args, data)
    known.write_bytes(f'[{args.board}]:{PORT} '.encode() + host)
    print('Host public key matched serial digest', flush=True)
    options = ['BatchMode=yes', 'IdentitiesOnly=yes', 'IdentityAgent=none',
               'PreferredAuthentications=publickey', 'HostKeyAlgorithms=ssh-ed25519',
               'PubkeyAcceptedAlgorithms=ssh-ed25519', 'StrictHostKeyChecking=yes',
               f'UserKnownHostsFile={known}', 'GlobalKnownHostsFile=/dev/null',
               'VerifyHostKeyDNS=no', 'UpdateHostKeys=no', 'ClearAllForwardings=yes',
               'ForwardAgent=no', 'ConnectionAttempts=1', 'ConnectTimeout=12']
    command = ['ssh', '-tt' if args.pty else '-T', '-F', '/dev/null', '-b', args.host, '-p', str(PORT), '-i', client]
    command.extend('-o' + option for option in options)
    command.append('root@' + args.board)
    # The serial operator chains the inetd launcher after sending the public key.
    time.sleep(1)
    if args.pty:
        return terminal(command)
    if args.transfer:
        return round_trip(command, args.transfer)
    if args.display:
        # Only video travels over this SSH channel. The local serial port
        # remains the source of keyboard and pointer events.
        mode = '--console-half' if args.half else '--console'
        capture = ('exec /opt/zink/lib/ld-linux-aarch64.so.1 --inhibit-cache '
                   f'--library-path /opt/zink/lib /run/board/display-capture {mode} 14400')
        subprocess.run([*command, capture], stdin=subprocess.DEVNULL, check=True, timeout=2100)
        return
    if args.preview is not None:
        # The child inherits the original stdout pipe. Keep SSH diagnostics
        # and all setup messages off the binary Y4M channel.
        subprocess.run([*command, f'exec /opt/hdmi-view {args.preview}'],
                       stdin=subprocess.DEVNULL, timeout=90, check=True)
        return
    result = subprocess.run([*command, REMOTE], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            timeout=50, check=True)
    out = result.stdout
    if not all(s in out for s in [b'-keruba ', b'aarch64', b'uid=0', b'3.25.1\n', b'0-3\n',
                                  b' / ext4 rw,', b'keruba-xavier-ext4-persistence-v1\n']):
        raise ValueError('missing Alpine, CPU, kernel or NVMe evidence')
    if not out.endswith(b'Keruba physical SSH OK\n'):
        raise ValueError('incomplete SSH reply')
    print(out.decode('ascii'), end='')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', type=ipaddress.IPv4Address)
    parser.add_argument('board', type=ipaddress.IPv4Address)
    parser.add_argument('host_digest', help='SHA-256 of host.pub from the serial console')
    parser.add_argument('launcher', type=Path, help='AArch64 ssh-once executable')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--pty', action='store_true', help='run an interactive Alpine terminal')
    mode.add_argument('--transfer', choices=('save', 'read-back'),
                        help='save a new NVMe payload over SSH or verify it after reboot')
    mode.add_argument('--preview', type=int, metavar='N',
                      help='send 1 to 480 frames from /opt/hdmi-view to stdout')
    mode.add_argument('--display', type=Path, metavar='DISPLAY_CAPTURE',
                      help='send compressed HDMI until the local serial console ends')
    parser.add_argument('--half', action='store_true', help='send 960x540 with --display')
    parser.add_argument('--pointer', type=Path, help='optional serial controller with Wayland pointer support')
    parser.add_argument('--tide', nargs=3, type=Path, metavar=('CLIENT', 'PTX', 'LAUNCHER'),
                        help='also stage interactive Tide for a pointer display session')
    args = parser.parse_args()
    if args.tide and (not args.pointer or any(not p.is_file() or not 0 < p.stat().st_size <= 2 * 1024 * 1024
                                              for p in args.tide)):
        parser.error('--tide requires --pointer and three input files')
    if args.pointer and (not args.display or not args.pointer.is_file()
                         or not 0 < args.pointer.stat().st_size <= 2 * 1024 * 1024):
        parser.error('--pointer requires --display and a serial controller program')
    if args.half and not args.display:
        parser.error('--half requires --display')
    if args.display and (sys.stdout.isatty() or not args.display.is_file()
                         or not 0 < args.display.stat().st_size <= 2 * 1024 * 1024):
        parser.error('--display requires the capture program and a file or pipe for stdout')
    if args.preview is not None and (not 1 <= args.preview <= 480 or sys.stdout.isatty()):
        parser.error('--preview requires 1 to 480 frames and a file or pipe for stdout')
    if (args.host == args.board or not re.fullmatch(r'[0-9a-f]{64}', args.host_digest)
            or not all(1 <= ip.packed[0] < 224 for ip in (args.host, args.board))):
        parser.error('expected two distinct unicast addresses and a SHA-256 digest')
    args.host, args.board = str(args.host), str(args.board)
    os.umask(0o077)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    with tempfile.TemporaryDirectory(prefix='keruba-xavier-ssh-') as folder:
        with contextlib.redirect_stdout(sys.stderr if args.preview or args.display else sys.stdout):
            run(args, Path(folder))


if __name__ == '__main__':
    main()
