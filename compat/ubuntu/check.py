#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Boot Ubuntu Base twice on each kernel and review the retained evidence."""
import argparse
from functools import partial
import json
from pathlib import Path
import re
import runpy
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
CONSOLE = runpy.run_path(str(HERE / 'console.py'))
EXT4 = CONSOLE['BASE']['EXT4']
REF = CONSOLE['REF']
SMOKE = CONSOLE['SMOKE']
sha = CONSOLE['sha']
SYSTEMS = ('keruba', 'linux')
PHASES = ('write', 'reboot')

OBSERVE = r'''/usr/bin/cat /etc/os-release
printf 'bash=%s\n' "$BASH_VERSION"
/bin/dash -c 'printf "dash=%s\n" "$((6 * 7))"'
/usr/bin/dpkg-query -W bash dash libc6
/usr/bin/grep '^PRETTY_NAME=' /etc/os-release
/usr/bin/apt --version
printf 'ubuntu-pipeline\n' | /usr/bin/tr '[:lower:]' '[:upper:]'
test "$PWD" = /root
proc= run=
while read -r source target kind rest; do
    case "$target" in
        /proc) proc=$kind ;;
        /run) run=$kind ;;
    esac
done </proc/mounts
printf 'mounts=%s:%s\n' "$proc" "$run"
'''
WORKLOAD = {
    'write': r'''test ! -e /root/keruba-ubuntu-check
test ! -e /run/keruba-ubuntu-check
bb=/opt/keruba/busybox
cg=/run/cg
$bb mkdir "$cg"
$bb mount -n -t cgroup2 -o nosuid,nodev,noexec,nsdelegate cgroup2 "$cg"
$bb mkdir "$cg/demo" "$cg/demo/sub"
echo $$ > "$cg/demo/sub/cgroup.procs"
read -r path < /proc/self/cgroup
echo cg-self="$path"
read -r pid < "$cg/demo/sub/cgroup.procs"
test "$pid" -eq "$$"
$bb grep -q '^populated 1' "$cg/demo/cgroup.events"
if $bb rmdir "$cg/demo/sub" 2>/dev/null; then exit 81; fi
/bin/dash -c 'read -r path </proc/self/cgroup; echo cg-child="$path"'
echo 0 > "$cg/cgroup.procs"
read -r path < /proc/self/cgroup
echo cg-back="$path"
$bb grep -q '^populated 0' "$cg/demo/cgroup.events"
$bb rmdir "$cg/demo/sub" "$cg/demo"
$bb umount -n "$cg"
printf '%s\n' ubuntu-durable > /root/keruba-ubuntu-check
printf '%s\n' ubuntu-volatile > /run/keruba-ubuntu-check
/usr/bin/cat /root/keruba-ubuntu-check /run/keruba-ubuntu-check
''',
    'reboot': r'''/usr/bin/cat /root/keruba-ubuntu-check
test ! -e /run/keruba-ubuntu-check
echo ubuntu-volatile-cleared
''',
}
RELEASE = '''PRETTY_NAME="Ubuntu 26.04.1 LTS"
NAME="Ubuntu"
VERSION_ID="26.04"
VERSION="26.04.1 LTS (Resolute Raccoon)"
VERSION_CODENAME=resolute
ID=ubuntu
ID_LIKE=debian
HOME_URL="https://www.ubuntu.com/"
SUPPORT_URL="https://help.ubuntu.com/"
BUG_REPORT_URL="https://bugs.launchpad.net/ubuntu/"
PRIVACY_POLICY_URL="https://www.ubuntu.com/legal/terms-and-policies/privacy-policy"
UBUNTU_CODENAME=resolute
LOGO=ubuntu-logo'''.splitlines()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def identity_probe(machine='aarch64'):
    return rf"""uname=$(/usr/bin/uname -srm)
[[ "$uname" = "$(</proc/sys/kernel/ostype) $(</proc/sys/kernel/osrelease) {machine}" ]]
[[ "$(/usr/bin/uname -v)" = "$(</proc/sys/kernel/version)" ]]
[[ "$(</proc/version)" = "Linux version $(</proc/sys/kernel/osrelease) "* ]]
echo "$uname"
"""


def drive(phase, *, legacy=False):
    script = "shopt -q login_shell && [[ $- == *m* ]] && /bin/bash -euo pipefail -s <<'UBUNTU-CHECK'\n"
    script += 'echo UBUNTU-BEGIN\n' + ('/usr/bin/uname -sm\n' if legacy else identity_probe())
    script += OBSERVE + WORKLOAD[phase]
    script += "echo UBUNTU-END\nUBUNTU-CHECK\nprintf '\\nUBUNTU-STATUS:%s\\n' \"$?\"\n"
    return [(CONSOLE['PROMPT'], script.encode()), (b'\r\nUBUNTU-STATUS:', b'exit\n')]


