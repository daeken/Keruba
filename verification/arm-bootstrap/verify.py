#!/usr/bin/env python3
"""Check the linked Arm developer profile's supplemental page descriptor codec."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SUITE = Path('verification/arm-bootstrap')
SOURCE = Path('kernel/linux/src/arm_bootstrap_leaf.rs')
INPUTS = (SOURCE, Path('kernel/linux/src/retirement.rs'),
          Path('kernel/linux/src/user_leaf.rs'), SUITE / 'proof.rs')
MUTATIONS = (
    (SOURCE, 'omit the final Arm bootstrap frame', 'if frame < LEGACY || frame >= END {',
     'if frame < LEGACY || frame >= END - 1 {'),
    (SOURCE, 'encode the wrong permission',
     'user_leaf::encode(offset % FRAME_COUNT, perm)?',
     'user_leaf::encode(offset % FRAME_COUNT, Perm::Read)?'),
    (SOURCE, 'drop arbitrary descriptor bits before decoding',
     'word.checked_sub(bank - BASE)', '(word & ADDRESS_MASK).checked_sub(bank - BASE)'),
)


def main():
    verus, host, env = pinned()
    command = [verus, '--no-cheating', '--crate-type=lib', '--triggers-mode', 'silent', str(INPUTS[-1])]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {file: (ROOT / file).read_text() for file in INPUTS}
    with TemporaryDirectory(prefix='keruba-arm-bootstrap-') as directory:
        check_mutations(command, env, Path(directory), inputs, MUTATIONS)
        env.update(CARGO_TARGET_DIR=directory)
        env.setdefault('CARGO_PROFILE_TEST_DEBUG', '0')
        env.setdefault('CARGO_INCREMENTAL', '0')
        env.pop('KERUBA_X86_TEST', None)
        for kind, test in (
            (('--bin', 'keruba-linux'), 'memory::arm_bootstrap_leaf::tests'),
            (('--lib',), 'layout::tests::arm_bootstrap_admits_only_disk_root_with_the_full_ram_and_low_fdt'),
        ):
            log = subprocess.check_output([
                'cargo', 'test', '--locked', '--offline', '-p', 'keruba-linux',
                '--features', 'image,bootstrap', '--target', host, *kind, test,
            ], cwd=ROOT, env=env, text=True, timeout=120)
            print(log, end='', flush=True)
            if 'test result: ok. 1 passed;' not in log:
                raise ValueError(f'missing native Arm bootstrap check for {test}')


if __name__ == '__main__':
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'Arm bootstrap descriptor verification failed: {error}')
