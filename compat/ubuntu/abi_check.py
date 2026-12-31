#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise syscall combinations inside two fresh Ubuntu Server guests."""
import argparse
from functools import partial
import json
from pathlib import Path
import runpy
import shlex
import subprocess

HERE = Path(__file__).resolve().parent
AMD = runpy.run_path(str(HERE.parent / 'x86_64/ubuntu/cloud_check.py'))
CHECK, HANDOFF, require, sha = (AMD[k] for k in ('CHECK', 'HANDOFF', 'require', 'sha'))
GUEST = HERE / 'abi_guest.py'
EXPECTED = [f'ABI-CHECK check_{item} ok' for item in ('memory', 'vectors', 'packets', 'fork', 'clocks')]
EXPECTED.append('ABI-CHECK exit=0')


def drive(platform):
    """Send the checked-in source over the existing guest console."""
    steps = CHECK['drive'](True, platform=platform)
    prompt = CHECK['CONSOLE']['PROMPT']
    target = '/run/keruba-abi.py'
    lines = GUEST.read_text(encoding='utf-8').splitlines()
    commands = []
    # Stay within the serial input queue, even when the shell quotes a line.
    for index in range(0, len(lines), 4):
        redirection = '>>' if index else '>'
        args = shlex.join(lines[index:index + 4])
        command = f"printf '%s\\n' {args} {redirection} {target}\n".encode()
        require(len(command) < 512, 'guest input line too long')
        commands.append((prompt, command))
    commands.append((prompt, f"/usr/bin/python3 -I -S {target} && echo 'ABI-CHECK exit=0'\n".encode()))
    return steps[:-2] + commands + steps[-2:]


def check_probe(raw):
    lines = CHECK['serial_lines'](raw)
    output = [line for line in lines if line.startswith('ABI-CHECK ')]
    require(output == EXPECTED, f'unexpected ABI observations {output!r}')
    require(lines.index('CLOUD-CHECK BEGIN') < lines.index(output[0])
            < lines.index(output[-1]) < lines.index('CLOUD-CHECK END'), 'probe outside the console run')
    return output


def inputs(source, cpus):
    """Revalidate a complete cloud run before using its pristine disk and Linux control."""
    machine = json.loads((source / 'machine.json').read_bytes())
    original = json.loads((source / 'result.json').read_bytes())
    x86 = machine['schema'] == AMD['SCHEMA']
    if x86:
        require(machine['profile'] == 'cloud' and machine['accel'] == 'kvm', 'expected a cloud KVM run')
        require(original['machine'] == machine, 'cloud VM description changed')
        platform, names = AMD['NATIVE'], AMD['BASE']['KERNELS']
        linux_sha = AMD['BASE']['LINUX_SHA']
        disk_sha = AMD['IMAGES']['PROFILES']['cloud'].disk_sha256
        check_disk = partial(AMD['IMAGES']['check'], 'cloud')
    else:
        require(machine['schema'] == CHECK['SCHEMA'], 'expected an AArch64 cloud run')
        require(all(original[key] == value for key, value in machine.items() if key != 'qemu'),
                'cloud VM description changed')
        platform, names = CHECK['ARM'], {k: f'{k}.Image' for k in ('linux', 'keruba')}
        linux_sha, disk_sha = CHECK['REF'].LINUX_IMAGE_SHA, CHECK['CLOUD']['DISK_SHA']
        check_disk = CHECK['CLOUD']['check']
    pristine, qemu = source / 'pristine.img', machine['qemu']
    require(cpus in machine['cpus'] and sha(Path(qemu)) == machine['qemu_sha256'], 'wrong VM configuration')
    require(sha(pristine) == disk_sha == original['disk_sha256'], 'changed Ubuntu disk')
    kernels = {key: sha(source / name) for key, name in names.items()}
    require(kernels == original['kernels'] and kernels['linux'] == linux_sha, 'changed guest kernel')
    return machine, platform, names, kernels, disk_sha, check_disk


def run(out, source, cpus, review, timeout):
    machine, platform, names, kernels, disk_sha, check_disk = inputs(source, cpus)
    pristine, qemu = source / 'pristine.img', machine['qemu']
    x86 = machine['schema'] == AMD['SCHEMA']
    requests = drive(platform)
    if not review:
        out.mkdir(mode=0o700, parents=True)
    results = []
    for system in ('linux', 'keruba'):
        print(f"Checking {platform.machine} {system} with {cpus} vCPU{'s' if cpus != 1 else ''}", flush=True)
        case = out / system
        kernel, disk = source / names[system], case / 'root.img'
        if x86:
            command = AMD['BOOT']['command']('cloud', qemu, kernel, disk, cpus)
        else:
            command = CHECK['SYSTEMD_CONSOLE']['command'](qemu, kernel, disk, cpus, cloud=True)
        if not review:
            HANDOFF['boot_case'](case, pristine, disk_sha, command, timeout, requests)
        record = CHECK['inspect_case'](case, command, disk_sha, system, cpus, True, requests,
                                       platform=platform, check_disk=check_disk)
        record['abi'] = check_probe((case / 'serial.bin').read_bytes())
        require(not disk.samefile(pristine) and record['after'] != disk_sha, 'expected a private boot disk')
        results.append(record)
    report = {'arch': platform.machine, 'guest_sha256': sha(GUEST), 'qemu_sha256': machine['qemu_sha256'],
              'kernels': kernels, 'cpus': cpus, 'boots': results}
    path = out / 'result.json'
    if review:
        require(json.loads(path.read_bytes()) == report, 'changed observations')
    else:
        CHECK['write_json'](path, report)
    print(f'PASS {platform.machine} Ubuntu syscall checks ({path})')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('out', type=Path)
    parser.add_argument('--cloud-run', type=Path, required=True, help='retained cloud_check.py directory')
    parser.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    parser.add_argument('--review', action='store_true')
    parser.add_argument('--timeout', type=int, default=1800)
    args = parser.parse_args()
    try:
        run(args.out.resolve(), args.cloud_run.resolve(strict=True), args.cpus, args.review, args.timeout)
    except (ValueError, KeyError, OSError, RuntimeError, subprocess.SubprocessError) as exc:
        parser.exit(1, f'Ubuntu syscall check error: {exc}\n')


if __name__ == '__main__':
    main()