def serial_observation(raw, system, cpus, *, entry='EL0'):
    text = raw.decode().replace('\r', '')
    lines = text.splitlines()
    diagnostics = ('Kernel panic', 'panicked at', 'Oops:', ' BUG: ', 'Keruba disk shutdown errno', 'Keruba block timeout',
                   'cannot set terminal process group', 'no job control in this shell',
                   'error while loading shared libraries')
    require(not any(message in text for message in diagnostics), 'unexpected guest diagnostic')
    markers = ('UBUNTU-BEGIN', 'UBUNTU-END', 'UBUNTU-STATUS:0')
    require(all(lines.count(marker) == 1 for marker in markers), 'missing or duplicated observation')
    require([line for line in lines if line.startswith('UBUNTU-STATUS:')] == ['UBUNTU-STATUS:0'],
            'ambiguous shell status')
    start, end, status = (lines.index(marker) for marker in markers)
    require(start < end < status, 'out-of-order observation')
    boot = '\n'.join(lines[:start])
    shutdown = '\n'.join(lines[status + 1:])
    require('ubuntu# ' in boot, 'missing Ubuntu login prompt')
    if system == 'keruba':
        require(f'Keruba {entry} /sbin/init entry=' in boot and shutdown.rstrip().endswith('Keruba power down'),
                'incomplete Keruba boot or shutdown')
        if cpus == 4:
            require(boot.splitlines().count('Keruba SMP online=4') == 1
                    and SMOKE['guest_workers_parked'](shutdown.splitlines(), cpus),
                    'incomplete Keruba SMP shutdown')
    else:
        require('Run /sbin/init as init process' in boot and shutdown.rstrip().endswith('reboot: Power down')
                and re.search(r'EXT4-fs \(vda\): re-mounted .* ro\.', shutdown),
                'incomplete Linux boot or shutdown')

    observed = lines[start + 1:end]
    if system == 'linux':
        notice = r'\[\s*\d+\.\d+\] (?:random: crng init done|hrtimer: interrupt took \d+ ns)'
        observed = [line for line in observed if not re.fullmatch(notice, line)]
    return observed


def base_observations(identity, package_arch='arm64'):
    return [identity, *RELEASE,
            'bash=5.3.9(1)-release', 'dash=42', 'bash\t5.3-2ubuntu1', 'dash\t0.5.12-12ubuntu3',
            f'libc6:{package_arch}\t2.43-2ubuntu2.3', RELEASE[0], f'apt 3.2.0 ({package_arch})',
            'UBUNTU-PIPELINE', 'mounts=proc:tmpfs']


def check_serial(raw, system, cpus, phase, *, legacy=False):
    observed = serial_observation(raw, system, cpus)
    wanted = base_observations(CONSOLE['identity'](system, legacy=legacy))
    if phase == 'write':
        wanted.extend(['cg-self=0::/demo/sub', 'cg-child=0::/demo/sub', 'cg-back=0::/'])
    wanted.extend(['ubuntu-durable', 'ubuntu-volatile' if phase == 'write' else 'ubuntu-volatile-cleared'])
    require(observed == wanted, f'Ubuntu observations differ from the baseline: {observed!r}')


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + '\n')


def boot_case(case, source, command, phase, timeout, *, requests=None, before=None):
    case.mkdir()
    shutil.copyfile(source, case / 'root.img')
    if requests is None:
        requests = drive(phase)
    digest = sha(case / 'root.img')
    if before is not None:
        require(digest == before, f'initial disk changed before boot in {case}')
    write_json(case / 'launch.json', {'argv': command, 'before': digest})
    (case / 'stdin.bin').write_bytes(b''.join(data for _, data in requests))
    _, _, status = SMOKE['boot'](command, timeout, case, drive=requests)
    write_json(case / 'status.json', status)


