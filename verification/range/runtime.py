#!/usr/bin/env python3
"""Check the page walk and whole-copy rules for the 64 GiB mmap layout."""

from pathlib import Path
import runpy
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, pinned, verus_timeout


def main():
    verus, _, env = pinned()
    checked = [verus, '--no-cheating', '--crate-type=lib', '--triggers-mode', 'silent',
               '--cfg', 'keruba_runtime']
    space = runpy.run_path(str(ROOT / 'verification/space/verify.py'))
    for proof in ('verification/range/proof.rs', str(space['PROOF'])):
        subprocess.run([*checked, proof], cwd=ROOT, env=env, check=True,
                       timeout=verus_timeout(env))
    space['check_mutations']((*checked, str(space['PROOF'])), env,
                             space['RANGE'], space['RANGE_MUTATIONS'])
    with TemporaryDirectory(prefix='keruba-ram-walk-') as directory:
        binary = Path(directory) / 'walk'
        subprocess.run(['rustc', '--edition=2024', '--test', '-O', '-D', 'warnings',
                        '--cfg', 'keruba_runtime', 'verification/range/host.rs', '-o', binary],
                       cwd=ROOT, env=env, check=True)
        subprocess.run([binary], cwd=ROOT, env=env, check=True)


if __name__ == '__main__':
    try:
        main()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'dynamic RAM verification failed: {error}')
