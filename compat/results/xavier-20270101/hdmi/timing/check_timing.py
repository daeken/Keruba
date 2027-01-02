# SPDX-License-Identifier: MIT
"""Verify the Xavier timing comparison and optionally replay runs 79 and 80."""

import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import sys

HERE = Path(__file__).resolve().parent
HDMI = HERE.parent
sys.path[:0] = [str(HDMI), str(HDMI / 'loopback'), str(HDMI / 'live')]
from check import PIN as HDMI_PIN, console, contains, fields, fingerprint, require, ubuntu
from check_live import PIN as LIVE_PIN
from check_loopback import PIN as LOOPBACK_PIN, read_media

PIN = 'f3050db84efd8576a792c841410db30a94e6bd6c0b150091bc30be5f3afaf4f8'
CLIPS = ('loop.y4m.gz', 'second.y4m.gz', 'third.y4m.gz')
PROCESS = r'^sample [0-3] parent=\d+ child=\d+ exec=\d+ total=\d+ us \(avg x6\)$'
LATENCY = r'^lat (?:sleep|busy|video|full|armed) ms=\d+ calls=\d+ max=\d+us long=\d+'
EVENTS = re.compile('|'.join((PROCESS, LATENCY, r'^childlat=0$', r'^resumed=0$',
    r'^saved=minute\.y4m frames=3600 elapsed_ms=\d+$', r'^minute=0$',
    r'^Keruba HDMI (?:max_poll_us=\d+ max_copy_us=\d+|frames=\d+ slots=0xf late=\d+ stop=Ok\(\(\)\))$',
    r'^Keruba (?:PCIe C5 DMA off Ok\(\(\)\)|loopback changes=479 original restored=true|power down)$',
)), re.M)


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def public_record(directory, pin):
    raw = (directory / 'record.json').read_bytes()
    require(digest(raw) == pin, f'{directory.name} record changed')
    return json.loads(raw)


def section(run, text):
    # An asynchronous restore line can follow a serial shell prompt.
    clean = text.replace('keruba-alpine$ Keruba loopback changes=', 'Keruba loopback changes=')
    lines = '\n'.join(match[0] for match in EVENTS.finditer(clean))
    return f'[run {run}]\n{lines}\n'


def clip_arrivals(text, count):
    rows = re.findall(r'^clip (\d\d) us ((?:\d+ ?){8})$', text, re.M)
    require([int(index) for index, _ in rows] == list(range(0, 64, 8)) * count,
            'missing or out-of-order clip timestamp rows')
    data = [int(value) for _, group in rows for value in group.split()]
    return [data[i:i + 64] for i in range(0, len(data), 64)]


def clip_intervals(arrivals, skips):
    gaps = [later - earlier for earlier, later in zip(arrivals, arrivals[1:])]
    require(len(gaps) == 63 and min(gaps) > 0, 'bad elapsed times in a 64-frame clip')
    return {'extent_us': [arrivals[0], arrivals[-1]], 'interval_us': [min(gaps), median(gaps), max(gaps)],
            'jumps': [[index, missing, gaps[index - 1]] for index, missing in skips]}


def summarize_media(directory, reference):
    result = {}
    for name, count in (('first-pattern.y4m', 1), *((name, 64) for name in CLIPS)):
        facts = read_media(directory / name, count, reference)
        markers = facts.pop('markers')
        facts['positions'] = len(set(markers))
        facts['jump_markers'] = [[markers[i - 1] + 1, markers[i] + 1] for i, _ in facts['skips']]
        result[name] = facts
    return result


def replay(directory, run, record, original, loopback):
    for name, proof in record['inputs'][run].items():
        require(fingerprint(directory / name) == proof, f'{run}: archived {name} differs')
    raw = (directory / 'first-serial.bin').read_bytes()
    require((directory / 'first-serial.rx').read_bytes().endswith(raw), f'{run}: final serial suffix differs')
    text = console(raw)
    tools = [name for name in record['tools'] if run == '80' or name != 'hdmi-read']
    for name in tools:
        tool = record['tools'][name]
        require(fingerprint(directory / name) == tool['binary'] and
                fingerprint(directory / f'{name}.c') == tool['source'], f'{run}: {name} build inputs differ')
        contains(text, (f'{tool["binary"]["sha256"]}  {name}',), f'{run}: guest {name} digest')
    if run == '79':
        media = loopback['media']
        names = CLIPS[:2]
    else:
        require(raw.startswith((directory / 'first-restore.bin').read_bytes()), 'run 80 restore capture is not a serial prefix')
        media = summarize_media(directory, loopback['samples'])
        require(media == record['media_80'], 'run 80 replayed chart or motion differs')
        names = CLIPS
        for name, facts in media.items():
            contains(text, (f'{facts["sha256"]}  {name.removesuffix(".gz")}',), 'guest original media digest')
            if name.endswith('.gz'):
                stored = record['inputs']['80'][name]
                contains(text, (f'{stored["sha256"]}  {name}', f'{stored["bytes"]} {name}'), 'guest compressed media')
        frame_sha = original['frame']['sha256']
        contains(text, (f'{frame_sha}  /dev/hdmi-boot.y4m', f'{frame_sha}  restored.y4m',
                        f'{frame_sha}  minute.y4m', 'restored_cmp=0', 'minute=0'), 'restored still and retest digest')
        require((directory / 'source-tree').read_text().strip() == record['source_tree'], 'run 80 source tree differs')
        require(ubuntu(directory, '80', original) == record['postboot_80'], 'Ubuntu evidence differs')
    intervals = [clip_intervals(stamps, media[name]['skips'])
                 for name, stamps in zip(names, clip_arrivals(text, len(names)))]
    require(intervals == record['clip_timing'][run], f'{run}: measured clip intervals differ')
    return section(run, text)


def check(before, after):
    record = public_record(HERE, PIN)
    original = public_record(HDMI, HDMI_PIN)
    live = public_record(HDMI / 'live', LIVE_PIN)
    loopback = public_record(HDMI / 'loopback', LOOPBACK_PIN)
    excerpt = (HERE / 'transcript.txt').read_text()
    require(digest(excerpt.encode()) == record['excerpt_sha256'], 'public timing transcript changed')
    for name, old, run in (('hdmi-read', live, None), ('hdmi-clip', loopback, '79')):
        files = old['archives'][run] if run else old['archive']
        require(record['tools'][name] == {'binary': files[name], 'source': files[f'{name}.c']},
                f'{name} differs from its prior recorded build')
    elapsed, = fields(r'^saved=minute\.y4m frames=3600 elapsed_ms=(\d+)$', excerpt, 'run 80 sustained capture')
    require(record['elapsed_3600_ms'] == [live['serial']['clients_frames_and_ms']['minute'][1], int(elapsed)],
            'sustained comparison differs from public records')
    require(record['postboot_80']['guards_sha256'] == original['runs']['76']['evidence']['ubuntu']['guards_sha256'],
            'eMMC guard digest differs from prior checks')
    for prefix, archive in (('79', before), ('80', after)):
        if archive is not None:
            require(replay(archive, prefix, record, original, loopback) in excerpt,
                    f'{prefix}: public timing transcript does not match archive')
            print(f'{prefix}: private replay matches')
    print('Verified the public Xavier HDMI timing comparison')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--before-archive', type=Path, help='unpacked run 79 capture directory')
    parser.add_argument('--archive', type=Path, help='unpacked run 80 capture directory')
    args = parser.parse_args()
    try:
        check(args.before_archive, args.archive)
    except (OSError, ValueError) as error:
        parser.exit(1, f'{error}\n')
