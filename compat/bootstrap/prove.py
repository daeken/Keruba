#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the positive Verus checks using the release's Linux rust_verify driver.

The ordinary verification/verify.py runner also builds native tests and
checks deliberately wrong variants. Use linked.py to repeat those in a guest.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from verification.verify import BOOTSTRAP_LINKED, linked_at

WIDE = ('feature="bootstrap"',)
SERVER = ('feature="server-root"',)
PROFILES = {
    'x86-banks': {'server': SERVER, 'bootstrap': (*SERVER, 'feature="bootstrap"')},
    'range': {'bootstrap': WIDE},
    'space': {'bootstrap': WIDE},
    'frame-ids': {'bootstrap': WIDE},
    'retirement': {'two-banks': ('retirement_two_banks',)},
    **{name: {'server': ('server_root',)} for name in (
        'selection', 'priority', 'file-copy', 'futex-wake', 'resource-lifetime', 'pi-donation')},
}
XAVIER = ('keruba_xavier',)
XAVIER_PROFILES = {
    **{name: {'xavier': XAVIER} for name in ('elf-load', 'heap', 'handoff')},
    'selection': {'xavier': XAVIER, 'xavier-root': (*XAVIER, 'xavier_root')},
}
# The archived cold run added datagram-batch before the Xavier profiles.
ARCHIVED_COLD_REVISION = 'e98c618c523ce6a0142e4c22cc13b94c0eefd1c3'
FOCUS = ('range', 'frame-ids', 'x86-banks', 'arm-bootstrap', 'space')
RESULT = re.compile(r'^verification results:: (\d+) verified, (\d+) errors$', re.MULTILINE)


def cases(full, *, revision=None):
    items = {}
    suites = linked_at(revision)
    # Published bootstrap runs predate the Xavier verification profiles.
    archived = suites == BOOTSTRAP_LINKED or revision == ARCHIVED_COLD_REVISION
    for name in suites if full else FOCUS:
        path = f'verification/{name}/proof.rs'
        if full or name == 'arm-bootstrap':
            items[name] = (path, ())
        profiles = PROFILES.get(name, {})
        if not archived:
            profiles = {**profiles, **XAVIER_PROFILES.get(name, {})}
        for profile, cfg in profiles.items():
            if full or profile == 'bootstrap':
                items[f'{name}/{profile}'] = (path, cfg)
    if full:
        items['checked-byte-end'] = ('verification/checked_byte_end.rs', ())
        for name in ('authority', 'memory-plan'):
            items[name] = (f'crates/{name}/src/lib.rs', ())
    return items


def tally(text):
    matches = RESULT.findall(text)
    if len(matches) != 1 or matches[0][1] != '0' or not int(matches[0][0]):
        raise ValueError('expected one nonempty verification result with no errors')
    return int(matches[0][0])


def prove(args):
    os.chdir(ROOT)
    pin = json.loads(Path('verification/toolchain.lock.json').read_text())
    rust = args.rust.resolve()
    tools = args.verus.resolve()
    driver = tools / 'rust_verify'
    env = dict(os.environ, LD_LIBRARY_PATH=str(rust / 'lib'), VERUS_Z3_PATH=str(tools / 'z3'),
               RUST_MIN_STACK='16777216')
    version = json.loads(subprocess.check_output([driver, '--version', '--output-json'], env=env))['verus']
    if (version['version'], version['commit']) != (pin['verus']['release'], pin['verus']['commit']):
        raise ValueError('driver does not match verification/toolchain.lock.json')
    print('Verus', version['version'], version['commit'], flush=True)
    print(subprocess.check_output([tools / 'z3', '--version'], text=True, env=env).strip(), flush=True)
    items = cases(args.full)
    if args.only:
        all_cases = cases(True)
        items = {label: all_cases[label] for label in args.only}
    for i, (label, (path, cfg)) in enumerate(items.items(), 1):
        print(f'Verus check {i}/{len(items)} {label}', flush=True)
        command = [driver, '--sysroot', rust, '--no-cheating', '--num-threads', '1',
                   '--crate-type=lib', '--triggers-mode', 'silent']
        for name in cfg:
            command.extend(['--cfg', name])
        start = time.monotonic()
        result = subprocess.run([*command, path], text=True, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, env=env)
        print(result.stdout, flush=True, end='')
        result.check_returncode()
        tally(result.stdout)
        print(f'Verus passed {label} {time.monotonic() - start:.2f}s', flush=True)
    print(f'Verus complete {len(items)} checks', flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--rust', type=Path, default=Path('/opt/rust'))
    parser.add_argument('--verus', type=Path, default=Path('/opt/verus'))
    group = parser.add_mutually_exclusive_group()
    group.add_argument('--full', action='store_true', help='include every positive proof configuration')
    group.add_argument('--only', choices=cases(True), nargs='+')
    prove(parser.parse_args())
