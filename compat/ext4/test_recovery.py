#!/usr/bin/env python3
"""Exercise Linux and Keruba journal recovery against independent disk copies."""
import argparse
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(Path(__file__).resolve().parent))
import guest_profile
import test_orphan
import test_root

LINUX = Path('~/keruba-oracle/6.12.121/out/Image').expanduser()
TEST = 'ext4::journal::tests::'
HOST_CASES = ('checkpoint_images', 'clean_internal_journals', 'recover_every_write_prefix',
              'publication::recover_publication_and_exchange',
              'recover_linux_journal', 'recover_multiple_descriptors_and_ordered_data',
              'recover_checkpoint_can_be_interrupted_again', 'recover_checks_before_checkpointing',
              'replay::recover_wrapped_transactions_through_sequence_rollover',
              'replay::recover_committed_revokes_without_discarding_later_redo')
IMAGES = ('before-commit.img', 'after-commit.img', 'mid-checkpoint.img')


def copy_new(source, destination):
    with source.open('rb') as src, destination.open('xb') as dst:
        shutil.copyfileobj(src, dst)


def image_recovery_flag(image):
    with image.open('rb') as source:
        source.seek(1024 + 0x60)
        return bool(int.from_bytes(source.read(4), 'little') & 4)


def cargo_generator(source, directory, out, timeout):
    rustc = shutil.which('rustc') or str(Path('~/.cargo/bin/rustc').expanduser())
    cargo = shutil.which('cargo') or str(Path('~/.cargo/bin/cargo').expanduser())
    result = subprocess.run([rustc, '-vV'], cwd=ROOT, check=True, text=True,
                            capture_output=True, timeout=30)
    host = re.search(r'^host: (\S+)$', result.stdout, re.M)
    if not host:
        raise RuntimeError('rustc -vV did not report a host target')
    cmd = [cargo, 'test', '--locked', '--offline', '-p', 'keruba-linux',
           '--features', 'image,disk', '--target', host[1], '--lib', TEST,
           '--', '--ignored', '--test-threads=1']
    env = os.environ.copy()
    env['KERUBA_EXT4_JOURNAL_SOURCE'] = str(source.resolve(strict=True))
    env['KERUBA_EXT4_JOURNAL_OUTPUT'] = str(directory.resolve(strict=True))
    publication = out / 'publication-images'
    publication.mkdir()
    env['KERUBA_EXT4_PUBLISH_OUTPUT'] = str(publication.resolve(strict=True))
    env['KERUBA_EXT4_JOURNAL_FORCED'] = str(source.with_name('forced.img').resolve(strict=True))
    env['KERUBA_EXT4_JOURNAL_IMAGES'] = os.pathsep.join(
        str(path.resolve(strict=True)) for path in (source, source.with_name('recovered.img'))
    )
    # Rustup shims and toolchain executables may be installed outside PATH.
    env['PATH'] = str(Path(cargo).parent) + os.pathsep + env.get('PATH', '')
    (out / 'checkpoint.command.txt').write_text(shlex.join(cmd) + '\n')
    print('generating independent host checkpoint images', flush=True)
    result = subprocess.run(cmd, cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
    (out / 'checkpoint.cargo.log').write_bytes(result.stdout)
    expected = f'test result: ok. {len(HOST_CASES)} passed; 0 failed;'.encode()
    cases = (f'test {TEST}{name} ... ok'.encode() for name in HOST_CASES)
    if result.returncode or expected not in result.stdout or not all(line in result.stdout.splitlines() for line in cases):
        raise RuntimeError(f'host journal checks failed, see {out / "checkpoint.cargo.log"}')
    for folder in (directory, publication):
        if {p.name for p in folder.iterdir()} != set(IMAGES):
            raise RuntimeError(f'{folder} must contain exactly {IMAGES}')


def publication_steps(committed):
    data, tree, file, parent = (('next', 'b/item', 'a/tree', 'b') if committed else
                                ('prior', 'a/tree', 'b/item', 'a'))
    return [
        'cd /root',
        '[ ! -e pending ]', '[ ! -L pending ]',
        f"printf '{data}\\n' | cmp - current",
        '[ "$(stat -c %h current)" = 1 ]',
        f"printf 'child\\n' | cmp - {tree}/child",
        f"printf 'file\\n' | cmp - {file}",
        f'[ "$(stat -c %i {tree}/..)" = "$(stat -c %i {parent})" ]',
        f'[ "$(stat -c %h a)" = {2 if committed else 3} ]',
        f'[ "$(stat -c %h b)" = {3 if committed else 2} ]',
        f'echo PUBLICATION-{data}-$(stat -c %i current)',
        'cd /',
    ]


def run(args):
    driver = guest_profile.Profile(args)
    out = args.out.expanduser().resolve()
    out.mkdir(parents=True, exist_ok=False)
    qemu = shutil.which(args.qemu)
    if not qemu:
        raise ValueError('QEMU executable not found')
    linux = args.linux_image.expanduser().resolve(strict=True)
    other = linux if args.linux_only else args.kernel.expanduser().resolve(strict=True)
    specimen = out / 'linux-specimen'
    cmd = [sys.executable, '-B', str(ROOT / 'compat/ext4/journal_specimen.py'),
           '--out', str(specimen), '--linux-image', str(linux), '--qemu', qemu,
           '--inodes', str(args.inodes), '--cpus', str(args.cpus), '--timeout', str(args.timeout)]
    cmd.extend(driver.child_args())
    if args.blocks_per_group is not None:
        cmd.extend(['--blocks-per-group', str(args.blocks_per_group)])
    (out / 'specimen.command.txt').write_text(shlex.join(cmd) + '\n')
    print('creating Linux forced and recovered specimens', flush=True)
    result = subprocess.run(cmd, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT, timeout=4 * args.timeout + 120)
    (out / 'specimen.log').write_bytes(result.stdout)
    if result.returncode:
        raise RuntimeError(f'Linux specimen creation failed; see {out / "specimen.log"}')
    forced, clean = specimen / 'forced.img', specimen / 'clean.img'
    sources = {forced: test_root.digest(forced), clean: test_root.digest(clean)}
    if not image_recovery_flag(forced):
        raise RuntimeError('Linux forced specimen does not request recovery')

    def boot(label, kernel, image, steps, require_linux_replay=False):
        command = driver.command(qemu, kernel, None, image, cpus=args.cpus, root=True,
                                 bootstrap=args.bootstrap)
        if '-initrd' in command:
            raise RuntimeError('recovery guest unexpectedly has an initrd')
        (out / f'{label}.command.txt').write_text(shlex.join(map(str, command)) + '\n')
        commands = list(steps)
        if kernel == linux:
            commands += ['sync', 'mount -n -t ext4 -o remount,ro /dev/vda /']
        print(f'{label}: boot', flush=True)
        test_root.boot(command, commands, out / f'{label}.serial.log',
                       out / f'{label}.stderr.log', args.timeout)
        if require_linux_replay and b'recovery complete' not in (out / f'{label}.serial.log').read_bytes():
            raise RuntimeError(f'Linux did not report recovery; see {label}.serial.log')
        (out / f'{label}.e2fsck.txt').write_text(driver.check(image))
        (out / f'{label}.sha256').write_text(test_root.digest(image) + '\n')
        print(f'{label}: passed, e2fsck clean', flush=True)

    cross = out / 'cross-guest.img'
    copy_new(forced, cross)
    verify_linux = ["printf 'journal-linux-write\\n' | cmp - /root/journal/content",
                    '[ "$(stat -c %a /root/journal/content)" = 640 ]',
                    '[ "$(stat -c %h /root/journal/content)" = 2 ]',
                    '[ "$(stat -c %i /root/journal/content)" = "$(stat -c %i /root/journal/hard)" ]']
    write_guest = ["printf 'guest-recovery-write\\n' > /root/recovered-by-guest",
                   'sync /root/recovered-by-guest']
    boot('cross-guest', other, cross, verify_linux + write_guest,
         require_linux_replay=args.linux_only)
    boot('cross-linux-readback', linux, cross,
         verify_linux + ["printf 'guest-recovery-write\\n' | cmp - /root/recovered-by-guest"])

    if not args.skip_host:
        if args.checkpoints:
            # The bootstrap test extracts these files from the VM which ran
            # the Rust tests. Each destination below still gets a fresh copy.
            root = args.checkpoints.resolve(strict=True)
            host_images = root / 'journal'
            publication = root / 'publication'
        else:
            host_images = out / 'checkpoint-images'
            publication = out / 'publication-images'
            host_images.mkdir()
            cargo_generator(clean, host_images, out, args.host_timeout)
        for name in IMAGES:
            source = host_images / name
            if not image_recovery_flag(source):
                raise RuntimeError(f'{name} does not request journal recovery')
            sources[source] = test_root.digest(source)
        guests = [('linux', linux)] if args.linux_only else [('linux', linux), ('keruba', other)]
        for name in IMAGES:
            source = host_images / name
            expect = (['[ ! -e /root/logged ]', '[ ! -L /root/logged ]']
                      if name == 'before-commit.img' else
                      ["printf '\\300\\073\\071\\230keruba-commit\\n' | cmp - /root/logged"])
            for guest, kernel in guests:
                label = f'{guest}-{source.stem}'
                disk = out / f'{label}.img'
                copy_new(source, disk)
                boot(label, kernel, disk, expect, require_linux_replay=(guest == 'linux'))
                if test_root.digest(source) != sources[source]:
                    raise RuntimeError(f'source specimen changed: {source}')
        before = test_orphan.disk_state(publication / 'before-commit.img')
        if len(before['chain']) != 1:
            raise RuntimeError('expected one unnamed inode before publication')
        temporary = before['chain'][0]
        for name in IMAGES:
            source = publication / name
            if not image_recovery_flag(source):
                raise RuntimeError(f'{source} does not request journal recovery')
            sources[source] = test_root.digest(source)
            committed = name != 'before-commit.img'
            for guest, kernel in guests:
                label = f'{guest}-publish-{source.stem}'
                disk = out / f'{label}.img'
                copy_new(source, disk)
                boot(label, kernel, disk, publication_steps(committed), require_linux_replay=(guest == 'linux'))
                serial = (out / f'{label}.serial.log').read_bytes().replace(b'\r', b'')
                markers = re.findall(rb'^PUBLICATION-(prior|next)-(\d+)$', serial, re.M)
                if (len(markers) != 1 or markers[0][0] != (b'next' if committed else b'prior')
                        or (int(markers[0][1]) == temporary) != committed):
                    raise RuntimeError(f'{label}: unexpected published inode')
                after = test_orphan.disk_state(disk, [temporary])
                if (after['needs_recovery'] or after['chain']
                        or after['inodes'][str(temporary)]['allocated'] != committed
                        or after['free_blocks'] != before['free_blocks'] + 1
                        or after['free_inodes'] != before['free_inodes'] + 1):
                    raise RuntimeError(f'{label}: orphan cleanup did not match the recovered tree')
    for image, expected in sources.items():
        if test_root.digest(image) != expected:
            raise RuntimeError(f'source specimen changed: {image}')
    if args.skip_host:
        print(f'Linux-origin recovery passed; host checkpoint matrix was skipped: {out}')
    else:
        print(f'journal recovery interoperability passed: {out}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', required=True, type=Path, help='new disposable local output directory')
    parser.add_argument('--linux-only', action='store_true')
    parser.add_argument('--kernel', type=Path, help='Keruba Image with journal support')
    parser.add_argument('--linux-image', type=Path, default=LINUX)
    parser.add_argument('--cpus', type=int, choices=range(1, 5), default=1)
    parser.add_argument('--blocks-per-group', type=int)
    parser.add_argument('--inodes', type=int, choices=(256, 512, 4096), default=256)
    parser.add_argument('--qemu', default='qemu-system-aarch64')
    parser.add_argument('--timeout', type=int, default=120, help='seconds per guest boot')
    parser.add_argument('--host-timeout', type=int, default=300, help='seconds for host fixture generation')
    parser.add_argument('--skip-host', action='store_true', help='run only Linux-origin recovery')
    parser.add_argument('--bootstrap', action='store_true', help='use 3 GiB for the developer kernel comparison')
    parser.add_argument('--checkpoints', type=Path,
                        help='trusted bootstrap readback directory with journal/ and publication/ images')
    args = guest_profile.parse_args(parser)
    if args.bootstrap and not args.x86_64:
        parser.error('--bootstrap requires --x86_64')
    if args.checkpoints and args.skip_host:
        parser.error('--checkpoints cannot be combined with --skip-host')
    if args.linux_only == bool(args.kernel):
        parser.error('choose exactly one of --linux-only or --kernel')
    if args.timeout <= 0 or args.host_timeout <= 0:
        parser.error('timeouts must be positive')
    try:
        run(args)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        print(f'recovery interop: {error}', file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    sys.exit(main())
