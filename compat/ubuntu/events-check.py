#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check AArch64 signalfd, timerfd, pidfd, and epoll on Keruba and Linux."""
import argparse
from pathlib import Path
import runpy
import stat
import subprocess

HERE = Path(__file__).resolve().parent
CONSOLE = runpy.run_path(str(HERE / 'console.py'))
ROOT, DISK, REF, SMOKE = (CONSOLE[name] for name in ('ROOT', 'DISK', 'REF', 'SMOKE'))
MARKER = b'KERUBA-SIGNAL-TIMER-PASS SIGCHLD epoll timerfd dup pidfd'


def archive(out):
    source = HERE / 'signal-timer-probe.S'
    obj = out / 'probe.o'
    program = out / 'probe'
    clang = SMOKE['executable']('clang')
    linker = SMOKE['linker_for'](SMOKE['executable']('rustc'))
    subprocess.run([clang, '--target=aarch64-linux-gnu', '-c', source, '-o', obj], check=True)
    subprocess.run([linker, *REF.LINK, '--image-base=0x400000', '-e', '_start', obj, '-o', program], check=True)
    entries = [REF.Entry('dev', stat.S_IFDIR | 0o755),
               REF.Entry('dev/console', stat.S_IFCHR | 0o600, major=5, minor=1),
               REF.Entry('init', stat.S_IFREG | 0o755, program.read_bytes())]
    initrd = out / 'probe.cpio'
    initrd.write_bytes(REF.pack_newc(entries))
    return initrd


def check(command, log, shutdown):
    with log.open('wb') as output:
        subprocess.run(command, stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
                       timeout=30, check=True)
    serial = log.read_bytes().replace(b'\r', b'').splitlines()
    if serial.count(MARKER) != 1 or not serial[-1].endswith(shutdown):
        raise RuntimeError(f'{log} did not report a successful clean shutdown')


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('output', type=Path, help='new directory for the probe and serial logs')
    cli.add_argument('--kernel', type=Path, required=True,
                     help='prebuilt AArch64 Keruba Image with disk support and no networking requirement')
    args = cli.parse_args()
    try:
        out = args.output.expanduser().resolve()
        out.mkdir(mode=0o700, parents=True)
        qemu = CONSOLE['qemu_binary']('qemu-system-aarch64')
        initrd = archive(out)
        linux = CONSOLE['linux_image']()
        kernel = args.kernel.expanduser().resolve(strict=True)
        check(REF.qemu_command(qemu, linux, initrd), out / 'linux.log', b'reboot: Power down')
        # The disk-enabled Keruba profile probes VirtIO block at startup even with an initrd.
        scratch = out / 'unused.img'
        with scratch.open('xb') as disk:
            disk.truncate(16 << 20)
        check(DISK['qemu_command'](qemu, kernel, initrd, scratch, readonly=True),
              out / 'keruba.log', b'Keruba power down')
        print(f'PASS signal, timer, and process descriptors on Linux and Keruba ({out})')
    except (SMOKE['SmokeError'], OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        cli.exit(1, f'event descriptor check failed: {error}\n')


if __name__ == '__main__':
    main()
