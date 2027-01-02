# SPDX-License-Identifier: MIT
"""Check the public Xavier loopback record and optionally replay the original captures."""

import argparse
import gzip
import hashlib
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from check import (HEADER, WIDTH, HEIGHT, I420_BYTES, PIN as FIRST_PIN, console, contains,
                   fields, fingerprint, menu, rehearsal, require, sha256, ubuntu)

PIN = 'd5732fc5deca6ad8ea68dc5c1797d7c6f9960ebc01fd9f152fe249bb9001e698'
REFUSAL = 'Keruba loopback test refused unexpected CBoot framebuffer'
FRAME = b'FRAME\n'
Y_BYTES = WIDTH * HEIGHT
CHROMA_BYTES = Y_BYTES // 4
MEDIA = {'first-pattern.y4m': 1, 'loop.y4m.gz': 64, 'second.y4m.gz': 64}
SELECT = re.compile('|'.join((
    r'^Keruba loopback (?:original .*|1920x1080 .*|changes=.*)$',
    r'^Keruba MAX20024 RTC \d+ UTC seconds$',
    r'^Sat Jan  2 \d\d:\d\d:\d\d UTC 2027$',
    r'^[0-9a-f]{64}  (?:hdmi-clip|first-pattern\.y4m|/dev/hdmi-boot\.y4m|(?:loop|second)\.y4m(?:\.gz)?|restored\.y4m)$',
    r'^\d+ (?:loop|second)\.y4m\.gz$',
    r'^clip frames=\d+ bytes=\d+$',
    r'^(?:clip|repeat|restored_cmp)=0$',
)), re.M)


def accepted_excerpt(text):
    text = text.replace('keruba-alpine$ Keruba loopback changes=', 'Keruba loopback changes=')
    return '\n'.join(match[0] for match in SELECT.finditer(text)) + '\n'