def inspect_case(case, command, before, system, cpus, phase, *, requests=None,
                 validate=check_serial, expect_change=None, filesystem_check=None):
    require(json.loads((case / 'launch.json').read_text()) == {'argv': command, 'before': before},
            f'wrong QEMU command or initial disk in {case}')
    require((case / 'status.json').read_bytes() == b'0\n' and not (case / 'qemu-stderr.bin').read_bytes(),
            f'QEMU failed in {case}')
    if requests is None:
        requests = drive(phase)
    require((case / 'stdin.bin').read_bytes() == b''.join(data for _, data in requests),
            f'wrong serial input in {case}')
    try:
        validate((case / 'serial.bin').read_bytes(), system, cpus, phase)
    except ValueError as exc:
        raise ValueError(f'{case / "serial.bin"}: {exc}') from exc
    disk = case / 'root.img'
    digest = sha(disk)
    if expect_change is None:
        expect_change = phase == 'write'
    if expect_change:
        require(digest != before, f'guest disk did not change in {case}')
    if filesystem_check is None:
        filesystem_check = EXT4['check']
    report = filesystem_check(disk)
    return {'case': case.name, 'before': before, 'after': digest, 'e2fsck': report.splitlines()[-1],
            'serial_sha256': sha(case / 'serial.bin')}


def prepare(args, out):
    qemu = CONSOLE['qemu_binary'](args.qemu)
    linux = CONSOLE['linux_image'](args.linux_image)
    keruba = CONSOLE['keruba_image'](args.kernel)
    out.mkdir(mode=0o700, parents=True)
    CONSOLE['prepare_disk'](out / 'base.img', args.disk)
    shutil.copyfile(linux, out / 'linux.Image')
    shutil.copyfile(keruba, out / 'keruba.Image')
    write_json(out / 'machine.json', {'qemu': qemu, 'qemu_sha256': sha(Path(qemu)),
                                     'keruba_release': CONSOLE['KERUBA_RELEASE'],
                                     'cpus': [args.cpus] if args.cpus else [1, 4]})


def run(args):
    out = args.out.expanduser().resolve()
    if not args.review:
        prepare(args, out)
    machine = json.loads((out / 'machine.json').read_text())
    qemu = machine['qemu']
    legacy = args.review and 'keruba_release' not in machine
    require(legacy or machine['keruba_release'] == CONSOLE['KERUBA_RELEASE'], 'unexpected uname release')
    require(machine['cpus'] in ([1], [4], [1, 4]), 'unexpected CPU plan')
    require(sha(Path(qemu)) == machine['qemu_sha256'], 'QEMU executable digest changed')
    base = out / 'base.img'
    base_sha = sha(base)
    require(base_sha == CONSOLE['BASE_SHA'], 'unexpected pristine disk SHA-256')
    require(sha(out / 'linux.Image') == REF.LINUX_IMAGE_SHA, 'unexpected Linux Image SHA-256')
    boots = []
    for cpus in machine['cpus']:
        for system in SYSTEMS:
            previous, before = base, base_sha
            for phase in PHASES:
                case = out / f'{cpus}cpu-{system}-{phase}'
                argv = CONSOLE['command'](qemu, out / f'{system}.Image', case / 'root.img', cpus)
                print(f'Checking {case.name}', flush=True)
                requests = drive(phase, legacy=legacy)
                if not args.review:
                    boot_case(case, previous, argv, phase, args.timeout, requests=requests)
                record = inspect_case(case, argv, before, system, cpus, phase, requests=requests,
                                      validate=partial(check_serial, legacy=legacy))
                boots.append(record)
                previous, before = case / 'root.img', record['after']
    results = {'base_sha256': base_sha, 'keruba_sha256': sha(out / 'keruba.Image'),
               'qemu_sha256': machine['qemu_sha256'], 'cpus': machine['cpus'], 'boots': boots}
    report = out / 'result.json'
    if args.review:
        require(results == json.loads(report.read_text()), 'record changed on independent review')
    else:
        write_json(report, results)
    print(f'PASS {len(boots)} Ubuntu Base boots and filesystem checks ({report})')


def main(argv=None):
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new output directory, or retained directory for --review')
    cli.add_argument('--review', action='store_true', help='validate retained boots and rerun e2fsck')
    cli.add_argument('--cpus', type=int, choices=(1, 4), help='CPU count (default: run both counts)')
    cli.add_argument('--disk', type=Path, help='pristine Ubuntu Base disk to copy (default: build offline)')
    cli.add_argument('--kernel', type=Path, help='prebuilt network-enabled Keruba Image with large-root')
    cli.add_argument('--linux-image', type=Path, default=CONSOLE['LINUX'])
    cli.add_argument('--qemu', default='qemu-system-aarch64')
    cli.add_argument('--timeout', type=int, default=240, help='seconds per boot')
    args = cli.parse_args(argv)
    if not 1 <= args.timeout <= 900:
        cli.error('choose a boot timeout between 1 and 900 seconds')
    try:
        run(args)
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, TypeError, KeyError,
            subprocess.SubprocessError) as exc:
        cli.exit(1, f'Ubuntu Base check failed: {exc}\n')


if __name__ == '__main__':
    main()
