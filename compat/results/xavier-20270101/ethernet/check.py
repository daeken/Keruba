# SPDX-License-Identifier: MIT
"""Check the public Ethernet evidence, optionally against the private capture."""
import argparse
import datetime
import hashlib
import json
from pathlib import Path
import re
import struct

HERE = Path(__file__).resolve().parent
PIN = '24a45ff78ee9c90bcbc8e7c07e77d70bcdf8cdb51631abbbb9df9578997f5b82'
HELLO = b'Hello, Keruba! From your Mac Studio over Xavier Ethernet.\n'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def checked(file, row):
    data = file.read_bytes()
    require(len(data) == row['bytes'] and hashlib.sha256(data).hexdigest() == row['sha256'],
            f'changed file {file}')
    return data


def readable(data):
    """Address-free console. The two POST commands ended at the right margin."""
    text = data.decode('ascii').replace('\x1b[6n', '').replace('\r\r\n', '\n').replace('\r\n', '\n')
    text = re.sub(r'(?i)(?:[0-9a-f]{2}:){5}[0-9a-f]{2}', '[board MAC]', text)
    text = re.sub(r'(?<=addr:)\d+(?:\.\d+){3}', '[lease]', text)
    text = re.sub(r'(?<=Bcast:)\d+(?:\.\d+){3}', '[broadcast]', text)
    text = re.sub(r'\d+(?:\.\d+){3}(?=:18456| 18458)', '[Studio]', text)
    text = re.sub(r'keruba-alpine\$ busybox nc --help\n.*?(?=keruba-alpine\$ wget -qO- --post-file)',
                  '[Two BusyBox help screens omitted]\n', text, flags=re.S)
    return '\n'.join(row.rstrip() for row in text.split('\n')).encode('ascii')


def timeline(data):
    """Summarize the Studio's little-endian Ethernet pcap without addresses."""
    require(struct.unpack_from('<IHH', data) == (0xa1b2c3d4, 2, 4)
            and struct.unpack_from('<I', data, 20)[0] == 1, 'expected Ethernet pcap')
    offset = 24
    board = None
    rows = ['UTC\tsource\tframe_bytes\tevent']
    while offset < len(data):
        seconds, micros, size, original = struct.unpack_from('<IIII', data, offset)
        offset += 16
        frame = data[offset:offset + size]
        offset += size
        require(len(frame) == size == original and size >= 42, 'short frame')
        stamp = datetime.datetime.fromtimestamp(seconds, datetime.timezone.utc)
        when = stamp.strftime('%H:%M:%S') + f'.{micros:06d}'
        if board is None:
            board = frame[6:12]
        origin = 'Xavier' if frame[6:12] == board else 'Studio'
        if frame[12:14] == b'\x08\x06':
            require(frame[20:22] == b'\x00\x02', 'expected ARP reply')
            event = 'ARP reply'
        else:
            require(frame[12:15] == b'\x08\x00\x45', 'expected IPv4')
            ip_end = 14 + int.from_bytes(frame[16:18], 'big')
            require(34 <= ip_end <= size, 'invalid IPv4 size')
            if frame[23] == 17:
                require(frame[34:38] == b'\x00\x44\x00\x43', 'expected DHCP client')
                require(frame[70:76] == board and frame[278:282] == b'c\x82Sc', 'DHCP identity')
                require(frame[282:284] == b'5\x01', 'DHCP message type')
                event = {1: 'DHCP Discover', 3: 'DHCP Request'}[frame[284]]
            elif frame[23] == 1:
                require(frame[34] == 8 and origin == 'Studio', 'expected echo request')
                event = 'ICMP echo request'
            else:
                require(frame[23] == 6, 'expected TCP')
                body = frame[34 + (frame[46] >> 4) * 4:ip_end]
                if body.startswith(b'GET /keruba HTTP/1.1\r\n'):
                    event = 'HTTP GET /keruba'
                elif body.startswith(b'HTTP/1.0 200 OK\r\n'):
                    require(body.split(b'\r\n\r\n', 1)[1] == HELLO, 'different HTTP body')
                    event = 'HTTP 200, greeting'
                else:
                    require(not body, 'unrecognized payload')
                    event = 'TCP ' + {2: 'SYN', 18: 'SYN ACK', 16: 'ACK', 17: 'FIN ACK'}[frame[47]]
        rows.append(f'{when}\t{origin}\t{size}\t{event}')
    return ('\n'.join(rows) + '\n').encode('ascii')


def check(archive=None):
    raw = (HERE / 'record.json').read_bytes()
    require(hashlib.sha256(raw).hexdigest() == PIN, 'changed record')
    record = json.loads(raw)
    text = checked(HERE / 'console.txt', record['console'])
    packets = checked(HERE / 'packets.tsv', record['packets'])
    lines = packets.splitlines()[1:]
    require(len(lines) == 17 and b'DHCP Discover' in lines[0] and b'DHCP Request' in lines[1]
            and b'ARP reply' in lines[2] and b'HTTP GET /keruba' in lines[11]
            and b'HTTP 200, greeting' in lines[13], 'first packet record')
    payload = bytes((i * 97 + (i >> 9)) & 255 for i in range(131072))
    require(text.count(hashlib.sha256(payload).hexdigest().encode()) == 2, 'two binary downloads')
    for marker in [b'1000 Mb/s full duplex', b'Keruba eth0 DHCPv4 started', b'inet addr:[lease]',
                   HELLO, b'Mac Studio verified 131072 bytes', b'Mac Studio verified 177064 bytes',
                   b'Keruba EQOS rx=333 tx=301 dropped=0 tx_errors=0', b'stop=Ok(())',
                   b'Keruba power down']:
        require(text.count(marker) == 1, f'missing or repeated {marker!r}')
    require(text.count(b'storage ok bytes=') == 2, 'missing storage control')
    if archive:
        serial = checked(archive / 'first-serial.bin', record['output'])
        capture = checked(archive / 'first-wire.pcap', record['first_wire'])
        full = checked(archive / 'ethernet.pcap', record['ethernet.pcap'])
        require(full.startswith(capture), 'capture prefix changed')
        require(readable(serial) == text and timeline(capture) == packets, 'transcript changed')
        early = checked(archive / 'first-http.bin', record['first_http'])
        require(serial.startswith(early) and HELLO.strip() in early, 'different first session')
        trace = checked(archive / 'live-first.rx', record['raw'])
        require(trace[record['output']['start']:record['output']['end']] == serial, 'serial offsets')
        for suffix, key in [('Image', 'image'), ('elf', 'elf'), ('cpio', 'initrd')]:
            checked(archive / ('KerubaWire.' + suffix), record[key])
        print('Private wire, serial and boot files match the published record')
    print('Checked 17 captured frames, first HTTP greeting, transfer hashes and clean shutdown')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, help='private extracted archive directory')
    check(parser.parse_args().archive)
