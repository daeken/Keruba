#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the opt-in Xavier ext4 Image and rehearse two boots of a private copy."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import linux_smp
from xavier import OUT, check
from xavier_linux import build_images, header, rehearsal

FOLDER = OUT / 'root-alpine'
ARGS = ('console=ttyAMA0 root=/dev/vda rootfstype=ext4 rw init=/sbin/init '
        'keruba.audit=memory keruba.cpus=4')
DISK = (b'uname -a\ncat /sys/devices/system/cpu/online\n'
        b'cat /var/lib/xavier-ext4-marker\n'
        # Keep 20 children live together. With only 16 task slots the
        # Xavier could not start a Git clone during a Rust build.
        b"sh -c 'p=; for i in $(seq 20); do sleep 60 & p=\"$p $!\"; done; "
        b"set -- $p; if [ $# = 20 ] && kill -0 $p; then echo children-live=$#; fi; kill $p; wait'\n")
NETWORK = (b'ifconfig eth0\n'
           b'cat /proc/net/route\n'
           b'ifconfig eth0 10.0.2.15 netmask 255.255.255.0 up\n'
           b'ip link show\n'
           b'ip addr show\n'
           b'ip route show\n'
           b'route -n\n'
           b'cat /proc/net/route /proc/net/pnp\n'
           # The resolver must be a seekable byte-for-byte snapshot. Some
           # clients use its size rather than reading until EOF.
           b'cat /proc/net/pnp | cmp - /etc/resolv.conf && '
           b'echo resolver-bytes=$(stat -Lc %s /etc/resolv.conf)\n'
           b'ping -c 2 -W 1 10.0.2.2\n'
           b'ping -c 1 -W 1 -s 1472 10.0.2.2\n')


def digest(path):
    total = sha256()
    with path.open('rb') as stream:
        while chunk := stream.read(1 << 20):
            total.update(chunk)
    return total.hexdigest()


def verify_shutdown(lines, cpus=4):
    # BusyBox init launches poweroff as a child. Other tasks can still be
    # running at the stop sample. Require an actual return for each one
    # and all secondary CPUs parked before the final MMU audit.
    events = [i for i, line in enumerate(lines)
              if line.startswith(b'Keruba SMP ') and line != f'Keruba SMP online={cpus}'.encode()]
    check(len(events) == cpus + 2 and events[-1] - events[0] == cpus + 1, 'incomplete SMP shutdown')
    try:
        result = linux_smp.ref.parse_keruba_shutdown([lines[i] for i in events], cpus)
    except linux_smp.ref.ObservationError as error:
        raise ValueError(str(error)) from error
    returns = sum('drained_tid' in core for core in result['per_cpu'])
    check(returns == result['outstanding_at_stop'], 'missing worker return')
    tail = lines[events[-1] + 1:]
    check(len(tail) == 2 and tail[0].startswith(b'Keruba MMU drained=')
          and tail[1] == b'Keruba power down', 'incomplete final drain')


def verify(data, second, cpus=4, *, ethernet=True):
    text = data.replace(b'\r', b'')
    marker = b'marker persisted' if second else b'marker written and synced'
    disk = (b'Keruba / QEMU virt / Xavier layout', b'Keruba root /dev/vda ext4 read_only=false',
            b'Keruba EL0 /sbin/init ', f'Keruba SMP online={cpus}'.encode(), b'/dev/root / ext4 rw,',
            b'xavier-ext4: sysfs mounted', b'xavier-ext4: ' + marker,
            b'\nchildren-live=20\n', b'xavier-ext4: ready', b'Alpine Linux 3.25.1 / aarch64 (ext4 root)',
            f'\n0-{cpus - 1}\n'.encode(), b'\nkeruba-xavier-ext4-persistence-v1\n',
            b'Keruba power down\n')
    network = (b'inet 10.0.2.15/24 brd 10.0.2.255 scope global eth0',
               b'10.0.2.0/24 dev eth0 scope link  src 10.0.2.15',
               b'Kernel IP routing table', b'eth0\t0002000A\t00000000\t0001\t',
               b'\n#MANUAL\n', b'\nresolver-bytes=8\n',
               b'2 packets transmitted, 2 packets received, 0% packet loss',
               b'1 packets transmitted, 1 packets received, 0% packet loss',
               b'1480 bytes from 10.0.2.2: seq=0 ttl=')
    for value in disk + (network if ethernet else ()):
        check(text.count(value) == 1, f'missing or repeated {value!r}')
    for cpu in range(cpus):
        ident = f'Keruba CPU {cpu} affinity={cpu:#x} timer=30\n'.encode()
        check(text.count(ident) == 1, f'missing or repeated {ident!r}')
    verify_shutdown(text.splitlines(), cpus)
    if ethernet:
        for value in (b'link/ether 52:54:00:12:34:56', b'mtu 1500 state UP'):
            check(text.count(value) == 2, f'ip link and ip addr disagree on {value!r}')
    else:
        check(b'eth0' not in text, 'storage-only boot enumerated Ethernet')
    for value in (b'Keruba initrd ', b'panic', b'failed', b'errno', b'Keruba boot refused'):
        check(value not in text, f'unexpected {value!r}')


