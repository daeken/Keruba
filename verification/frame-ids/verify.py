#!/usr/bin/env python3
"""Verify and host-test both Linux frame index widths."""

from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SUITE = Path('verification/frame-ids')
SOURCE = Path('kernel/linux/src/frame_ids.rs')
INPUTS = (SOURCE, Path('kernel/linux/src/retirement.rs'), SUITE / 'proof.rs')
BOOTSTRAP = ('--cfg', 'feature="bootstrap"')
PUSH = 'self.stack[self.count] = frame as $index;'
WRONG_FRAME = (SOURCE, 'queue the wrong frame', PUSH, 'self.stack[self.count] = 0;')
TRUNCATED = (SOURCE, 'truncate a bootstrap index before queuing it', PUSH,
             'self.stack[self.count] = frame as u16 as $index;')


def main():
    verus, host, env = pinned()
    command = [verus, '--no-cheating', '--crate-type=lib', '--triggers-mode', 'silent', str(INPUTS[-1])]
    bootstrap = [*command, *BOOTSTRAP]
    for invocation in (command, bootstrap):
        subprocess.run(invocation, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))

    inputs = {file: (ROOT / file).read_text() for file in INPUTS}
    with TemporaryDirectory(prefix='keruba-frame-ids-') as directory:
        scratch = Path(directory)
        mutations = scratch / 'mutations'
        check_mutations(command, env, mutations, inputs, (WRONG_FRAME,))
        check_mutations(bootstrap, env, mutations, inputs, (WRONG_FRAME, TRUNCATED))
        for label, flags, features in (('ordinary', (), 'image'),
                                       ('bootstrap', BOOTSTRAP, 'image,bootstrap')):
            host_test = str(scratch / label)
            subprocess.run(['rustc', '--edition=2024', '--test', '-D', 'warnings', *flags,
                            str(SUITE / 'host.rs'), '-o', host_test],
                           cwd=ROOT, env=env, check=True, timeout=60)
            subprocess.run([host_test], cwd=ROOT, env=env, check=True, timeout=60)
            cargo_env = dict(env, CARGO_TARGET_DIR=str(scratch / 'target'))
            cargo_env.pop('KERUBA_X86_TEST', None)
            if flags:
                cargo_env['KERUBA_X86_TEST'] = '1'
            subprocess.run(['cargo', 'test', '--locked', '--offline', '-p', 'keruba-linux',
                            '--features', features, '--bin', 'keruba-linux', '--target', host,
                            'memory::tests'], cwd=ROOT, env=cargo_env, check=True, timeout=120)


if __name__ == '__main__':
    try:
        main()
    except (OSError, subprocess.SubprocessError, ValueError, KeyError) as error:
        sys.exit(f'frame index verification failed: {error}')
