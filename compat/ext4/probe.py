# SPDX-License-Identifier: MIT
"""Compile and package a freestanding Linux probe with the disk-test shell."""
from pathlib import Path
import runpy
import shlex
import shutil
import stat
import subprocess


ROOT = Path(__file__).resolve().parents[2]


def build(out, clang, driver, source):
    if driver.x86 and driver.probes is not None:
        native = runpy.run_path(str(ROOT / 'compat/x86_64/ext4/build.py'))
        path = driver.probes / (source.stem + '.elf')
        snapshot = out / path.name
        shutil.copyfile(path, snapshot)
        return native['static_elf'](snapshot)
    return build_guest(out, clang, driver.ref, source, x86=driver.x86)


def build_guest(out, clang, reference, source, *, x86):
    if x86:
        native = runpy.run_path(str(ROOT / 'compat/x86_64/ext4/build.py'))
        return native['build'](out, clang, source)
    rustc = shutil.which('rustc') or str(Path.home() / '.cargo/bin/rustc')
    linker = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))['linker_for'](rustc)
    startup = ROOT / 'compat/smoke/guest-start.S'
    start, obj, binary = out / 'start.o', out / 'probe.o', out / 'probe.elf'
    commands = [
        [clang, *reference.COMPILE, '-c', str(startup), '-o', str(start)],
        [clang, *reference.COMPILE, '-I', str(startup.parent), '-c', str(source), '-o', str(obj)],
        [linker, *reference.LINK, str(start), str(obj), '-o', str(binary)],
    ]
    with (out / 'build.log').open('xb') as log:
        for command in commands:
            log.write(('$ ' + shlex.join(command) + '\n').encode())
            log.flush()
            subprocess.run(command, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, check=True, timeout=120)
    reference.elf_inventory(binary)
    return binary.read_bytes()


def archive(path, driver, probe, name, script, script_name):
    ref = driver.ref
    entries = driver.entries()
    entries.extend([ref.Entry('mnt', stat.S_IFDIR | 0o755),
                    ref.Entry('dev/vda', stat.S_IFBLK | 0o600, major=254, minor=0),
                    ref.Entry(name, stat.S_IFREG | 0o755, probe),
                    ref.Entry(script_name, stat.S_IFREG | 0o755, script.encode())])
    entries.extend(ref.Entry('bin/' + applet, stat.S_IFLNK | 0o777, b'busybox')
                   for applet in ('mount', 'umount'))
    path.write_bytes(ref.pack_newc(entries))
