#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Show where recorded claims apply. This command never runs the verifier."""
import argparse
from functools import lru_cache
import json
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
ARCHES = ('aarch64', 'x86_64')
ROOTS = ('initramfs', 'disk', 'large-root', 'server-root', 'bootstrap')
NON_LINUX = {
    'host': 'Host',
    'standalone': 'Standalone',
    'contract': 'Design contract',
    'boot-aarch64': 'Arm boot',
    'probe-aarch64': 'Arm probe',
    'probe-x86_64': 'x86-64 probe',
}
LINUX = {
    'linux': 'All Linux images',
    'disk': 'Disk',
    'small': 'Initramfs and ordinary disk',
    'shared': 'Large and Server',
    'server-root': 'Server',
    'bootstrap': 'Developer',
    'network': 'Network',
    'paired': 'Paired user entry',
}
XAVIER = {
    'fixed-initramfs': 'Xavier fixed-pool initramfs',
    'root': 'Xavier NVMe or eMMC root',
    'capture': 'Xavier disk root with HDMI capture',
    'gpu': 'Xavier disk root with GPU',
    'gpu-capture': 'Xavier disk root with GPU and HDMI capture',
}
LABELS = {**NON_LINUX, **LINUX, **{f'xavier-{build}': label for build, label in XAVIER.items()}}
for feature, label in LINUX.items():
    for arch, name in zip(ARCHES, ('Arm', 'x86-64'), strict=True):
        LABELS[f'{feature}-{arch}'] = f'{name} Linux images' if feature == 'linux' else f'{name} {label}'
STATUS = {'verified': 'Verified', 'conditionally_verified': 'Conditional',
          'specified_unverified': 'Specified', 'unspecified': 'Unspecified'}


def selected(arch, root, network, paired=False):
    """Translate linux_build.sh image selection into the applicable tags."""
    if arch not in ARCHES or root not in ROOTS:
        raise ValueError('unknown Linux profile')
    tags = {'linux'}
    if root == 'bootstrap':
        tags.add('bootstrap')
        root, network = 'server-root', True
    if root != 'initramfs':
        tags.add('disk')
    if root in ('large-root', 'server-root'):
        tags.add('shared')
    else:
        tags.add('small')
    if root == 'server-root':
        tags.add('server-root')
    if network:
        tags.add('network')
    if paired or root == 'server-root':
        tags.add('paired')
    return tags | {f'{tag}-{arch}' for tag in tags}


@lru_cache(maxsize=None)
def source_lines(path):
    return (ROOT / path).read_text().splitlines()


def validate(claims):
    for claim in claims:
        name = claim['id']
        tags = claim['profiles']
        sites = claim['call_sites']
        if (not isinstance(tags, list) or not tags or len(tags) != len(set(tags))
                or not set(tags) <= LABELS.keys() or ('contract' in tags and len(tags) != 1)):
            raise ValueError(f'{name} has invalid profiles')
        if not isinstance(sites, list) or (not sites) != (tags == ['contract']):
            raise ValueError(f'{name} needs a call site or a design-only contract')
        if not isinstance(claim['use'], str) or not claim['use'].strip():
            raise ValueError(f'{name} needs a description of its use')
        seen = set()
        for site in sites:
            path, anchor = site['path'], site['anchor']
            if (not path or Path(path).is_absolute() or '..' in Path(path).parts
                    or not anchor.strip() or (path, anchor) in seen):
                raise ValueError(f'{name} has an invalid call site')
            seen.add((path, anchor))
            if not any(anchor in line for line in source_lines(path)):
                raise ValueError(f'{name} has a stale source anchor in {path}: {anchor!r}')


def render(claims, arch=None, root='initramfs', network=False, paired=False, *, xavier=None):
    validate(claims)
    if arch:
        tags = selected(arch, root, network, paired)
        claims = [c for c in claims if tags.intersection(c['profiles'])]
        title = f'{arch} {root}' + (' with networking' if 'network' in tags else '')
        if 'paired' in tags:
            title += ' · paired user entry'
    elif xavier:
        tag = f'xavier-{xavier}'
        claims = [c for c in claims if tag in c['profiles']]
        title = XAVIER[xavier]
    else:
        title = 'All profiles'
    lines = [
        f'# Proof inventory by caller — {title}', '',
        'These links identify uses of the [recorded claims](inventory.json). '
        'A status applies to the named contract. Callers and the whole image '
        'can have additional assumptions and open obligations.', '',
        'All Linux images can share anonymous pages through fork. Disk '
        'includes large-root and server-root, which also support shared files. '
        'Server also has immutable text and paired user entry. For smaller '
        'profiles select paired entry with `--paired`. '
        'The developer build adds more RAM and networking to Server. '
        'Networking is optional on other profiles. '
        'Multiple profile labels indicate alternative uses. Host programs, '
        'boot probes and standalone contracts have their own entries. '
        'Use `--xavier` with `fixed-initramfs`, `root`, `capture`, `gpu` or '
        '`gpu-capture` for the board-specific claims in those builds. '
        'Dynamic-pool descriptors are outside the '
        'fixed-pool codec claim.', '',
        'The source links give representative calls or entry points. The '
        '[generator](profiles.py) checks the named text is present. This is '
        'a navigation aid. Build selection and linkage are reviewed manually.', '',
        '| Claim | Status | Builds | Call sites or entry points | Use and limits |',
        '| --- | --- | --- | --- | --- |',
    ]
    for row in claims:
        labels = ', '.join(LABELS[tag] for tag in row['profiles'])
        calls = []
        for site in row['call_sites']:
            path = site['path']
            anchor = site['anchor'].strip().replace('|', r'\|')
            calls.append(f'[{Path(path).name}](../{path}) `{anchor}`')
        sites = '<br>'.join(calls) or 'Design only'
        lines.append(f"| `{row['id']}` | {STATUS[row['status']]} | {labels} | {sites} | {row['use']} |")
    return '\n'.join(lines) + '\n'


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    build = cli.add_mutually_exclusive_group()
    build.add_argument('--arch', choices=ARCHES, help='restrict to one standard Linux guest architecture')
    build.add_argument('--xavier', choices=XAVIER, help='show board-specific claims for this Xavier build')
    cli.add_argument('--root', choices=ROOTS, help='Linux root profile, defaults to initramfs')
    cli.add_argument('--network', action='store_true', help='include the network provider')
    cli.add_argument('--paired', action='store_true', help='include paired user entry (implied by Server)')
    args = cli.parse_args()
    if not args.arch and (args.root or args.network or args.paired):
        cli.error('choose --arch with a Linux build option')
    try:
        claims = json.loads((HERE / 'inventory.json').read_bytes())['claims']
        print(render(claims, args.arch, args.root or 'initramfs', args.network, args.paired,
                     xavier=args.xavier), end='')
    except (OSError, ValueError, TypeError, KeyError) as error:
        cli.error(str(error))


if __name__ == '__main__':
    main()