def smoke(qemu, source, folder=FOLDER, *, cpus=4, ethernet=True):
    check(source.is_file() and source.stat().st_size in (64 << 20, 96 << 20, 128 << 20),
          'use a fresh compat/xavier/alpine_ext4.py fixture')
    original = digest(source)
    image = digest(folder / 'Image')
    output = folder / 'rehearsal'
    output.mkdir(exist_ok=True)
    logs = []
    with tempfile.TemporaryDirectory(dir=folder) as name:
        copy = Path(name) / 'private.ext4'
        shutil.copyfile(source, copy)
        check(digest(copy) == original, 'root copy mismatch')
        args = ARGS.replace('keruba.cpus=4', f'keruba.cpus={cpus}')
        command = rehearsal(qemu, folder, cpus, None, 'virt-root', args, ethernet=ethernet, disk=copy)
        script = DISK + (NETWORK if ethernet else b'') + b'exit\n'
        for index in (1, 2):
            path = output / f'boot-{index}.bin'
            with path.open('wb') as stdout, path.with_suffix('.stderr').open('wb') as stderr:
                subprocess.run(command, input=script, stdout=stdout, stderr=stderr,
                               timeout=90, check=True)
            verify(path.read_bytes(), index == 2, cpus, ethernet=ethernet)
            logs.append({'boot': index, 'serial': digest(path), 'disk_after': digest(copy)})
    check(digest(source) == original and original != logs[0]['disk_after'],
          'fixture changed or first boot left no changes')
    check(digest(folder / 'Image') == image, 'kernel changed during smoke test')
    record = {'machine': 'QEMU virt', 'cpus': cpus, 'args': args, 'image': image,
              'ethernet': ethernet,
              'fixture': original, 'boots': logs}
    (output / 'record.json').write_text(json.dumps(record, indent=2) + '\n')
    print('QEMU virt booted Alpine from ext4 twice. Marker persisted. Original image unchanged.')


def check_existing(args, folder):
    # Snapshot a board-built image without invoking cargo or replacing
    # either the regular build or the user's input files.
    payload = args.kernel.read_bytes()
    header(payload)
    with (folder / 'Image').open('xb') as out:
        out.write(payload)
    print('prebuilt Image', len(payload), sha256(payload).hexdigest(), flush=True)
    smoke(args.qemu, args.smoke, folder, cpus=args.cpus, ethernet=not args.storage_only)
    check(digest(args.kernel) == sha256(payload).hexdigest(), 'input kernel changed')


# Private, unmodified NVIDIA R32.6.1 files from this Xavier. Never fetch
# these during a build or add them to a checkout or public result.
NETLIST = {
    'NETD_img.bin': (98720, 'c5eccf6ecfe0e1eaa60edbdbb2b75f0da262ba8f15bc74dbd443618dc103bb67'),
}
GRAPHICS = {
    'acr_ucode.bin': (20992, '5fd7cae9bdb9f1b12f45d1467ae23039137d46f2d1c9ff5389f4acd86c2768b5'),
    'fecs.bin': (528, 'db7262128a8627bc6444af8f7efad0d76d4d2d6b788e291a60c4adb7cebfe1b1'),
    'fecs_sig.bin': (108, '0b1c8aa1c8ee225fe095ab574d0d9d0902301dca9617673c9ce4261e6d34bd95'),
    'gpccs.bin': (528, '06d61e7b8cc74aaeb804d444082a3c52ebfbaaec9bdad74de2b9f90c8a33c27c'),
    'gpccs_sig.bin': (108, '8554b34f7716511f092ea00d2fc81916eadb13b77f3ed33c1f493538c7754d81'),
    'gpmu_ucode_desc.bin': (656, 'e589519026b1918f01a1dbd4ba64945068a864e8b3d307976f1d7a2dd713afac'),
    'gpmu_ucode_image.bin': (96512, 'a2f23c837412523c89d758a0ee7b9042e79d25567e6e433bed846b1901c2e68c'),
    'pmu_bl.bin': (1280, 'dcee20bfa564da6a8fadc21dd9e0087d45f630b8b18f8e296954a3b8f0e28173'),
    'pmu_sig.bin': (108, 'fdc3f446e4f5d6414c6baf1311dc4e09912ed401e7f19674f1eeff255fc16b5e'),
}


