#!/usr/bin/env python3
"""Check the UDP batch code used in the developer bootstrap profile."""

from pathlib import Path
import re
import subprocess
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import ROOT, check_mutations, pinned, verus_timeout

SOURCE = Path('kernel/linux/src/socket/datagram/batch.rs')
PROOF = Path('verification/datagram-batch/proof.rs')
TEST_PREFIX = 'socket::datagram::batch::tests::'
TESTS = {
    'lp64_message_address_uses_the_linux_stride_and_result_offset',
    'message_address_rejects_overflow_at_each_operation',
    'batch_uses_the_low_u32_count_and_caps_calls_at_1024',
    'batch_stops_at_the_first_error_and_preserves_only_completed_progress',
    'an_address_failure_after_one_valid_entry_returns_partial_progress',
}
MUTATIONS = (
    (SOURCE, 'use the wrong LP64 message stride',
     'const MMSG_SIZE: usize = 64;', 'const MMSG_SIZE: usize = 56;'),
    (SOURCE, 'use the wrong result field offset',
     'const LENGTH_OFFSET: usize = 56;', 'const LENGTH_OFFSET: usize = 52;'),
    (SOURCE, 'wrap the entry offset',
     'index.checked_mul(MMSG_SIZE)', 'Some(index.wrapping_mul(MMSG_SIZE))'),
    (SOURCE, 'wrap the header address',
     'base.checked_add(offset)', 'Some(base.wrapping_add(offset))'),
    (SOURCE, 'wrap the result address',
     'address.checked_add(LENGTH_OFFSET)', 'Some(address.wrapping_add(LENGTH_OFFSET))'),
    (SOURCE, 'use the full register for the unsigned count',
     '(requested as u32 as usize).min(LIMIT)', 'requested.min(LIMIT)'),
    (SOURCE, 'stop one entry below the batch limit',
     'const LIMIT: usize = 1024;', 'const LIMIT: usize = 1023;'),
    (SOURCE, 'discard the first failure',
     'return if index == 0 { Err(error) } else { Ok(index) };', 'return Ok(index);'),
    (SOURCE, 'return an error after partial progress',
     'return if index == 0 { Err(error) } else { Ok(index) };', 'return Err(error);'),
    (SOURCE, 'retry a batch entry',
     'let outcome = send.send_one(index);',
     'let _ = send.send_one(index); let outcome = send.send_one(index);'),
)


def main():
    verus, host, env = pinned()
    command = [verus, '--no-cheating', '--crate-type=lib', '--triggers-mode', 'silent', str(PROOF)]
    subprocess.run(command, cwd=ROOT, env=env, check=True, timeout=verus_timeout(env))
    inputs = {path: (ROOT / path).read_text() for path in (SOURCE, PROOF)}
    with TemporaryDirectory(prefix='keruba-datagram-batch-') as directory:
        scratch = Path(directory)
        check_mutations(command, env, scratch, inputs, MUTATIONS)
        env['CARGO_TARGET_DIR'] = str(scratch / 'cargo')
        env.setdefault('CARGO_PROFILE_TEST_DEBUG', '0')
        env.setdefault('CARGO_PROFILE_DEV_DEBUG', '0')
        env.setdefault('CARGO_INCREMENTAL', '0')
        if host.startswith('x86_64-'):
            env['KERUBA_X86_TEST'] = '1'
        else:
            env.pop('KERUBA_X86_TEST', None)
        log = subprocess.check_output([
            'cargo', 'test', '--locked', '--offline', '--manifest-path', 'kernel/linux-net/Cargo.toml',
            '--features', 'bootstrap', '--bin', 'keruba-linux', '--target', host, TEST_PREFIX,
        ], cwd=ROOT, env=env, text=True, timeout=300)
        print(log, end='', flush=True)
        passed = re.findall(r'^test ' + re.escape(TEST_PREFIX) + r'(\w+) \.\.\. ok$', log, re.M)
        if not TESTS.issubset(passed):
            raise ValueError(f'missing native UDP batch tests: {", ".join(sorted(TESTS - set(passed)))}')


if __name__ == '__main__':
    try:
        main()
    except (OSError, KeyError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f'UDP datagram batch verification failed: {error}')
