# SPDX-License-Identifier: MIT
"""Verify the public NVMe boot record and optionally replay the private archives."""

import argparse
from datetime import datetime, timezone
import gzip
import hashlib
import json
from pathlib import Path
import re
import struct

HERE = Path(__file__).resolve().parent
PIN = '24cd3b9389a580214d24294c93d423da04f39565f35b1254ccfcd7baf28c1503'
SIZE = (2 << 20) + 137
HOLE = 8 << 20
REVISIONS = {
    'refusal': '8f8a83dd7e5dd8999980191300fefaffae626b05',
    'boot': '75355da1f58f8bdd60ec0a0bd196644fe1ce9e44',
    'persistence': '75355da1f58f8bdd60ec0a0bd196644fe1ce9e44',
}
PEER_LOG = {'boot': 'rootwire61-get.txt', 'persistence': 'rootwire62-send.txt'}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def fingerprint(path, compressed=False):
    if not compressed:
        with path.open('rb') as f:
            return {'bytes': path.stat().st_size, 'sha256': hashlib.file_digest(f, 'sha256').hexdigest()}
    sha, size = hashlib.sha256(), 0
    with gzip.open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            size += len(block)
            sha.update(block)
    return {'bytes': size, 'sha256': sha.hexdigest()}


def payloads():
    body = bytes((i * 37 + (i >> 8) * 13 + (i >> 16) * 71) & 255 for i in range(SIZE))
    sparse = hashlib.sha256()
    for _ in range(8):
        sparse.update(bytes(1 << 20))
    sparse.update(b'SSD')
    return {
        'wire': {'bytes': SIZE, 'sha256': hashlib.sha256(body).hexdigest()},
        'sparse': {'bytes': HOLE + 3, 'sha256': sparse.hexdigest(), 'allocated_bytes': 4096},
    }


def pcap(path):
    def utc(value):
        sec, us = value
        return datetime.fromtimestamp(sec, timezone.utc).strftime('%Y-%m-%dT%H:%M:%S') + f'.{us:06d}Z'

    count, first, last = 0, None, None
    end = path.stat().st_size
    with path.open('rb') as f:
        header = f.read(24)
        require(len(header) == 24 and header[:8] == bytes.fromhex('d4c3b2a102000400')
                and header[20:] == b'\x01\0\0\0', 'unexpected Ethernet pcap format')
        while f.tell() < end:
            raw = f.read(16)
            require(len(raw) == 16, 'short packet header')
            sec, us, size, original = struct.unpack('<IIII', raw)
            require(us < 1_000_000 and size == original and 14 <= size <= end - f.tell(),
                    'short Ethernet frame')
            f.seek(size, 1)
            count += 1
            first = (sec, us) if first is None else first
            last = (sec, us)
    return {'frames': count, 'first_utc': utc(first) if first else None,
            'last_utc': utc(last) if last else None}


def console(data):
    return re.sub(rb'\x1b\[[0-?]*[ -/]*[@-~]', b'', data).decode('ascii').replace('\r', '')


def fields(pattern, text, what):
    match = re.search(pattern, text, re.M)
    require(match is not None, f'missing {what}')
    return match.groups()


def boot_prompt(text, phase):
    fields(r'^Keruba root \S+ ext4 read_only=false, (\d+) frames$', text, 'writable root')
    fields(r'^Keruba vda NVMe guarded blocks=(16384) read_only=false$', text, 'guarded NVMe region')
    fields(r'^Keruba EQOS .* (1000 Mb/s full duplex)$', text, 'wired link')
    fields(r'^(Keruba eth0 DHCPv4 started)$', text, 'DHCP startup')
    fields(r'^\S+ / ext4 (rw),relatime 0 0$', text, 'ext4 mounted read-write')
    fields(r'^Alpine Linux (3\.25\.1) / (aarch64) \(ext4 root\)$', text, 'Alpine prompt')
    marker = 'written and synced' if phase == 'boot' else 'persisted'
    require(f'xavier-ext4: marker {marker}' in text, 'wrong marker at prompt')
    return [
        'Keruba: guarded NVMe ext4 root mounted read-write (16,384 blocks)',
        'Keruba: Ethernet negotiated 1000 Mb/s full duplex and started DHCPv4',
        f'Alpine Linux 3.25.1 / aarch64 (ext4 root), marker {marker}',
    ]


