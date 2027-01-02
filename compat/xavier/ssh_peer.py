#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""One authenticated SSH smoke test between the Studio and the Xavier."""
import argparse
import hashlib
import io
import ipaddress
import os
from pathlib import Path
import re
import resource
import socket
import subprocess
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


def bundle(launcher, public):
    """Only a public key and a static test executable cross the wire."""
    tar = io.BytesIO()
    with tarfile.open(fileobj=tar, mode='w') as archive:
        for name, mode, data in [('authorized_keys', 0o600, public), ('ssh-once', 0o700, launcher)]:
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


def run(args, work):
    client, known = work / 'client', work / 'known_hosts'
    subprocess.run(['ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-C', 'keruba-test',
                    '-f', client], check=True, stdin=subprocess.DEVNULL, timeout=15)
    data = bundle(args.launcher.read_bytes(), client.with_suffix('.pub').read_bytes())
    host = exchange(args, data)
    known.write_bytes(f'[{args.board}]:{PORT} '.encode() + host)
    print('Host public key matched serial digest', flush=True)
    options = ['BatchMode=yes', 'IdentitiesOnly=yes', 'IdentityAgent=none',
               'PreferredAuthentications=publickey', 'HostKeyAlgorithms=ssh-ed25519',
               'PubkeyAcceptedAlgorithms=ssh-ed25519', 'StrictHostKeyChecking=yes',
               f'UserKnownHostsFile={known}', 'GlobalKnownHostsFile=/dev/null',
               'VerifyHostKeyDNS=no', 'UpdateHostKeys=no', 'ClearAllForwardings=yes',
               'ForwardAgent=no', 'ConnectionAttempts=1', 'ConnectTimeout=12']
    command = ['ssh', '-T', '-F', '/dev/null', '-b', args.host, '-p', str(PORT), '-i', client]
    command.extend('-o' + option for option in options)
    command.extend(['root@' + args.board, REMOTE])
    # The serial operator chains the inetd launcher after sending the public key.
    time.sleep(1)
    result = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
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
    args = parser.parse_args()
    if (args.host == args.board or not re.fullmatch(r'[0-9a-f]{64}', args.host_digest)
            or not all(1 <= ip.packed[0] < 224 for ip in (args.host, args.board))):
        parser.error('expected two distinct unicast addresses and a SHA-256 digest')
    args.host, args.board = str(args.host), str(args.board)
    os.umask(0o077)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    with tempfile.TemporaryDirectory(prefix='keruba-xavier-ssh-') as folder:
        run(args, Path(folder))


if __name__ == '__main__':
    main()
