# SPDX-License-Identifier: MIT
"""Select guest artifacts and launch settings once for an ext4 test."""
from pathlib import Path
import runpy
import subprocess

import fixture

disk_shutdown_error = runpy.run_path(str(Path(__file__).resolve().parents[1] / 'disk_shutdown.py'))[
    'disk_shutdown_error']


def parse_args(parser):
    x = fixture.X86
    x['options'](parser)
    parser.add_argument('--busybox', type=Path, help='pinned binary for the selected guest')
    parser.add_argument('--probes', type=Path, help='directory of prebuilt x86-64 ext4 ELFs')
    default_linux = parser.get_default('linux_image')
    parser.set_defaults(qemu=None, linux_image=None)
    args = parser.parse_args()
    x['defaults'](parser, args)
    if args.probes is not None and not args.x86_64:
        parser.error('--probes requires --x86_64')
    args.qemu = args.qemu or 'qemu-system-aarch64'
    args.linux_image = args.linux_image or (x['GUESTBIN'] / 'bzImage' if args.x86_64 else default_linux)
    args.busybox = (args.busybox or fixture.BUSYBOX).expanduser()
    return args


class Profile:
    def __init__(self, args):
        self.x86 = args.x86_64
        self.accel = args.accel
        self.busybox = args.busybox
        self.probes = args.probes
        self.native = True if getattr(args, 'native_tools', False) else None
        self.busybox_sha = fixture.X86['BUSYBOX_SHA'] if self.x86 else fixture.BUSYBOX_SHA256
        self.launcher = runpy.run_path(str(fixture.ROOT / 'scripts/linux_disk.py'))
        self.ref = self.launcher['REF']

    def command(self, *args, **kwargs):
        return self.launcher['fixture_command'](*args, **kwargs, x86=self.x86, accel=self.accel)

    def entries(self):
        return self.launcher['SHELL']['archive_entries'](self.busybox.read_bytes(), x86=self.x86)

    def create(self, path, **opts):
        return fixture.create(path, busybox=self.busybox, x86=self.x86, native=self.native, **opts)

    def check(self, path):
        return fixture.check(path, x86=self.x86, native=self.native)

    def logdump(self, source):
        script = "cat > ./image; debugfs -R 'logdump -a' ./image 2>&1"
        command = fixture.tools(script, native=fixture.use_native(self.x86))
        return subprocess.run(command, stdin=source, capture_output=True, check=True)

    def child_args(self):
        if not self.x86:
            return ['--busybox', str(self.busybox)]
        return ['--x86_64', '--accel', self.accel, '--busybox', str(self.busybox)]