def boot_console(text, phase, data):
    lines = boot_prompt(text, phase)
    release, = fields(r'(?:^|\s)(6\.12\.121-keruba)(?:\s|$)', text, 'kernel release')
    lines.append(f'Kernel release: {release}')
    sha = data['wire']['sha256']
    require(sha in text, 'missing payload digest')
    if phase == 'boot':
        require(re.search(r'wget [^\n]+', text)
                and re.search(r'\bfsync\s+[^\n]+&&\s*mv\b[^\n]+&&\s*sync\b', text), 'missing download or commit')
        fields(r'^-rw-r--r--\s+1\s+\S+\s+\S+\s+(2097289) ', text, 'download file size')
        lines.append(f'HTTP GET payload verified and committed with fsync, rename and sync: {SIZE} bytes')
    else:
        fields(rf'^verified ({SIZE}) bytes sha256={sha}$', text, 'return stream verification')
        require(re.search(r'\bnc\b[^\n]+<', text) and re.search(r'\bln\b[^\n]+&&\s*ln -s\b', text)
                and re.search(r'\bchmod 0?640\b[^\n]+&&\s*cmp\b', text)
                and re.search(r'\bprintf [\x27\x22]?SSD[\x27\x22]?\s*\|[^\n]+seek=8388608', text)
                and data['sparse']['sha256'] in text, 'missing persistence operations')
        lines.append(f'Persisted payload sent back and verified by the peer: {SIZE} bytes')
        lines.append('Created hard and symbolic links, verified a copy with mode 0640, and wrote a sparse file')
    reads, writes, flushes = fields(r'^Keruba NVMe root reads=(\d+) writes=(\d+) flushes=(\d+) stop=Ok\(\(\)\)$',
                                    text, 'NVMe shutdown')
    fields(r'^Keruba EQOS rx=\d+ tx=\d+ dropped=(0) tx_errors=(0) dma=0x[0-9a-f]+ stop=Ok\(\(\)\)$',
           text, 'Ethernet shutdown')
    require('Keruba power down' in text, 'missing clean power down')
    lines.extend((f'Payload SHA-256: {sha}',
                  f'Keruba: NVMe shutdown completed ({reads} reads, {writes} writes, {flushes} flushes)',
                  'Keruba: Ethernet shutdown completed with zero controller drops or TX errors',
                  'Keruba power down'))
    return lines


def ubuntu(text, phase, after, data):
    inner, = fields(r'^inner_sha256=([0-9a-f]{64})$', text, 'raw inner-region digest')
    guard, = fields(r'^guard_sha256=([0-9a-f]{64})$', text, 'guard region digest')
    require(inner == after['sha256'], 'raw read differs from archived ext4 image')
    require(re.findall(r'^Pass (\d+): Checking ', text, re.M) == list('12345'), 'missing e2fsck passes')
    files, blocks = fields(r'^\S+: (\d+)/4096 files .* (\d+)/16384 blocks$', text, 'e2fsck summary')
    require('keruba-xavier-ext4-persistence-v1' in text, 'missing debugfs marker')
    rows = []
    for entry in re.split(r'^Inode: ', text, flags=re.M)[1:]:
        ino, kind, mode = fields(r'^(\d+)\s+Type: (\w+)\s+Mode:\s+(\d+)', entry, 'ext4 inode')
        size, = fields(r'\bSize: (\d+)', entry, 'ext4 inode size')
        rows.append((ino, kind, mode, int(size), entry))
    require(rows and rows[0][1:4] == ('regular', '0644', SIZE), 'payload inode')
    sha = data['wire']['sha256']
    expected = 1 if phase == 'boot' else 2
    require(len(re.findall(rf'^{sha}  -$', text, re.M)) == expected, 'debugfs payload digest')
    summary = [
        f'Ubuntu: raw inner-region SHA-256 {inner}',
        f'Ubuntu: guard SHA-256 {guard}',
        f'Ubuntu: e2fsck completed passes 1–5 ({files}/4096 files, {blocks}/16384 blocks)',
        'Ubuntu: debugfs verified the persistence marker and payload digest',
    ]
    if phase == 'persistence':
        require(len(rows) == 5 and rows[0][0] == rows[1][0]
                and rows[1][1:4] == ('regular', '0644', SIZE) and 'Links: 2' in rows[1][4], 'wrong hardlink')
        require(rows[2][1:4] == ('symlink', '0777', 4) and 'Fast link dest: "link"' in rows[2][4],
                'wrong symbolic link')
        require(rows[3][1:4] == ('regular', '0640', SIZE), 'wrong copied-file mode')
        require(rows[4][1:4] == ('regular', '0644', HOLE + 3) and 'Blockcount: 8' in rows[4][4]
                and f"{data['sparse']['sha256']}  -" in text, 'wrong sparse file')
        summary.extend(('Ubuntu: hardlink shares the payload inode, which has two links',
                        'Ubuntu: symbolic link points to the hardlink, and the copy has mode 0640',
                        f'Ubuntu: sparse file has {HOLE + 3} logical bytes and 4,096 allocated bytes',
                        f"Ubuntu: sparse SHA-256 {data['sparse']['sha256']}"))
    return summary, guard


