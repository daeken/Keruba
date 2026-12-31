#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Validate persistent Ubuntu Server journals in a read-only x86-64 Linux guest."""
import argparse
from functools import partial
import json
from pathlib import Path
import runpy
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BASE = runpy.run_path(str(HERE / 'base_check.py'))
ARM = runpy.run_path(str(ROOT / 'compat/ubuntu/journal_check.py'))
LINUX, LINUX_SHA, X86, IMAGES = (BASE[name] for name in ('LINUX', 'LINUX_SHA', 'X86', 'IMAGES'))
SMOKE = ARM['SMOKE']
require, sha, write_json = (ARM[name] for name in ('require', 'sha', 'write_json'))
SCHEMA = 'keruba-ubuntu-journal-amd64/1'
PROBES = {'cloud': ARM['CLOUD_PROBE'], 'server': ARM['PROBE'].replace(b'| aarch64 |', b'| x86_64 |')}
command = partial(ARM['CONSOLE']['DISK']['fixture_command'], x86=True, accel='kvm')


def read_handoff(previous, current, identity):
    boot_id = ARM['BOOT_ID']
    require(boot_id.fullmatch(previous) and boot_id.fullmatch(current) and previous != current,
            'expected distinct handoff boot IDs')
    releases = (ARM['REF'].LINUX_VERSION, ARM['CONSOLE']['KERUBA_RELEASE'])
    require(identity in [f'Linux {release}' for release in releases], 'unexpected handoff Python identity')
    return previous, current, identity.encode()


def sources(args):
    if args.cloud_run is not None or args.handoff_run is not None:
        cloud = runpy.run_path(str(HERE / 'cloud_check.py'))
        if args.cloud_run is not None:
            return cloud['retained_journal_inputs'](args.cloud_run)
        return cloud['retained_handoff_inputs'](args.handoff_run)
    handoff = () if args.handoff is None else read_handoff(*args.handoff)
    return None, [(f'input-{i}', disk.expanduser().resolve(strict=True), None, *handoff)
                  for i, disk in enumerate(args.disk, 1)]


def run(args):
    retained, inputs = sources(args)
    inputs = list(inputs)
    handoff_modes = {bool(boot) for _, _, _, *boot in inputs}
    require(len(handoff_modes) == 1, 'expected a list of fresh journals or handoff journals')
    handoff, = handoff_modes
    archive = ARM['initramfs'](args.busybox, handoff=handoff, x86=True)
    out = args.out.expanduser().resolve()
    qemu = SMOKE['executable'](args.qemu)
    qemu_sha = sha(Path(qemu))
    kernel = out / 'linux.bzImage'
    initrd = out / 'verify.cpio'
    if args.review:
        require(initrd.read_bytes() == archive, 'verifier initramfs changed')
    else:
        reference = args.linux_image.expanduser().resolve(strict=True)
        require(sha(reference) == LINUX_SHA, 'unexpected reference Linux bzImage SHA-256')
        out.mkdir(mode=0o700, parents=True)
        initrd.write_bytes(archive)
        shutil.copyfile(reference, kernel)
    require(sha(kernel) == LINUX_SHA, 'verifier kernel changed')

    journals = []
    for case, source, expected, *boot in inputs:
        print(f'Checking persistent journal in {case}', flush=True)
        journals.append(ARM['verify_disk'](
            out / case, qemu, kernel, initrd, source, expected, args.timeout,
            probe=PROBES[args.probe], handoff=boot or None, review=args.review, command_for=command))
    require(initrd.read_bytes() == archive and sha(kernel) == LINUX_SHA,
            'verifier kernel or initramfs changed during verification')
    summary = {'schema': SCHEMA,
               'cloud_run': str(retained) if args.cloud_run is not None else None,
               'handoff_run': str(retained) if args.handoff_run is not None else None,
               'probe': args.probe, 'linux_sha256': LINUX_SHA, 'qemu_sha256': qemu_sha,
               'qemu_version': BASE['qemu_version'](qemu), 'accel': 'kvm',
               'initramfs_sha256': sha(initrd), 'journals': journals}
    report = out / 'result.json'
    if args.review:
        require(json.loads(report.read_text()) == summary, 'journal record changed on independent review')
    else:
        write_json(report, summary)
    print(f'PASS {len(journals)} x86-64 persistent Ubuntu journal checks ({report})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new directory for private verifier disks and logs, or a retained run')
    cli.add_argument('--review', action='store_true', help='recheck retained evidence without booting QEMU')
    inputs = cli.add_mutually_exclusive_group(required=True)
    inputs.add_argument('--cloud-run', type=Path, help='complete retained x86-64 cloud_check.py run directory')
    inputs.add_argument('--handoff-run', type=Path, help='complete retained x86-64 cloud disk handoff directory')
    inputs.add_argument('--disk', type=Path, action='append', help='cleanly shut down Ubuntu Server disk, repeatable')
    cli.add_argument('--probe', choices=tuple(PROBES), default='cloud', help='expected probe for a direct disk')
    cli.add_argument('--handoff', nargs=3, metavar=('PREVIOUS_BOOT', 'CURRENT_BOOT', 'PYTHON_IDENTITY'),
                     help='check both boots and the exact Python service message in a single direct disk')
    cli.add_argument('--busybox', type=Path, default=IMAGES['BUSYBOX'], help='pinned static x86-64 BusyBox')
    cli.add_argument('--linux-image', type=Path, default=LINUX)
    cli.add_argument('--qemu', default=X86['DEFAULT_QEMU'])
    cli.add_argument('--timeout', type=int, default=90, help='seconds per verifier boot')
    args = cli.parse_args(argv)
    if args.disk is None and args.probe != 'cloud':
        cli.error('--probe server requires --disk')
    if args.handoff is not None and (args.disk is None or len(args.disk) != 1 or args.probe != 'cloud'):
        cli.error('--handoff requires exactly one --disk with the cloud probe')
    if not 1 <= args.timeout <= 900:
        cli.error('choose a boot timeout between 1 and 900 seconds')
    try:
        run(args)
    except (SMOKE['SmokeError'], OSError, RuntimeError, TypeError, ValueError, KeyError,
            subprocess.SubprocessError) as error:
        cli.exit(1, f'x86-64 Ubuntu journal check failed: {error}\n')


if __name__ == '__main__':
    main()
