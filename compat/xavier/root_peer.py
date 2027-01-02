#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""One fixed HTTP download or TCP comparison from the specified Xavier."""

import argparse
import hashlib
import ipaddress
import socket
import time

SIZE = (2 << 20) + 137


def payload():
    # Distinct content at block boundaries, embedded zeroes and a partial tail.
    return bytes((i * 37 + (i >> 8) * 13 + (i >> 16) * 71) & 255 for i in range(SIZE))


def serve(host, board, receive):
    data = payload()
    digest = hashlib.sha256(data).hexdigest()
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        port = 18458 if receive else 18456
        listener.bind((host, port))
        listener.listen(1)
        print(f'ready port={port} bytes={len(data)} sha256={digest}', flush=True)
        end = time.monotonic() + 90
        while True:
            listener.settimeout(max(0.001, end - time.monotonic()))
            connection, peer = listener.accept()
            if peer[0] == board:
                break
            connection.close()
            if time.monotonic() >= end:
                raise TimeoutError('board connection')
        with connection:
            connection.settimeout(35)
            if receive:
                offset = 0
                while offset < SIZE:
                    piece = connection.recv(min(65536, SIZE - offset))
                    if not piece or piece != data[offset:offset + len(piece)]:
                        raise ValueError(f'missing or different data at offset {offset}')
                    offset += len(piece)
                line = f'verified {SIZE} bytes sha256={digest}'
                connection.sendall((line + '\n').encode('ascii'))
                print(line)
            else:
                headers = bytearray()
                while b'\r\n\r\n' not in headers:
                    chunk = connection.recv(1024)
                    if not chunk or len(headers) + len(chunk) > 4096:
                        raise ValueError('invalid request')
                    headers.extend(chunk)
                if headers.split(b'\r\n', 1)[0] not in (b'GET /disk HTTP/1.1', b'GET /disk HTTP/1.0'):
                    raise ValueError('expected GET /disk')
                connection.sendall(b'HTTP/1.0 200 OK\r\nContent-Type: application/octet-stream\r\n'
                                   b'Connection: close\r\nContent-Length: %d\r\n\r\n' % SIZE)
                connection.sendall(data)
                print(f'sent {SIZE} bytes')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('host', type=ipaddress.IPv4Address)
    parser.add_argument('board', type=ipaddress.IPv4Address)
    parser.add_argument('--receive', action='store_true')
    args = parser.parse_args()
    for ip in (args.host, args.board):
        if not 1 <= ip.packed[0] < 224:
            parser.error('expected two unicast addresses')
    serve(str(args.host), str(args.board), args.receive)
