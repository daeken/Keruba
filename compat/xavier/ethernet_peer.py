#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""One-shot wired Ethernet acceptance peer for ethernet.c."""

import ipaddress
import select
import socket
import sys
import time

UDP_PORT = 18457
TCP_PORT = 18458
UDP_LENGTHS = (1, 61, 1472)
TCP_BYTES = 2 * 1024 * 1024
CHUNK = 16384
ACCEPT_SECONDS = 90
TRANSFER_SECONDS = 60


def ipv4(text):
    address = ipaddress.IPv4Address(text)
    if not 1 <= address.packed[0] < 224:
        raise ValueError("expected a numeric unicast IPv4 address")
    return str(address)


def pattern(offset, size, seed):
    return bytes(
        (position * 17 + (position >> 8) * 29 + (position >> 16) * 43 + seed) & 255
        for position in range(offset, offset + size)
    )


def remaining(deadline, stage):
    seconds = deadline - time.monotonic()
    if seconds <= 0:
        raise TimeoutError(f"{stage} deadline")
    return seconds


def accept_client(udp, listener, client_ip):
    deadline = time.monotonic() + ACCEPT_SECONDS
    expected = tuple(pattern(0, size, 25 + 7 * i) for i, size in enumerate(UDP_LENGTHS))
    replies = tuple(pattern(0, size, 129 + 7 * i) for i, size in enumerate(UDP_LENGTHS))
    udp_client = None
    completed = 0
    while True:
        ready, _, _ = select.select([udp, listener], [], [], remaining(deadline, "peer"))
        if udp in ready:
            try:
                data, address = udp.recvfrom(max(UDP_LENGTHS) + 1)
            except BlockingIOError:
                continue
            if address[0] == client_ip and (udp_client is None or udp_client == address):
                if len(data) not in UDP_LENGTHS:
                    raise ValueError("unexpected UDP request length")
                i = UDP_LENGTHS.index(len(data))
                if i > completed or data != expected[i]:
                    raise ValueError("unexpected UDP request sequence or payload")
                udp_client = address
                try:
                    sent = udp.sendto(replies[i], address)
                except BlockingIOError:
                    continue
                if sent != len(data):
                    raise OSError("short UDP reply")
                if i == completed:
                    completed += 1
                    print(f"udp bytes={len(data)} ok", flush=True)
        if listener in ready:
            try:
                connection, address = listener.accept()
            except BlockingIOError:
                continue
            if address[0] != client_ip:
                connection.close()
                continue
            if completed != len(UDP_LENGTHS):
                connection.close()
                raise ValueError("TCP connected before all UDP cases")
            return connection


def exchange(connection, upload, download, pause):
    start = time.monotonic()
    deadline = start + TRANSFER_SECONDS
    offset = 0
    next_pause = 0
    while offset < TCP_BYTES:
        # Exercise backpressure separately from Python's pattern generation.
        if pause and offset >= next_pause:
            time.sleep(0.080)
            next_pause += 256 * 1024
        connection.settimeout(remaining(deadline, "TCP receive"))
        data = connection.recv(min(CHUNK, TCP_BYTES - offset))
        if not data:
            raise ValueError("short TCP upload")
        if data != upload[offset:offset + len(data)]:
            raise ValueError(f"TCP upload payload mismatch in chunk at byte {offset}")
        offset += len(data)
    connection.settimeout(remaining(deadline, "TCP upload EOF"))
    if connection.recv(1):
        raise ValueError("extra TCP upload data")
    print(f"tcp received_bytes={offset} elapsed_ms={int((time.monotonic() - start) * 1000)} ok",
          flush=True)

    start = time.monotonic()
    deadline = start + TRANSFER_SECONDS
    for offset in range(0, TCP_BYTES, CHUNK):
        connection.settimeout(remaining(deadline, "TCP send"))
        connection.sendall(download[offset:offset + CHUNK])
    print(f"tcp sent_bytes={TCP_BYTES} elapsed_ms={int((time.monotonic() - start) * 1000)} ok",
          flush=True)


def main():
    pause = sys.argv[3:] == ["--pause-reads"]
    if len(sys.argv) != 3 and not pause:
        print("usage: ethernet_peer.py BIND_IPV4 CLIENT_IPV4 [--pause-reads]", file=sys.stderr)
        return 2
    try:
        bind_ip, client_ip = map(ipv4, sys.argv[1:3])
    except ValueError:
        print("ethernet-peer: expected two numeric unicast IPv4 addresses", file=sys.stderr)
        return 2

    try:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp, \
             socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            # Generate the reference streams outside the transfer timer.
            upload = pattern(0, TCP_BYTES, 55)
            download = pattern(0, TCP_BYTES, 178)
            listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            if pause:
                listener.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
                print("ethernet-peer pausing reads for 80 ms per 256 KiB", flush=True)
            udp.bind((bind_ip, UDP_PORT))
            listener.bind((bind_ip, TCP_PORT))
            listener.listen(1)
            udp.setblocking(False)
            listener.setblocking(False)
            print(f"ethernet-peer ready udp={UDP_PORT} tcp={TCP_PORT}", flush=True)
            with accept_client(udp, listener, client_ip) as connection:
                exchange(connection, upload, download, pause)
    except (OSError, ValueError) as error:
        message = str(error) if isinstance(error, (TimeoutError, ValueError)) else error.strerror
        print(f"ethernet-peer: {message or 'socket operation failed or timed out'}",
              file=sys.stderr)
        return 1
    print("ethernet-peer ok", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
