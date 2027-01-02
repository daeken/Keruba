# SPDX-License-Identifier: MIT
"""Validate Xavier run 77 and optionally replay the original private inputs."""

import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from check import (I420_BYTES, PIN as FIRST_PIN, console, contains, fields, fingerprint,
                   frame, menu, rehearsal, require, sha256, ubuntu)

PIN = '1bad69a1ab4ce467d8c5d78734a7b57f35447d32e395de70ca4a29f78a66de37'
RUN = '77'
NANOSECONDS = 10 ** 9
ACCEPTANCE = 'zero/read/poll/idle-select/readv/short/ESPIPE/reopen=ok'
CLIENT_MODE = f'video0 1920x1080p60 I420 bytes={I420_BYTES} ioctls=ok'
OUTPUT = r'saved=(live|minute)\.y4m frames=(\d+) elapsed_ms=(\d+)'
EXCERPT = re.compile('|'.join((
    r'^Keruba (?:MAX20024 RTC \d+ UTC seconds|HDMI frame=1 .*|HDMI saved .*|HDMI frames=.*|eMMC root .*|power down)$',
    r'^Keruba (?:PCIe C5 DMA .*|HD60 stopped .*)$',
    r'^Sat Jan  2 \d\d:\d\d:\d\d UTC 2027$',
    r'^1798862835$',
    r'^(?:-r--------|crw-------) +1 +root +root +.* /dev/(?:hdmi-boot\.y4m|video0)$',
    r'^video0 1920x1080p60 I420 bytes=3110400 ioctls=ok$',
    rf'^{re.escape(ACCEPTANCE)}$',
    r'^frame (?:1|12|3600) luma=\d+\.\.\d+ dark=\d+ bright=\d+$',
    r'^saved=(?:live|minute)\.y4m frames=\d+ elapsed_ms=\d+$',
    r'^[0-9a-f]{64}  (?:/dev/hdmi-boot\.y4m|live\.y4m|minute\.y4m|plain\.i420|-)$',
    r'^3110400 plain\.i420$',
    r'^(?:hdmi|minute|sent|tmpfs)=0$',
)), re.M)


def text_excerpt(text):
    return '\n'.join(match[0] for match in EXCERPT.finditer(text)) + '\n'


def serial_facts(excerpt, artifact):
    rtc, = fields(r'^Keruba MAX20024 RTC (\d+) UTC seconds$', excerpt, 'boot RTC sample')
    mtime, = fields(r'^crw-------.* /dev/video0\n(\d+)$', excerpt, 'RTC-backed RAM file mtime')
    require(0 <= int(mtime) - int(rtc) <= 5, 'RAM file mtime does not follow boot RTC')
    first_utc, = fields(r'^Sat Jan  2 (\d\d:\d\d:\d\d) UTC 2027$', excerpt, 'first guest UTC')
    clients = {name: [int(frames), int(elapsed)] for name, frames, elapsed in re.findall(OUTPUT, excerpt)}
    require(clients['live'][0] == 12 and clients['minute'][0] == 3600, 'wrong acceptance frame counts')
    require(60_000 < clients['minute'][1] < 120_000 and excerpt.count(f'{CLIENT_MODE}\n') == 2
            and excerpt.count(f'{ACCEPTANCE}\n') == 2, 'V4L2 acceptance run is incomplete')
    frame_sha = artifact['sha256']
    payload_sha = artifact['payload_sha256']
    contains(excerpt, ('Keruba HDMI saved /dev/hdmi-boot.y4m live /dev/video0',
                       'Keruba PCIe C5 DMA off Ok(())', 'Keruba HD60 stopped 0xf0801 0x0 0x0',
                       'hdmi=0', 'minute=0', 'sent=0', 'tmpfs=0', '3110400 plain.i420',
                       f'{frame_sha}  /dev/hdmi-boot.y4m', f'{frame_sha}  live.y4m',
                       f'{frame_sha}  minute.y4m', f'{payload_sha}  plain.i420',
                       f'{payload_sha}  -', 'Keruba power down'), 'live frame, dd or shutdown result')
    published, slots, late = fields(r'^Keruba HDMI frames=(\d+) slots=0x([0-9a-f]+) late=(\d+) stop=Ok\(\(\)\)$',
                                   excerpt, 'capture shutdown and discard counters')
    require(int(slots, 16) == 0xf and int(published) == 3616 and int(late) == 142,
            'wrong live capture shutdown counters')
    return {'rtc_seconds': int(rtc), 'boot_file_mtime': int(mtime), 'first_guest_utc': f'2027-01-02T{first_utc}Z',
            'clients_frames_and_ms': clients, 'published_frames': int(published), 'slots_mask': int(slots, 16),
            'late_candidates': int(late)}


