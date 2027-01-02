# SPDX-License-Identifier: MIT
"""Validate the public run 81 preview and moving-frame sample log offline."""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import struct
import sys

HERE = Path(__file__).resolve().parent
HDMI = HERE.parent
sys.path[:0] = [str(HDMI), str(HDMI / 'loopback')]
from check import PIN as HDMI_PIN, console, contains, fields, fingerprint, require, sha256, ubuntu
from check_loopback import PIN as LOOPBACK_PIN

PIN = '2a9570097f0883e087b1451a45d9ceb0f9a52104a5f8301e4678d3fbea80be13'
HEADER = b'YUV4MPEG2 W640 H360 F8:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\n'
FRAME_BYTES = 640 * 360 * 3 // 2
MONITOR_FIELDS = ('sha256', 'arrivals_us', 'markers')


def read_record(directory, pin):
    raw = (directory / 'record.json').read_bytes()
    require(sha256(raw) == pin, f'{directory.name}: public record changed')
    return json.loads(raw)


def sequence(markers):
    jumps = [(after - before) % 16 for before, after in zip(markers, markers[1:])]
    require(set(markers) == set(range(1, 17)) and max(jumps) == 1,
            'a marker is missing or the motion sequence skips a step')
    return sum(jumps)


def intervals(times, from_zero=False):
    points = [0, *times] if from_zero else times
    gaps = [later - earlier for earlier, later in zip(points, points[1:])]
    require(gaps and min(gaps) > 0, 'arrival timestamps fail to advance')
    return [min(gaps), median(gaps), max(gaps)]


def position(values):
    require(values.count(206) == 1 and values.count(116) == 15, 'unexpected marker luma')
    return 1 + values.index(206)


def samples(path, reference):
    expected = bytes(v for triple in reference['color_yuv'] for v in triple) + bytes(reference['gray_y'])
    times, markers = [], []
    hashes = hashlib.sha256()
    size = 0
    with gzip.open(path, 'rb') as log:
        for line in log:
            require(len(times) < 3600, 'too many full-frame sample rows')
            match = re.fullmatch(rb'(\d+) ([0-9a-f]{112})\n', line)
            require(match is not None, 'unexpected sample row or extra identifying text')
            elapsed, encoded = match.groups()
            values = bytes.fromhex(encoded.decode('ascii'))
            require(values[:40] == expected, f'frame {len(times) + 1}: wrong swatch or grayscale sample')
            times.append(int(elapsed))
            markers.append(position(values[40:]))
            size += len(line)
            hashes.update(line)
    require(len(times) == 3600, 'full-frame sample rows missing')
    return {'rows': len(times), 'ordered_changes': sequence(markers), 'elapsed_us': times[-1],
            'gaps_us': intervals(times, from_zero=True), 'raw_log': {'bytes': size, 'sha256': hashes.hexdigest()}}


def studio(report):
    require(set(report) == set(MONITOR_FIELDS), 'unexpected Studio report fields')
    times, markers = report['arrivals_us'], report['markers']
    require(len(times) == len(markers) == 96 and times[0] > 0, 'bad Studio arrival or marker count')
    return {'frames': len(times), 'ordered_changes': sequence(markers),
            'first_last_us': [times[0], times[-1]], 'gaps_us': intervals(times),
            'y4m_sha256': report['sha256']}


def box(data, kind):
    payloads = []
    offset = 0
    while offset < len(data):
        require(len(data) - offset >= 8, 'truncated preview container box')
        length, box_type = struct.unpack_from('>I4s', data, offset)
        require(8 <= length <= len(data) - offset, 'invalid preview container box length')
        if box_type == kind:
            payloads.append(data[offset + 8:offset + length])
        offset += length
    require(len(payloads) == 1, f'expected one {kind.decode()} box')
    return payloads[0]


def video(path):
    track = box(box(path.read_bytes(), b'moov'), b'trak')
    media = box(track, b'mdia')
    require(box(media, b'hdlr')[8:12] == b'vide', 'preview track is not video')
    geometry = box(track, b'tkhd')
    require(struct.unpack('>II', geometry[-8:]) == (640 << 16, 360 << 16), 'preview geometry differs')
    media_header = box(media, b'mdhd')
    require(media_header[0] == 0, 'unexpected MP4 media header version')
    timescale, duration = struct.unpack_from('>II', media_header, 12)
    sizes = box(box(box(media, b'minf'), b'stbl'), b'stsz')
    count, = struct.unpack_from('>I', sizes, 8)
    require(count == 96 and timescale and duration * 8 == timescale * count, 'preview count or duration differs')


def y4m_frames(path, count):
    with gzip.open(path, 'rb') as source:
        require(source.read(len(HEADER)) == HEADER, 'unexpected archived Y4M header')
        for _ in range(count):
            chunk = source.read(FRAME_BYTES + 6)
            require(chunk.startswith(b'FRAME\n') and len(chunk) == FRAME_BYTES + 6, 'archived Y4M frame missing or short')
            yield chunk
        require(source.read(1) == b'', 'archived Y4M has trailing bytes')