def configure_firmware(parser, args):
    for key in ('KERUBA_GV11B_FIRMWARE', 'KERUBA_GV11B_GR'):
        os.environ.pop(key, None)
    if args.gpu_gr and not args.gpu_firmware:
        parser.error('--gpu-gr requires --gpu-firmware')
    if not args.gpu_firmware:
        return
    if not args.gpu:
        parser.error('--gpu-firmware requires --gpu')
    folder = args.gpu_firmware.resolve()
    for name, (size, digest) in (NETLIST | (GRAPHICS if args.gpu_gr else {})).items():
        fw = folder / name
        if (not fw.is_file() or fw.stat().st_size != size or
                sha256(fw.read_bytes()).hexdigest() != digest):
            parser.error(f'--gpu-firmware needs the original Xavier R32.6.1 {name}')
    os.environ['KERUBA_GV11B_FIRMWARE'] = str(folder)
    if args.gpu_gr:
        os.environ['KERUBA_GV11B_GR'] = '1'


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--smoke', type=Path, metavar='IMAGE', help='fresh Alpine ext4 fixture')
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--cpus', type=int, choices=(2, 4, 8), default=4,
                        help='online CPU count for both QEMU boots')
    parser.add_argument('--storage-only', action='store_true',
                        help='use the root workspace without Ethernet or external Cargo packages')
    parser.add_argument('--hdmi-loopback', action='store_true',
                        help='temporarily show a moving test card or, with --gpu, a GPU-drawn sunset')
    parser.add_argument('--gpu-firmware', type=Path, metavar='DIR',
                        help='include the installed R32.6.1 GV11B production netlist in a private --gpu image')
    parser.add_argument('--gpu-gr', action='store_true',
                        help='opt in to GV11B graphics bring-up with the private R32.6.1 firmware')
    parser.add_argument('--kms', action='store_true',
                        help='expose the fixed HDMI mode through /dev/dri/card0 with --gpu')
    parser.add_argument('--gpu', action='store_true',
                        help='include native Xavier GV11B power and copy-engine bring-up')
    parser.add_argument('--capture', action='store_true',
                        help='include the AGX Xavier C5 and HD60 Pro capture driver')
    parser.add_argument('--kernel', type=Path, metavar='IMAGE',
                        help='test a prebuilt Xavier kernel instead of invoking Cargo')
    parser.add_argument('--out', type=Path, metavar='DIR',
                        help='new directory for the prebuilt kernel and both boot records')
    args = parser.parse_args()
    if args.hdmi_loopback and not args.capture:
        parser.error('--hdmi-loopback requires --capture')
    configure_firmware(parser, args)
    if args.kms and (not args.gpu or args.hdmi_loopback):
        parser.error('--kms requires --gpu and cannot be combined with --hdmi-loopback')
    if args.gpu and (args.kernel or args.storage_only):
        parser.error('--gpu requires a fresh network build')
    if args.capture and (args.kernel or args.storage_only):
        parser.error('--capture requires a fresh network build')
    if args.kernel is not None:
        if args.smoke is None:
            parser.error('--kernel requires --smoke')
        if args.out is not None:
            if args.out.exists() or args.out.is_symlink():
                parser.error('--out must be a new directory')
            args.out.mkdir(parents=True)
            check_existing(args, args.out)
        else:
            with tempfile.TemporaryDirectory() as temp:
                check_existing(args, Path(temp))
        return
    if args.out is not None:
        parser.error('--out requires --kernel')
    folder = OUT / 'root-storage' if args.storage_only else FOLDER
    features = 'xavier-root,paired' + ('' if args.storage_only else ',xavier-ethernet')
    if args.capture:
        folder = OUT / 'root-capture'
        features += ',xavier-capture'
        if args.hdmi_loopback:
            folder = OUT / 'root-loopback'
            features += ',xavier-hdmi-test'
    if args.gpu:
        folder = OUT / 'root-gpu'
        features += ',xavier-gpu'
        if args.kms:
            features += ',xavier-kms'
    build_images(folder, features, {})
    if args.smoke:
        smoke(args.qemu, args.smoke, folder, cpus=args.cpus, ethernet=not args.storage_only)


if __name__ == '__main__':
    main()
