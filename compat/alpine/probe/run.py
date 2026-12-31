#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a separate probe image and run it against both local kernels."""
import argparse
import gzip
import hashlib
import io
import json
import math
from pathlib import Path
import runpy
import tarfile

ROOT = Path(__file__).resolve().parents[3]
BUILD = runpy.run_path(str(Path(__file__).with_name('build.py')))
FIXTURE = BUILD['FIXTURE']
DISK = runpy.run_path(str(ROOT / 'scripts/linux_disk.py'))
SMOKE = runpy.run_path(str(ROOT / 'scripts/linux_smoke.py'))
disk_shutdown_error = runpy.run_path(str(ROOT / 'compat/disk_shutdown.py'))['disk_shutdown_error']
EXPECTED = [b'PASS PIE interpreter identity', b'PASS auxv', b'PASS tls bss dynamic', b'PASS dlopen dlsym',
            b'PASS fork isolation status', b'PASS MAP_FIXED replacement',
            b'PASS file mmap SIGBUS', b'PROBE PASS exit=73', b'PROBE-STATUS=73']


def image(out, archive, *, arch='aarch64', archive_sha=FIXTURE['SHA256'], clang='clang',
          create=FIXTURE['create_from_archive']):
    """Create a probe image in a newly created output directory."""
    out = Path(out)
    out.mkdir(parents=True, exist_ok=False)
    image_path = out / 'probe.img'
    archive_path = out / 'probe.tar.gz'
    programs = BUILD['build'](out / 'build', archive, arch=arch, archive_sha=archive_sha, clang=clang)
    data = Path(archive).expanduser().read_bytes()
    if hashlib.sha256(data).hexdigest() != archive_sha:
        raise ValueError('Alpine archive changed while building')
    with tarfile.open(fileobj=io.BytesIO(data), mode='r:gz') as source, \
         archive_path.open('xb') as raw, \
         gzip.GzipFile(filename='', mode='wb', fileobj=raw, mtime=0) as compressed, \
         tarfile.open(fileobj=compressed, mode='w') as target:
        members = source.getmembers()
        names = {member.name.rstrip('/') for member in members}
        if any('./' + name in names for name in programs):
            raise ValueError('probe path already exists in archive')
        pending = dict(programs)
        for member in members:
            target.addfile(member, source.extractfile(member) if member.isfile() else None)
            if member.isdir():
                directory = member.name.rstrip('/')
                for name in list(pending):
                    if './' + str(Path(name).parent) == directory:
                        content = pending.pop(name)
                        info = tarfile.TarInfo('./' + name)
                        info.size, info.mode, info.mtime = len(content), 0o755, 1700000000
                        target.addfile(info, io.BytesIO(content))
        if pending:
            raise ValueError('probe parent directory missing from archive')
    digest = hashlib.sha256(archive_path.read_bytes()).hexdigest()
    create(image_path, archive_path, digest)
    return image_path


def check_output(raw):
    """Require one contiguous block of exact output lines, not terminal echo."""
    lines = raw.splitlines()
    matches = sum(lines[i:i + len(EXPECTED)] == EXPECTED
                  for i in range(len(lines) - len(EXPECTED) + 1))
    return (matches == 1 and lines.count(b'PROBE-STATUS=73') == 1
            and not any(line.startswith(b'FAIL ') for line in lines))


def run(out, archive, keruba, linux, cpus=4, timeout=60):
    if not math.isfinite(timeout) or not 0 < timeout <= 300:
        raise ValueError('timeout must be positive and at most 300 seconds')
    disk = image(out, archive)
    qemu = SMOKE['executable']('qemu-system-aarch64')
    failures = []
    for name, kernel in [('linux', linux), ('keruba', keruba)]:
        case = Path(out) / name
        case.mkdir()
        command = DISK['fixture_command'](qemu, Path(kernel).expanduser().resolve(strict=True),
                                         None, disk, cpus=cpus, readonly=True, root=True)
        print('Running', name, flush=True)
        try:
            raw, stderr, status = SMOKE['boot'](
                command, timeout, case,
                drive=((b':~# ', b'/usr/local/bin/keruba-probe; echo PROBE-STATUS=$?; exit\n'),))
            (case / 'process.json').write_text(json.dumps({'argv': command, 'status': status}) + '\n')
            if error := disk_shutdown_error(raw):
                raise SMOKE['SmokeError'](error)
            ok = status == 0 and not stderr and check_output(raw)
        except (SMOKE['SmokeError'], OSError) as error:
            print(f'{name}: {error}', flush=True)
            ok = False
        print(f'{name}: {"PASS" if ok else "FAIL"} (log: {case / "serial.bin"})', flush=True)
        if not ok:
            failures.append(name)
    if failures:
        raise RuntimeError('probe failed: ' + ', '.join(failures))


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument('out', type=Path, help='new output directory')
    cli.add_argument('--archive', type=Path, default=FIXTURE['ARCHIVE'])
    cli.add_argument('--kernel', required=True, type=Path)
    cli.add_argument('--linux-image', required=True, type=Path)
    cli.add_argument('--cpus', type=int, choices=(1, 4), default=4)
    cli.add_argument('--timeout', type=float, default=60)
    args = cli.parse_args()
    if not math.isfinite(args.timeout) or not 0 < args.timeout <= 300:
        cli.error('--timeout must be positive and at most 300 seconds')
    run(args.out, args.archive, args.kernel, args.linux_image, args.cpus, args.timeout)


if __name__ == '__main__':
    main()