def original_stream(path, report):
    sha = hashlib.sha256(HEADER)
    markers = []
    for chunk in y4m_frames(path, len(report['markers'])):
        row = 6 + (850 // 3) * 640
        markers.append(position([chunk[row + 55 + 35 * i] for i in range(16)]))
        sha.update(chunk)
    require(markers == report['markers'] and sha.hexdigest() == report['sha256'], 'Studio raw stream differs')


def replay(directory, record, report, original):
    for file, expected in record['archive'].items():
        require(fingerprint(directory / file) == expected, f'81: private archive input differs: {file}')
    serial = (directory / 'first-serial.bin').read_bytes()
    require((directory / 'first-serial.rx').read_bytes().endswith(serial), 'serial is not its immutable RX suffix')
    log = console(serial)
    require(fingerprint(directory / 'live81.mp4') == record['public']['preview.mp4'], 'MP4 differs from archived preview')
    require(fingerprint(directory / 'all81.txt') == record['samples']['raw_log'], 'sample log differs from guest original')
    metadata = json.loads((directory / 'live81.json').read_bytes())
    require({key: metadata[key] for key in MONITOR_FIELDS} == report, 'Studio report differs')
    original_stream(directory / 'live81.y4m.gz', report)
    static = {sha256(chunk) for chunk in y4m_frames(directory / 'sshview81.y4m.gz', 96)}
    require(len(static) == 1, 'one-shot SSH preview did not remain static')
    contains((directory / 'sshview81.txt').read_text(),
             ('preview frames=96 elapsed_us=18586103 max_gap_us=238774',), 'one-shot preview receipt')
    contains(log, (f'{report["sha256"]}  live81.y4m', f'{record["samples"]["raw_log"]["sha256"]}  all81.txt',
                   f'{original["frame"]["sha256"]}  restored.y4m',
                   f'{record["archive"]["hdview81"]["sha256"]}  hdview81',
                   'preview_rc=0', 'samples_rc=0', 'restored_cmp=0', 'preview_ssh=0',
                   'Keruba HDMI frames=3795 slots=0xf late=0 stop=Ok(())', 'Keruba power down'),
             'guest preview, samples, restore and stop status')
    require((directory / 'source-tree').read_text().strip() == record['source_tree'], 'source tree differs')
    require(ubuntu(directory, '81', original) == record['postboot'], 'Ubuntu post-check differs')
    excerpt = '\n'.join(match[0] for match in SERIAL_EXCERPT.finditer(log.replace(
                      'keruba-alpine$ Keruba loopback changes=', 'Keruba loopback changes='))) + '\n'
    require(excerpt == (HERE / 'transcript.txt').read_text(), 'public serial excerpt differs')


SERIAL_EXCERPT = re.compile('|'.join((
    r'^(?:preview frames=96|samples frames=3600) elapsed_us=\d+ max_gap_us=\d+$',
    r'^(?:preview_rc|samples_rc|restored_cmp|preview_ssh)=0$',
    r'^[0-9a-f]{64}  (?:live81\.y4m|all81\.txt|restored\.y4m)$',
    r'^Keruba loopback changes=479 original restored=true$',
    r'^Keruba HDMI (?:frames=3795 slots=0xf late=0 stop=Ok\(\(\)\)|max_poll_us=8512 max_copy_us=7912)$',
)), re.M)


def check(archive):
    record = read_record(HERE, PIN)
    original = read_record(HDMI, HDMI_PIN)
    loopback = read_record(HDMI / 'loopback', LOOPBACK_PIN)
    for name, expected in record['public'].items():
        require(fingerprint(HERE / name) == expected, f'changed public file {name}')
    require(fingerprint(HERE.parents[3] / 'xavier/hdmi-view.c') == record['archive']['hdview81.c'],
            'public monitor client differs from archived source')
    video(HERE / 'preview.mp4')
    report = json.loads((HERE / 'live81.json').read_bytes())
    require(studio(report) == record['studio'], 'public studio timing data differs')
    measured = samples(HERE / 'all81.txt.gz', loopback['samples'])
    require(measured == record['samples'] and measured['ordered_changes'] == 242, 'public motion result differs')
    require(record['postboot']['guards_sha256'] == original['runs']['76']['evidence']['ubuntu']['guards_sha256'],
            'run 81 eMMC guard digest differs from the original check')
    if archive is not None:
        replay(archive, record, report, original)
        print('81: private capture matches the public record')
    print(f'Verified 96 preview frames and {measured["rows"]} full-frame samples with 242 ordered changes')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, help='unpacked private Xavier run 81 capture directory')
    args = parser.parse_args()
    try:
        check(args.archive)
    except (OSError, ValueError, struct.error) as error:
        parser.exit(1, f'{error}\n')
