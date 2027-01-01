#!/usr/bin/env python3
"""Check the linked q35 private bank and immutable text PTE codecs."""
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

X86 = Path('kernel/linux/src/x86')
BANKS = X86 / 'banks.rs'
TEXT = X86 / 'text_leaf.rs'
INPUTS = (Path('kernel/linux/src/retirement.rs'), X86 / 'user_leaf.rs', BANKS, TEXT,
          Path('verification/x86-banks/proof.rs'))
MUTATIONS = (
    (BANKS, 'shift the second private bank', 'EXTRA: u64 = 0x0a00_0000', 'EXTRA: u64 = 0x0a00_1000'),
    (BANKS, 'include the first page beyond the bank', 'pa < EXTRA + SIZE', 'pa <= EXTRA + SIZE'),
    (BANKS, 'treat reserved bits as irrelevant', 'let adjusted = word -',
     'let adjusted = (word & 0x800f_ffff_ffff_ffff) -'),
    (BANKS, 'decode a hidden frame as a vacant word', 'if word == 0 {', 'if word & 0xfff == 0 {'),
    (BANKS, 'swap the server bank selector', 'Some((2, SERVER_LOW))', 'Some((3, SERVER_LOW))'),
    (TEXT, 'admit the excluded text frame', 'index >= FRAMES', 'index > FRAMES'),
    (TEXT, 'admit writable text', 'matches!(perm, Perm::Write)', 'false'),
    (TEXT, 'move the split to the last high page', 'FOLD: usize = 3584', 'FOLD: usize = 3583'),
    (TEXT, 'shift the low text bank', 'LOW: u64 = 0x0800_0000', 'LOW: u64 = 0x0800_1000'),
)


BOOTSTRAP_MUTATIONS = (
    (BANKS, 'shift the first bootstrap bank', 'BOOTSTRAP_LOW: u64 = 0x5000_0000',
     'BOOTSTRAP_LOW: u64 = 0x5400_0000'),
    (BANKS, 'accept the bootstrap low boundary as a private page',
     'pa < BOOTSTRAP_LOW_END', 'pa <= BOOTSTRAP_LOW_END'),
    (BANKS, 'misnumber the banks above four GiB', 'BOOTSTRAP_SPLIT + offset as usize,',
     'BOOTSTRAP_SPLIT + offset as usize + 1,'),
)


def host_test(env, host, features, module):
    command = ['cargo', 'test', '--locked', '--offline', '-p', 'keruba-linux', '--bin', 'keruba-linux',
               '--features', features, '--target', host, module]
    result = subprocess.check_output(command, cwd=ROOT, env=env, text=True, timeout=120)
    print(result, end='', flush=True)
    if 'test result: ok. 1 passed;' not in result:
        raise ValueError(f'missing native test for {features}: {module}')


def main():
    verus, host, env = pinned()
    command = [verus, '--no-cheating', '--crate-type=lib', '--triggers-mode', 'silent', str(INPUTS[-1])]
    server = [*command, '--cfg', 'feature="server-root"']
    bootstrap = [*server, '--cfg', 'feature="bootstrap"']
    for invocation in (command, server, bootstrap):
        subprocess.run(invocation, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {file: (ROOT / file).read_text() for file in INPUTS}
    with TemporaryDirectory(prefix='keruba-x86-banks-') as directory:
        check_mutations(server, env, Path(directory), inputs, MUTATIONS)
        check_mutations(bootstrap, env, Path(directory), inputs, BOOTSTRAP_MUTATIONS)
        env.update(CARGO_TARGET_DIR=directory, KERUBA_X86_TEST='1')
        host_test(env, host, 'image,large-root', 'memory::banks::tests')
        host_test(env, host, 'image,server-root', 'memory::banks::tests')
        host_test(env, host, 'image,server-root', 'memory::text_leaf::tests')
        host_test(env, host, 'image,bootstrap', 'memory::banks::tests')


if __name__ == '__main__':
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'x86 bank verification failed: {error}')
