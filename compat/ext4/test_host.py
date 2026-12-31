#!/usr/bin/env python3
"""Run the four opt-in Rust ext4 tests against fresh offline fixtures."""
import argparse
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import fixture

VOLUME_TEST = 'ext4::tests::e2fsprogs_image_round_trip'
VFS_TEST = 'vfs::disk::tests::mke2fs_fixture_survives_vfs_writeback'
CHECKSUM_TEST = 'ext4::checksum::tests::e2fsprogs_metadata_checksums'
RESIZE_TEST = 'ext4::resize::tests::pinned_formatter_images_have_the_expected_reservations'

# Change the UUID after adding the seed feature so the stored seed and the
# checksum of the current UUID differ. tune2fs changes a private copy.
_EXPLICIT_SEED = r'''set -eu
export E2FSPROGS_FAKE_TIME=1700000000 TZ=UTC LC_ALL=C
cat > image
tune2fs -O metadata_csum_seed image >&2
tune2fs -U deadbeef-1111-2222-3333-444455556666 image >&2
cat image
'''


def check_image(image, *, x86=False):
    report_path = image.with_suffix('.e2fsck.log')
    try:
        report_path.write_text(fixture.check(image, x86=x86))
    except RuntimeError as error:
        report_path.write_text(f'{error}\n')
        raise


def explicit_seed(source, output, *, x86=False):
    with source.open('rb') as incoming, output.open('xb') as outgoing:
        command = fixture.tools(_EXPLICIT_SEED, native=fixture.use_native(x86))
        result = subprocess.run(command, stdin=incoming, stdout=outgoing,
                                stderr=subprocess.PIPE, timeout=60)
    output.with_suffix('.tune2fs.log').write_bytes(result.stderr)
    if result.returncode:
        raise RuntimeError(f'tune2fs failed (exit {result.returncode}) for {output.name}')
    check_image(output, x86=x86)


def host_cargo():
    version = subprocess.check_output(['rustc', '-vV'], cwd=fixture.ROOT, text=True, timeout=20)
    host = re.search(r'^host: (\S+)$', version, re.M)
    if not host:
        raise RuntimeError('rustc -vV did not report a host target')
    return ['cargo', 'test', '--locked', '--offline', '-p', 'keruba-linux', '--lib',
            '--features', 'disk', '--target', host[1]]


def rust_test(out, cargo, name, test, settings, *, x86=False):
    print(name, flush=True)
    env = dict(os.environ, **settings)
    env.setdefault('RUST_MIN_STACK', str(16 * 1024 * 1024))
    if x86:
        env['KERUBA_X86_TEST'] = '1'
    command = [*cargo, '--', '--ignored', '--exact', test]
    log = out / f'{name}.cargo.log'
    with log.open('xb') as output:
        result = subprocess.run(command, cwd=fixture.ROOT, env=env, stdin=subprocess.DEVNULL,
                                stdout=output, stderr=subprocess.STDOUT, timeout=240)
    report = log.read_text(errors='replace')
    if result.returncode or not re.search(r'^test result: ok\. 1 passed; 0 failed;', report, re.M):
        raise RuntimeError(f'expected one passing test ({test}); see {log}')


def digest(path):
    result = hashlib.sha256()
    with path.open('rb') as image:
        for chunk in iter(lambda: image.read(1024 * 1024), b''):
            result.update(chunk)
    return result.digest()


def writeback(out, cargo, name, test, env_prefix, source, *, x86=False):
    output = out / f'{name}.img'
    original = digest(source)
    rust_test(out, cargo, name, test,
              {f'{env_prefix}_SOURCE': str(source), f'{env_prefix}_OUTPUT': str(output)}, x86=x86)
    if digest(source) != original or digest(output) == original:
        raise RuntimeError(f'{name} must write a changed image and preserve the source')
    check_image(output, x86=x86)
    return output


def run(out, busybox, *, x86=False):
    cargo = host_cargo()
    classic = out / 'classic.img'
    modern = out / 'modern.img'
    seeded = out / 'modern-explicit-seed.img'
    large_table = out / 'modern-4096-inodes.img'
    grouped = out / 'modern-three-groups.img'
    fixture.create(classic, busybox=busybox, x86=x86)
    fixture.create(modern, busybox=busybox, modern=True, x86=x86)
    fixture.create(large_table, size_mib=8, inodes=4096, empty=True, modern=True, x86=x86)
    # Exercise a short third block group as well as a full-sized second.
    fixture.create(grouped, busybox=busybox, modern=True, inodes=4096, blocks_per_group=1536, x86=x86)
    explicit_seed(modern, seeded, x86=x86)

    writeback(out, cargo, 'volume-classic', VOLUME_TEST, 'KERUBA_EXT4_TEST', classic, x86=x86)
    vfs_modern = writeback(out, cargo, 'vfs-modern', VFS_TEST, 'KERUBA_EXT4_VFS_TEST', modern, x86=x86)
    vfs_seeded = writeback(out, cargo, 'vfs-explicit-seed', VFS_TEST, 'KERUBA_EXT4_VFS_TEST', seeded, x86=x86)
    vfs_grouped = writeback(out, cargo, 'vfs-three-groups', VFS_TEST, 'KERUBA_EXT4_VFS_TEST', grouped, x86=x86)
    rust_test(out, cargo, 'checksum', CHECKSUM_TEST, {
        'KERUBA_EXT4_CHECKSUM_IMAGES': os.pathsep.join(map(str, (modern, seeded, grouped,
                                                                  vfs_modern, vfs_seeded, vfs_grouped))),
        'KERUBA_EXT4_CHECKSUM_REQUIRE_VARIANTS': '1',
    }, x86=x86)
    rust_test(out, cargo, 'resize', RESIZE_TEST, {
        'KERUBA_EXT4_RESIZE_IMAGES': os.pathsep.join(map(str, (modern, large_table, grouped, vfs_modern, vfs_grouped))),
    }, x86=x86)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, help='new output directory (default under target/integration)')
    parser.add_argument('--busybox', type=Path, help='pinned BusyBox binary')
    parser.add_argument('--x86_64', action='store_true', help='use x86-64 fixtures and native tools on Linux')
    args = parser.parse_args()
    default_busybox = fixture.X86['GUESTBIN'] / 'busybox' if args.x86_64 else fixture.BUSYBOX
    try:
        if args.out is None:
            scratch = fixture.ROOT / 'target/integration'
            scratch.mkdir(parents=True, exist_ok=True)
            out = Path(tempfile.mkdtemp(prefix='ext4-host-', dir=scratch))
        else:
            out = args.out.expanduser().resolve()
            out.mkdir(parents=True, exist_ok=False)
        if os.pathsep in str(out):
            raise ValueError(f'output directory cannot contain the path-list separator {os.pathsep!r}')
        print(f'host ext4 artifacts: {out}', flush=True)
        run(out, (args.busybox or default_busybox).expanduser(), x86=args.x86_64)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f'ext4 host: {error}', file=sys.stderr)
        return 1
    print('ext4 host checks passed')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
