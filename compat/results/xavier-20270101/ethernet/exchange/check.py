# SPDX-License-Identifier: MIT
"""Check the public wired exchange record, optionally replaying private inputs."""

import argparse
from collections import defaultdict
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
from struct import unpack

HERE = Path(__file__).resolve().parent
PIN = '882284e35cd8f960e79ad4862ee2c248238f90e9d735bcccfacd6c83e8f01040'
UDP = (1, 61, 1472)
TCP_BYTES = 2 * 1024 * 1024
RUNS = {
    'exchange': (
        ('wired58-one', 'original peer, timeout'),
        ('wired58-fast', 'precomputed peer'),
        ('wired58-two', 'original peer, retry'),
    ),
    'flow': (
        ('wired59-slow', 'original peer'),
        ('wired59-pause1', 'precomputed peer, paused reads'),
        ('wired59-fast1', 'precomputed peer'),
        ('wired59-pause2', 'precomputed peer, paused reads'),
        ('wired59-both', 'precomputed peer, concurrent storage reads'),
    ),
}
PEERS = {
    'exchange': ('ethernet-peer58.py', 'ethernet-peer58b.py'),
    'flow': ('ethernet-peer58.py', 'ethernet-peer59.py'),
}
REVISIONS = {
    'exchange': 'a9515a4fbab8353e743e87a5fa92e0d4ca665da9',
    'flow': 'de77202d960dfdf972cbf10acc448cde8b025cb7',
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open('rb') as source:
        return {
            'bytes': path.stat().st_size,
            'sha256': hashlib.file_digest(source, 'sha256').hexdigest(),
        }


def checked(directory, files):
    for name, expected in files.items():
        require(digest(directory / name) == expected, f'changed file {name}')


def stamp(ts):
    seconds, micros = divmod(ts, 1_000_000)
    return datetime.fromtimestamp(seconds, timezone.utc).strftime('%Y-%m-%dT%H:%M:%S') + f'.{micros:06d}Z'


def frames(path):
    with path.open('rb') as source:
        header = source.read(24)
        require(len(header) == 24 and unpack('<IHH', header[:8]) == (0xa1b2c3d4, 2, 4)
                and unpack('<I', header[20:24]) == (1,), 'expected microsecond Ethernet pcap')
        for header in iter(lambda: source.read(16), b''):
            require(len(header) == 16, 'short pcap header')
            seconds, micros, size, original = unpack('<IIII', header)
            frame = source.read(size)
            require(micros < 1_000_000 and len(frame) == size == original and size >= 14,
                    'truncated Ethernet record')
            yield seconds * 1_000_000 + micros, frame


def packets(path):
    streams, udp, ping, arp = {}, [], [], []
    board = None
    for ts, frame in frames(path):
        if frame[12:14] == b'\x08\x06':
            require(len(frame) >= 42, 'short ARP')
            arp.append((ts, frame[28:32], frame[21]))
            continue
        if frame[12:14] != b'\x08\x00':
            continue
        ip = frame[14:]
        require(len(ip) >= 20 and ip[0] >> 4 == 4, 'short IPv4 header')
        ih = (ip[0] & 15) * 4
        end = int.from_bytes(ip[2:4], 'big')
        require(20 <= ih <= end <= len(ip), 'short IPv4 packet')
        src, dst, payload = ip[12:16], ip[16:20], ip[ih:end]
        if ip[9] == 6:
            sp, dp, seq, ack, off, flags, win = unpack('!HHIIBBH', payload[:16])
            if 18458 not in (sp, dp):
                continue
            uplink = dp == 18458
            key = (src, dst, sp) if uplink else (dst, src, dp)
            if key not in streams:
                require(uplink and flags == 2, 'capture missing client SYN')
                board = src if board is None else board
                require(board == src, 'client source changed')
                streams[key] = []
            size = len(payload) - (off >> 4) * 4
            require(size >= 0, 'short TCP header')
            streams[key].append((ts, uplink, seq, ack, flags, win, size))
        elif ip[9] == 17:
            sp, dp, length = unpack('!HHH', payload[:6])
            if 18457 in (sp, dp):
                require(8 <= length <= len(payload), 'short UDP packet')
                udp.append((ts, dp == 18457, length - 8))
        elif ip[9] == 1 and payload[0] in (0, 8):
            kind, _, _, ident, seq = unpack('!BBHHH', payload[:8])
            key = (src, dst, ident) if kind == 8 else (dst, src, ident)
            ping.append((ts, key, kind, seq, len(payload) - 8))
    require(board is not None, 'no TCP upload')
    return list(streams.values()), udp, ping, [
        {'utc': stamp(ts), 'source': 'Xavier' if ip == board else 'Studio',
         'event': {1: 'request', 2: 'reply'}[op]}
        for ts, ip, op in arp
    ]


def ping_groups(ping):
    groups = defaultdict(list)
    for packet in ping:
        groups[packet[1]].append(packet)
    rows = []
    for group in groups.values():
        requests = [p for p in group if p[2] == 8]
        replies = [p for p in group if p[2] == 0]
        sizes = {p[4] for p in group}
        require(len(sizes) == 1 and requests, 'inconsistent ping group')
        sent = {p[3] for p in requests}
        received = {p[3] for p in replies}
        require(len(requests) == len(sent) and len(replies) == len(received) and received <= sent,
                'unexpected ping sequence numbers')
        rows.append({
            'start_utc': stamp(requests[0][0]), 'end_utc': stamp(group[-1][0]),
            'payload_bytes': sizes.pop(), 'sent': len(sent), 'replies': len(received),
        })
    return rows


def wire_run(flow, udp, name):
    base = {src: (seq + 1) & 0xffffffff for _, src, seq, _, flags, _, _ in flow if flags & 2}
    require(len(base) == 2, f'{name}: incomplete TCP handshake')
    frontier = {True: 0, False: 0}
    acknowledged = {True: 0, False: 0}
    pending = {}
    windows = []
    first_data, last_data = {}, {}
    for ts, src, seq, ack, flags, win, size in flow:
        if size:
            frontier[src] = max(frontier[src], ((seq - base[src]) & 0xffffffff) + size)
            first_data.setdefault(src, ts)
            last_data[src] = ts
        if not flags & 16 or flags & 6:
            continue
        offset = (ack - base[not src]) & 0xffffffff
        require(offset <= TCP_BYTES + 1, f'{name}: TCP acknowledgment outside stream')
        acknowledged[not src] = max(acknowledged[not src], offset)
        if win == 0:
            row = pending.get(src)
            if row is None:
                row = {
                    'receiver': 'Xavier' if src else 'Studio',
                    'first_zero_utc': stamp(ts),
                    'first_zero_unacked_bytes': max(0, frontier[not src] - offset),
                    'zero_acks': 0,
                }
                windows.append(row)
                pending[src] = row
            row['last_zero_utc'] = stamp(ts)
            row['zero_acks'] += 1
        elif src in pending:
            pending.pop(src)['reopen_utc'] = stamp(ts)
    return {
        'run': name, 'udp_start_utc': stamp(udp[0][0]), 'tcp_syn_utc': stamp(flow[0][0]),
        'tcp_end_utc': stamp(flow[-1][0]), 'tcp_span_us': flow[-1][0] - flow[0][0],
        'tcp_frames': len(flow),
        'upload_first_payload_utc': stamp(first_data[True]),
        'upload_last_payload_utc': stamp(last_data[True]),
        'upload_acknowledged_bytes': min(frontier[True], acknowledged[True]),
        'download_acknowledged_bytes': min(frontier[False], acknowledged[False]),
        'zero_window': windows,
    }


def capture(directory, phase):
    streams, udp, ping, arp = packets(directory / 'ethernet.pcap')
    require(len(streams) == len(RUNS[phase]) and len(udp) == 6 * len(streams), 'wrong packet run count')
    runs = []
    previous = 0
    for flow, (name, _) in zip(streams, RUNS[phase]):
        batch = [p for p in udp if previous < p[0] < flow[0][0]]
        require([(src, size) for _, src, size in batch] ==
                [(src, size) for size in UDP for src in (True, False)], f'{name}: UDP sequence')
        runs.append(wire_run(flow, batch, name))
        previous = flow[-1][0]
    return {'runs': runs, 'ping_groups': ping_groups(ping), 'arp': arp}


def board_log(directory, client_hash):
    text = (directory / 'first-attempt.txt').read_text(encoding='ascii')
    require(re.search(rf'(?m)^{client_hash}  [^\n]*\bethernet\s*$', text), 'client hash absent from console')
    require(re.search(r'Keruba EQOS [^\n]* 1000 Mb/s full duplex', text), 'missing link status')
    require('Keruba power down' in text, 'missing power down')
    shutdown = re.search(
        r'Keruba EQOS (rx=\d+ tx=\d+ dropped=0 tx_errors=0) dma=0x[0-9a-f]+ stop=Ok\(\(\)\)',
        text,
    )
    require(shutdown is not None, 'missing clean EQOS shutdown')
    runs, active = [], None
    for line in text.splitlines():
        if re.fullmatch(r'udp bytes=1 elapsed_ms=\d+ ok', line):
            require(active is None, 'previous client run did not finish')
            active = []
        if active is None:
            continue
        if re.fullmatch(r'(?:udp bytes=(?:1|61|1472)|tcp (?:sent|received)_bytes=2097152) elapsed_ms=\d+ ok', line):
            active.append(line)
        elif re.fullmatch(r'storage ok bytes=\d+/\d+ ext4=\d+x\d+ inodes=\d+', line):
            active.append('storage probe ok')
        elif line in ('ethernet ok', 'ethernet: TCP upload deadline'):
            runs.append(active + [line])
            active = None
    require(active is None, 'unfinished client run')
    if any('storage probe ok' in run for run in runs):
        require(re.search(r'(?m)^keruba-alpine\$ ethernet \S+ & storage-read [^\n]+; wait\s*$', text),
                'storage probes not launched with exchange')
    return runs, shutdown[1]


def peer_log(path):
    rows = []
    for line in path.read_text(encoding='ascii').splitlines():
        if re.fullmatch(r'ethernet-peer ready udp=\d+ tcp=\d+', line):
            rows.append('ethernet-peer ready')
        else:
            require(re.fullmatch(
                r'udp bytes=(?:1|61|1472) ok|tcp (?:received|sent)_bytes=2097152 elapsed_ms=\d+ ok'
                r'|ethernet-peer (?:ok|pausing reads for 80 ms per 256 KiB)|ethernet-peer: timed out',
                line,
            ), 'unknown peer output')
            rows.append(line)
    return rows


def transcript(directory, phase, client_hash):
    runs, shutdown = board_log(directory, client_hash)
    require(len(runs) == len(RUNS[phase]), 'wrong console run count')
    lines = [f'{REVISIONS[phase][:7]}', '[Xavier] Ethernet 1000 Mb/s full duplex',
             f'[Xavier] ethernet client SHA-256 {client_hash}']
    for index, ((name, mode), board) in enumerate(zip(RUNS[phase], runs)):
        peer = peer_log(directory / f'{name}.txt')
        failed = phase == 'exchange' and index == 0
        require(board[-1] == ('ethernet: TCP upload deadline' if failed else 'ethernet ok')
                and peer[-1] == ('ethernet-peer: timed out' if failed else 'ethernet-peer ok'), 'unexpected result')
        require(sum(line.startswith('udp bytes=') for line in board) == 3
                and sum(line.startswith('udp bytes=') for line in peer) == 3
                and sum(line.startswith('tcp ') for line in board) == 2 * (not failed)
                and sum(line.startswith('tcp ') for line in peer) == 2 * (not failed), 'wrong transfer reports')
        require(board.count('storage probe ok') == (2 if name == 'wired59-both' else 0), 'wrong storage count')
        require(any('pausing reads' in row for row in peer) == ('pause' in name), 'wrong peer mode')
        lines.extend(('', f'{name} ({mode})'))
        lines.extend(f'[Xavier] {line}' for line in board)
        lines.extend(f'[Studio] {line}' for line in peer)
    lines.extend(('', f'[Xavier] Keruba EQOS {shutdown} stop=Ok(())', '[Xavier] Keruba power down'))
    return '\n'.join(lines) + '\n'


def check_ping_logs(directory, phase, wire):
    first = 'ping58-first.txt' if phase == 'exchange' else 'ping59-first.txt'
    logs = [(first, wire['ping_groups'][:2])]
    if phase == 'exchange':
        logs.append(('ping58-repeat.txt', wire['ping_groups'][3:]))
    for name, groups in logs:
        stats = re.findall(
            r'^(\d+) packets transmitted, (\d+) packets received,',
            (directory / name).read_text(encoding='ascii'),
            re.M,
        )
        require([(int(sent), int(replies)) for sent, replies in stats] ==
                [(row['sent'], row['replies']) for row in groups], 'ping log differs from pcap')


def make_recorded(directory, phase, client, original_peer):
    recorded = json.loads((directory / 'record.json').read_bytes())
    require(recorded['commit'] == REVISIONS[phase], 'wrong capture revision')
    require(digest(directory / 'ethernet') == client, 'different client')
    require(digest(directory / PEERS[phase][0]) == original_peer, 'different original peer')
    wire = capture(directory, phase)
    check_ping_logs(directory, phase, wire)
    return transcript(directory, phase, client['sha256']), wire


def check(exchange=None, flow=None):
    raw = (HERE / 'record.json').read_bytes()
    require(hashlib.sha256(raw).hexdigest() == PIN, 'changed record')
    record = json.loads(raw)
    checked(HERE, record['public'])
    wire = json.loads((HERE / 'wire.json').read_bytes())
    console = (HERE / 'transcript.txt').read_text(encoding='ascii')
    portions = console.split('\n\n=== TCP timer fix applied ===\n\n')
    failure = wire['exchange']['runs'][0]
    require(failure['upload_acknowledged_bytes'] == 1_250_708
            and failure['download_acknowledged_bytes'] == 0, 'wrong interrupted byte count')
    require(len(portions) == 2 and console.count('ethernet: TCP upload deadline') == 1
            and console.count('[Xavier] ethernet ok') == 7
            and console.count('[Studio] ethernet-peer ok') == 7, 'wrong public result sequence')
    for index, (phase, directory) in enumerate((('exchange', exchange), ('flow', flow))):
        runs = wire[phase]['runs']
        require([r['run'] for r in runs] == [name for name, _ in RUNS[phase]], 'wrong chronology')
        require([sum(ep['zero_acks'] for ep in r['zero_window']) for r in runs] ==
                ([8, 0, 13] if phase == 'exchange' else [21, 12, 0, 10, 0]), 'wrong zero-window count')
        require([len(r['zero_window']) for r in runs] ==
                ([5, 0, 7] if phase == 'exchange' else [9, 7, 0, 7, 0])
                and all(ep['receiver'] == 'Studio' and 'reopen_utc' in ep
                        for r in runs for ep in r['zero_window']), 'wrong reopen count')
        require(all(r['upload_acknowledged_bytes'] == r['download_acknowledged_bytes'] == TCP_BYTES
                    for r in runs[(1 if phase == 'exchange' else 0):]), 'incomplete TCP exchange')
        groups = wire[phase]['ping_groups']
        require([(p['payload_bytes'], p['sent'], p['replies']) for p in groups] ==
                ([(56, 5, 4), (1472, 5, 5), (272, 2, 2), (56, 5, 5), (1472, 5, 5)]
                 if phase == 'exchange' else [(56, 5, 5), (1472, 5, 5)]), 'wrong ping result')
        if directory:
            checked(directory, record['private'][phase])
            replay_console, replay_wire = make_recorded(directory, phase, record['client'], record['original_peer'])
            require(replay_console.strip() == portions[index].strip() and replay_wire == wire[phase],
                    f'{phase} projection differs')
            print(f'{phase} private capture and transcripts match')
    print('Checked the timeout, seven completed exchanges, TCP window events and ping results')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--exchange-archive', type=Path, help='optional private pre-fix archive directory')
    parser.add_argument('--flow-archive', type=Path, help='optional private post-fix archive directory')
    args = parser.parse_args()
    check(args.exchange_archive, args.flow_archive)
