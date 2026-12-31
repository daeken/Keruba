#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Install, exchange, and purge an offline Ubuntu Base package on Arm64."""
import argparse
from functools import partial
import json
from pathlib import Path
import runpy
import subprocess

HERE = Path(__file__).resolve().parent
CHECK = runpy.run_path(str(HERE / 'check.py'))
CONSOLE, REF, SMOKE = (CHECK[name] for name in ('CONSOLE', 'REF', 'SMOKE'))
require, sha, write_json = (CHECK[name] for name in ('require', 'sha', 'write_json'))
SYSTEMS = CHECK['SYSTEMS']

COMMON = r'''export DPKG_COLORS=never SOURCE_DATE_EPOCH=1700000000
umask 022
pkg=keruba-check
dir=/run/keruba-check-package
deb=/run/keruba-check.deb
log=/run/keruba-check.log
payload=/usr/share/keruba-check/hello
quiet() {
    if ! "$@" >"$log" 2>&1; then
        /usr/bin/cat "$log" >&2
        return 1
    fi
}
audit() {
    quiet /usr/bin/dpkg --audit
    if test -s "$log"; then
        /usr/bin/cat "$log" >&2
        return 1
    fi
    echo audit=clean
}
installed() {
    /usr/bin/dpkg-query -W -f '${binary:Package} ${Version} ${Status}\n' "$pkg"
    /usr/bin/dpkg-query --listfiles "$pkg" | /usr/bin/grep -Fx "$payload"
    printf 'installed on Ubuntu\n' > /run/keruba-check.expected
    /usr/bin/cmp /run/keruba-check.expected "$payload"
    IFS= read -r content <"$payload"
    printf 'payload=%s\n' "$content"
}
absent() {
    test ! -e "${payload%/*}"
    test ! -L "${payload%/*}"
    if /usr/bin/dpkg-query -W "$pkg" >"$log" 2>&1; then
        /usr/bin/cat "$log" >&2
        return 1
    else
        test "$?" -eq 1
    fi
    echo package=absent
}
test ! -e "$dir"
test ! -e "$deb"
echo staging=empty
'''

WORKLOAD = {
    'install': r'''absent
/usr/bin/mkdir -p "$dir/DEBIAN" "$dir${payload%/*}"
printf '%s\n' "Package: $pkg" 'Version: 1.0-1' 'Architecture: all' \
    'Maintainer: Keruba Test <test@example.invalid>' 'Description: Offline Ubuntu package check' \
    >"$dir/DEBIAN/control"
printf 'installed on Ubuntu\n' >"$dir$payload"
quiet /usr/bin/dpkg-deb --build -Znone --root-owner-group "$dir" "$deb"
printf 'archive='
/usr/bin/dpkg-deb --field "$deb" Package
quiet /usr/bin/dpkg --install "$deb"
installed
audit
''',
    'purge': r'''installed
audit
quiet /usr/bin/dpkg --purge "$pkg"
absent
audit
''',
    'verify': r'''absent
audit
''',
}

INSTALLED = ('keruba-check 1.0-1 install ok installed', '/usr/share/keruba-check/hello',
             'payload=installed on Ubuntu')
EXPECTED = {
    'install': ('staging=empty', 'package=absent', 'archive=keruba-check', *INSTALLED, 'audit=clean'),
    'purge': ('staging=empty', *INSTALLED, 'audit=clean', 'package=absent', 'audit=clean'),
    'verify': ('staging=empty', 'package=absent', 'audit=clean'),
}


def drive(phase, *, preamble=''):
    script = "shopt -q login_shell && [[ $- == *m* ]] && /bin/bash -euo pipefail -s <<'UBUNTU-PACKAGES'\n"
    script += "echo UBUNTU-BEGIN\n" + preamble + COMMON + WORKLOAD[phase]
    script += "echo UBUNTU-END\nUBUNTU-PACKAGES\nprintf '\\nUBUNTU-STATUS:%s\\n' \"$?\"\n"
    return [(CONSOLE['PROMPT'], script.encode()), (b'\r\nUBUNTU-STATUS:', b'exit\n')]


def check_serial(raw, system, cpus, phase, *, entry='EL0', prefix=()):
    observed = CHECK['serial_observation'](raw, system, cpus, entry=entry)
    if system == 'linux':
        count = f'smp: Brought up 1 node, {cpus} CPU' + ('s' if cpus > 1 else '')
        require(any(line.endswith(count.encode()) for line in raw.splitlines()),
                'Linux boot CPU count differs from the requested count')
    require(observed == [*prefix, *EXPECTED[phase]], f'wrong package observations: {observed!r}')


def phases(origin):
    other, = (system for system in SYSTEMS if system != origin)
    return (('install', origin), ('purge', other), ('verify', origin))


def run_cases(out, kernels, cpus_list, base_sha, timeout, *, review, command_for,
              requests_for=drive, validate=check_serial, filesystem_check=None):
    boots = []
    for cpus in cpus_list:
        for origin in SYSTEMS:
            previous, before = out / 'base.img', base_sha
            for phase, system in phases(origin):
                case = out / f'{cpus}cpu-from-{origin}-{phase}'
                command = command_for(kernels[system], case / 'root.img', cpus)
                requests = requests_for(phase)
                print(f'Checking {case.name} on {system}', flush=True)
                if not review:
                    CHECK['boot_case'](case, previous, command, phase, timeout,
                                       requests=requests, before=before)
                record = CHECK['inspect_case'](case, command, before, system, cpus, phase,
                                               requests=requests, validate=validate,
                                               expect_change=phase in ('install', 'purge'),
                                               filesystem_check=filesystem_check)
                boots.append({'origin': origin, 'system': system, 'phase': phase, 'cpus': cpus, **record})
                previous, before = case / 'root.img', record['after']
    return boots


def run(args):
    out = args.out.expanduser().resolve()
    if not args.review:
        CHECK['prepare'](args, out)
    machine = json.loads((out / 'machine.json').read_text())
    qemu, cpus_list = machine['qemu'], machine['cpus']
    require(cpus_list in ([1], [4], [1, 4]), 'unexpected CPU plan')
    require(sha(Path(qemu)) == machine['qemu_sha256'], 'QEMU executable digest changed')
    base = out / 'base.img'
    base_sha = sha(base)
    require(base_sha == CONSOLE['BASE_SHA'], 'unexpected pristine disk SHA-256')
    require(sha(out / 'linux.Image') == REF.LINUX_IMAGE_SHA, 'unexpected Linux Image SHA-256')

    kernels = {system: out / f'{system}.Image' for system in SYSTEMS}
    boots = run_cases(out, kernels, cpus_list, base_sha, args.timeout, review=args.review,
                      command_for=partial(CONSOLE['command'], qemu))

    results = {'schema': 'keruba-ubuntu-packages/1', 'base_sha256': base_sha,
               'keruba_sha256': sha(out / 'keruba.Image'), 'linux_sha256': REF.LINUX_IMAGE_SHA,
               'qemu_sha256': machine['qemu_sha256'], 'cpus': cpus_list, 'boots': boots}
    report = out / 'result.json'
    if args.review:
        require(results == json.loads(report.read_text()), 'record changed on independent review')
    else:
        write_json(report, results)
    print(f'PASS {len(boots)} Ubuntu package boots and filesystem checks ({report})')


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
        cli.exit(1, f'Ubuntu package check failed: {exc}\n')


if __name__ == '__main__':
    main()