def replay(directory, phase, data):
    private = json.loads((directory / 'record.json').read_bytes())
    require(private['commit'] == REVISIONS[phase], 'capture revision changed')
    serial = (directory / 'first-serial.bin').read_bytes()
    raw = (directory / 'live-first.rx').read_bytes()
    start, end = private['output']['start'], private['output']['end']
    require(raw[start:end] == serial and fingerprint(directory / 'first-serial.bin') ==
            {k: private['output'][k] for k in ('bytes', 'sha256')}, 'different recorded serial slice')
    excerpt = console((directory / 'first-attempt.txt').read_bytes())
    wire = pcap(directory / 'ethernet.pcap')
    result = {
        'commit': private['commit'], 'selected_utc': private['selected_utc'], 'capture': wire,
        'seed': fingerprint(directory / 'alpine.ext4.gz', compressed=True),
    }
    if phase == 'refusal':
        reason = 'Keruba boot refused firmware memory map'
        require(reason in excerpt and reason in console(serial) and wire['frames'] == 0, 'refusal differs')
        return [reason, 'Studio capture: 0 Ethernet frames'], result

    prompt = (directory / 'first-prompt.bin').read_bytes()
    require(serial.startswith(prompt), 'prompt is not a prefix of serial output')
    require(boot_prompt(console(prompt), phase) == boot_prompt(excerpt, phase), 'prompt differs')
    summary = boot_console(excerpt, phase, data)
    require(boot_console(console(serial), phase, data) == summary, 'serial projection differs')
    result['after'] = fingerprint(directory / 'after.ext4.gz', compressed=True)
    require(result['seed'] == private['seed_ext4'] and result['after'] == private['after'],
            'archived ext4 digest differs')
    if phase == 'persistence':
        result['before'] = fingerprint(directory / 'before.ext4.gz', compressed=True)
        require(result['before'] == private['before'], 'second pre-boot image differs')
    post, result['guard_sha256'] = ubuntu((directory / 'postboot-ubuntu.txt').read_text(encoding='ascii'),
                                         phase, result['after'], data)
    peer = (directory / PEER_LOG[phase]).read_text(encoding='ascii')
    sha = data['wire']['sha256']
    fields(rf'^ready port=\d+ bytes=({SIZE}) sha256={sha}$', peer, 'peer ready')
    if phase == 'boot':
        fields(rf'^sent ({SIZE}) bytes$', peer, 'HTTP payload sent')
        peer_line = f'Studio: HTTP peer sent {SIZE} bytes with expected payload SHA-256'
    else:
        fields(rf'^verified ({SIZE}) bytes sha256={sha}$', peer, 'peer checksum')
        peer_line = f'Studio: peer verified {SIZE} returned bytes and payload SHA-256'
    return summary + [peer_line] + post, result


def check(archives):
    raw = (HERE / 'record.json').read_bytes()
    require(hashlib.sha256(raw).hexdigest() == PIN, 'public record changed')
    record = json.loads(raw)
    require(record['data'] == payloads(), 'payload generator differs')
    for name, expected in record['public'].items():
        require(fingerprint(HERE / name) == expected, f'changed public file {name}')
    blocks = dict(zip(REVISIONS, (HERE / 'transcript.txt').read_text().strip().split('\n\n')))
    phases = record['phases']
    boot, again = phases['boot'], phases['persistence']
    require([phases[p]['commit'] for p in REVISIONS] == list(REVISIONS.values()), 'wrong revisions')
    require(boot['after'] == again['before'] and boot['after'] != again['after']
            and boot['guard_sha256'] == again['guard_sha256'], 'disk continuity differs')
    require(len({p['seed']['sha256'] for p in phases.values()}) == 1, 'different starting seed')
    require([phases[p]['capture']['frames'] for p in REVISIONS] == [0, 893, 1953], 'capture sizes differ')
    require(record['private']['boot']['KerubaSDisk.Image'] == record['private']['persistence']['KerubaSDisk.Image']
            and record['private']['boot']['KerubaSDisk.elf'] == record['private']['persistence']['KerubaSDisk.elf'],
            'successful boots used different kernels')
    for phase, directory in archives.items():
        if directory is None:
            continue
        for name, proof in record['private'][phase].items():
            require(fingerprint(directory / name) == proof, f'{phase}: changed archive input {name}')
        lines, facts = replay(directory, phase, record['data'])
        require(facts == phases[phase] and '\n'.join([f'[{phase}]', *lines]) == blocks[phase],
                f'{phase}: public projection differs')
        print(f'{phase}: private archive matches')
    print('Verified refusal, writable NVMe boot, Ethernet payload round trip, and persistent ext4 state')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    for phase in REVISIONS:
        parser.add_argument(f'--{phase}-archive', type=Path)
    args = parser.parse_args()
    check({phase: getattr(args, f'{phase}_archive') for phase in REVISIONS})