def clock_offsets(samples):
    require(len(samples) == 9 and all(start < end for start, end, _ in samples), 'wrong UTC bracket count or order')
    lower = max(guest * NANOSECONDS - end for _, end, guest in samples)
    upper = min((guest + 1) * NANOSECONDS - start for start, _, guest in samples)
    require(-NANOSECONDS < lower < upper < NANOSECONDS, 'UTC offset outside the recorded subsecond range')
    return [lower, upper]


def replay(directory, record, original):
    for name, expected in record['archive'].items():
        require(fingerprint(directory / name) == expected, f'archive input differs: {name}')
    selected, menu_end = menu(directory, RUN, 'in')
    resumed, _ = menu(directory, RUN, 'out')
    previous, previous_rx = b'', b''
    for name in ('first-prompt', 'first-read', 'first-serial'):
        raw = (directory / f'{name}.bin').read_bytes()
        rx = (directory / f'{name}.rx').read_bytes()
        require(raw.startswith(previous) and rx.startswith(previous_rx) and rx.endswith(raw),
                f'{name} is not a continued slice of the serial recording')
        if name == 'first-prompt':
            require(rx[:menu_end].endswith(b'Enter choice: '), 'CBoot menu selection not present')
        if name == 'first-read':
            require(f'{original["frame"]["sha256"]}  live.y4m\n' in console(raw),
                    'first live frame checksum missing')
        previous, previous_rx = raw, rx
    text = console(raw)
    require(text_excerpt(text) == (HERE / 'transcript.txt').read_text(), 'public serial excerpts differ')
    expected_client = record['archive']['hdmi-read']['sha256']
    contains(text, (f'{expected_client}  hdmi-read',), 'guest acceptance program checksum')
    frame(directory / 'first-read.y4m', original['frame'])
    receipt = (directory / 'studio-receipt.txt').read_text(encoding='ascii')
    expect = original['frame']
    fields(rf'^{expect["bytes"]}\n{expect["sha256"]}  \S+\.y4m$', receipt, 'Studio transfer byte count and digest')
    require((directory / 'source-tree').read_text().strip() == record['source_tree'], 'build source tree differs')

    measure = json.loads((directory / 'wall77.json').read_bytes())
    base, = fields(r'^waiting for one CBoot menu at offset (\d+)$',
                   (directory / 'menu77-in.txt').read_text(), 'serial-mirror origin')
    start, end = [measure[key] - int(base) for key in ('first', 'last')]
    require(0 <= start < end <= len(rx), 'UTC serial offsets outside the capture')
    window = rx[start:end]
    samples = measure['samples']
    values = re.findall(r'(?:^|\$ )date -u \+%s\n(\d+)\n', console(window))
    bounds = clock_offsets(samples)
    require(sha256(window) == measure['serial_sha256'] and list(map(int, values)) == [row[2] for row in samples]
            and bounds == [measure['offset_lower_ns'], measure['offset_upper_ns']], 'UTC bracket evidence differs')

    return {'selected_ns': selected, 'returned_ns': resumed, 'wall_samples': samples, 'wall_offset_ns': bounds,
            'ubuntu': ubuntu(directory, RUN, original),
            'qemu': rehearsal(directory, {'image_sha256': record['archive']['KerubaHD77.Image']['sha256']},
                               original['alpine_fixture_sha256'])}


def check(archive, supplied_frame):
    original_raw = (HERE.parent / 'record.json').read_bytes()
    raw = (HERE / 'record.json').read_bytes()
    require(sha256(raw) == PIN and sha256(original_raw) == FIRST_PIN, 'public record changed')
    record, original = json.loads(raw), json.loads(original_raw)
    excerpt = (HERE / 'transcript.txt').read_text()
    require(sha256(excerpt.encode()) == record['excerpt_sha256']
            and serial_facts(excerpt, original['frame']) == record['serial'], 'public live-capture facts differ')
    require(clock_offsets(record['evidence']['wall_samples']) == record['evidence']['wall_offset_ns'],
            'public RTC bounds differ')
    date = datetime.fromtimestamp(record['evidence']['selected_ns'] // NANOSECONDS, timezone.utc).date()
    require(str(date) == original['date_utc'], 'wrong UTC capture date')
    require(fingerprint(HERE.parents[3] / 'xavier/hdmi-read.c') == record['archive']['hdmi-read.c'],
            'public acceptance client differs from its archived source')
    require(record['evidence']['ubuntu']['guards_sha256'] ==
            original['runs']['76']['evidence']['ubuntu']['guards_sha256'], 'eMMC guard pages differ from run 76')
    if archive is not None:
        require(replay(archive, record, original) == record['evidence'], 'archive replay differs from public record')
        print('77: private capture matches')
    if supplied_frame is not None:
        frame(supplied_frame, original['frame'])
        print('Supplied one-frame Y4M matches the first live read')
    print('Verified the public Xavier live HDMI record')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--archive', type=Path, help='unpacked Xavier run 77 capture directory')
    parser.add_argument('--frame', type=Path, help='original one-frame Y4M from the live client')
    args = parser.parse_args()
    try:
        check(args.archive, args.frame)
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