def samples(pixels, x, y):
    chroma = (y // 2) * (WIDTH // 2) + x // 2
    return [pixels[y * WIDTH + x], pixels[Y_BYTES + chroma], pixels[Y_BYTES + CHROMA_BYTES + chroma]]


def read_media(path, count, reference):
    clip = count > 1
    header = HEADER.removesuffix(FRAME)
    header = header.replace(b'F60:1', b'F8:1') if clip else header
    digest = hashlib.sha256(header)
    markers = []
    with (gzip.open(path, 'rb') if clip else path.open('rb')) as file:
        require(file.read(len(header)) == header, f'{path.name}: Y4M geometry or rate differs')
        for _ in range(count):
            require(file.read(len(FRAME)) == FRAME, f'{path.name}: missing frame delimiter')
            pixels = file.read(I420_BYTES)
            require(len(pixels) == I420_BYTES, f'{path.name}: truncated I420 frame')
            digest.update(FRAME)
            digest.update(pixels)
            bars = [samples(pixels, 225 + 210 * i, 474) for i in range(8)]
            grays = [samples(pixels, 165 + 105 * i, 698) for i in range(16)]
            require(bars == reference['color_yuv'] and
                    grays == [[luma, 128, 128] for luma in reference['gray_y']],
                    f'{path.name}: captured color or gray samples differ')
            row = [pixels[850 * WIDTH + 165 + 105 * i] for i in range(16)]
            require(row.count(206) == 1 and row.count(116) == 15, f'{path.name}: motion marker differs')
            markers.append(row.index(206))
        require(file.read(1) == b'', f'{path.name}: surplus data after the frame sequence')
    jumps = [[i, (after - before) % 16 - 1] for i, (before, after) in
             enumerate(zip(markers, markers[1:]), start=1) if (after - before) % 16 > 1]
    return {'frames': count, 'bytes': len(header) + count * (len(FRAME) + I420_BYTES),
            'sha256': digest.hexdigest(), 'markers': markers, 'skips': jumps}


def serial_facts(text, record, original):
    require(text.startswith(REFUSAL + '\n'), 'public refusal missing')
    light, dark, mismatch, _ = fields(r'^Keruba loopback original light=(\d+) dark=(\d+) mismatch=(\d+) read_us=(\d+)$',
                                     text, 'original framebuffer snapshot check')
    step, duration = fields(r'^Keruba loopback 1920x1080 RGB bars step_ms=(\d+) duration_s=(\d+) paint_us=\d+$',
                            text, 'chart deadline and marker cadence')
    changes, = fields(r'^Keruba loopback changes=(\d+) original restored=true$', text, 'framebuffer restore readback')
    boot_hash = original['frame']['sha256']
    contains(text, (f'{boot_hash}  restored.y4m', f'{boot_hash}  /dev/hdmi-boot.y4m',
                    'restored_cmp=0', 'clip=0', 'repeat=0'), 'HDMI restore comparison or clip exit')
    rtc, = fields(r'^Keruba MAX20024 RTC (\d+) UTC seconds$', text, 'boot RTC')
    for name, facts in record['media'].items():
        contains(text, (f'{facts["sha256"]}  {name.removesuffix(".gz")}',), 'guest media checksum')
        if name.endswith('.gz'):
            packed = record['archives']['79'][name]
            contains(text, (f'{packed["sha256"]}  {name}', f'{packed["bytes"]} {name}',
                            f'clip frames={facts["frames"]} bytes={facts["bytes"]}'), 'clip size and compressed checksum')
    require(int(light) > 0 and int(dark) > 0 and mismatch == '0'
            and [int(step), int(duration), int(changes)] == [250, 120, 479],
            'original snapshot check, chart cadence or automatic restoration differs')
    dates = re.findall(r'^Sat Jan  2 (\d\d:\d\d:\d\d) UTC 2027$', text, re.M)
    require(len(dates) >= 2 and dates == sorted(dates), 'picture and restore UTC order differs')
    return {'rtc_seconds': int(rtc), 'picture_utc': dates[0], 'restored_verified_utc': dates[-1],
            'marker_changes': int(changes), 'duration_seconds': int(duration)}


def sources(directory, run, record):
    for name, expected in record['archives'][run].items():
        require(fingerprint(directory / name) == expected, f'{run}: archive file differs: {name}')
    require((directory / 'source-tree').read_text().strip() == record['source_tree'], f'{run}: source tree differs')


def captures(directory, names):
    previous, previous_rx = b'', b''
    result = {}
    for name in names:
        current = (directory / f'{name}.bin').read_bytes()
        rx = (directory / f'{name}.rx').read_bytes()
        require(current.startswith(previous) and rx.startswith(previous_rx) and rx.endswith(current),
                f'{name}: recording does not continue from the prior serial capture')
        result[name] = console(current)
        previous, previous_rx = current, rx
    return result


def replay(directory, record, original, transcript):
    sources(directory, '79', record)
    capture = captures(directory, ('first-prompt', 'first-picture', 'first-clip', 'first-restore'))
    require(REFUSAL + '\n\n' + accepted_excerpt(capture['first-restore']) == transcript,
            'public serial excerpt differs')
    contains(capture['first-picture'], (f'{record["media"]["first-pattern.y4m"]["sha256"]}  first-pattern.y4m',),
             'first round-trip chart')
    contains(capture['first-clip'], (f'{record["media"]["loop.y4m.gz"]["sha256"]}  loop.y4m',),
             'first motion clip')
    contains(capture['first-restore'], (f'{record["archives"]["79"]["hdmi-clip"]["sha256"]}  hdmi-clip',),
             'guest acceptance client checksum')
    for name, count in MEDIA.items():
        require(read_media(directory / name, count, record['samples']) == record['media'][name],
                f'{name}: replayed media differs')
    image = record['archives']['79']['KerubaHD79.Image']['sha256']
    require(rehearsal(directory, {'image_sha256': image}, original['alpine_fixture_sha256'])
            == record['qemu'], 'successful kernel rehearsal differs')


def check(archive, refusal_archive):
    raw = (HERE / 'record.json').read_bytes()
    old = (HERE.parent / 'record.json').read_bytes()
    require(sha256(raw) == PIN and sha256(old) == FIRST_PIN, 'public record changed')
    record, original = json.loads(raw), json.loads(old)
    transcript = (HERE / 'transcript.txt').read_text()
    require(sha256(transcript.encode()) == record['excerpt_sha256']
            and serial_facts(transcript, record, original) == record['serial'], 'public excerpt differs')
    for suffix in ('Image', 'elf'):
        require(record['archives']['78'][f'KerubaHD78.{suffix}'] == record['archives']['79'][f'KerubaHD79.{suffix}'],
                f'the two runs used different {suffix} binaries')
    for name, skips in (('loop.y4m.gz', 2), ('second.y4m.gz', 1)):
        clip = record['media'][name]
        require(set(clip['markers']) == set(range(16)) and len(clip['skips']) == skips,
                f'{name}: marker coverage or skip count differs')
    require(fingerprint(HERE.parents[3] / 'xavier/hdmi-clip.c') == record['archives']['79']['hdmi-clip.c'],
            'public clip client differs from archived source')
    if refusal_archive is not None:
        sources(refusal_archive, '78', record)
        refused = captures(refusal_archive, ('first-attempt',))['first-attempt']
        require(refused.endswith(REFUSAL + '\n') and 'Alpine Linux' not in refused,
                'first attempt did not end at the framebuffer gate')
        selected, _ = menu(refusal_archive, '78', 'in')
        require(selected == record['refusal_selected_ns']
                and ubuntu(refusal_archive, '78', original) == record['refusal_ubuntu'],
                'first attempt menu or Ubuntu evidence differs')
        print('78: first refusal matches')
    if archive is not None:
        replay(archive, record, original, transcript)
        print('79: first picture, both clips and restoration match')
    print('Verified the public Xavier HDMI loopback record')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, help='unpacked successful run 79 capture directory')
    parser.add_argument('--refusal-archive', type=Path, help='unpacked first refusal 78 capture directory')
    args = parser.parse_args()
    try:
        check(args.archive, args.refusal_archive)
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
