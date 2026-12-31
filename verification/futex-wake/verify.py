#!/usr/bin/env python3
"""Verify futex wake selection and publication in the default and Server profiles."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path('kernel/linux/src/futex/selection.rs')
PROOF = Path('verification/futex-wake/proof.rs')
MUTATIONS = (
    (SOURCE, 'reselect a completed wait', 'wait.result.is_none() && wait.identity == identity',
     'wait.identity == identity'),
    (SOURCE, 'ignore the futex identity', ' && wait.identity == identity', ''),
    (SOURCE, 'accept any bitset', ' && wait.bits & bits != 0', ''),
    (SOURCE, 'require identical bitsets', 'wait.bits & bits != 0', 'wait.bits == bits'),
    (SOURCE, 'prefer a newer enrollment', 'sequence < best.unwrap().1', 'sequence > best.unwrap().1'),
    (SOURCE, 'prefer a later slot on a tie', 'sequence < best.unwrap().1', 'sequence <= best.unwrap().1'),
    (SOURCE, 'omit the last task slot', 'while [slot < TASKS]', 'while [slot + 1 < TASKS]'),
    (SOURCE, 'omit result publication', 'wait.result = Some(Ok(0));', 'wait.result = None;'),
    (SOURCE, 'publish to the wrong slot', 'tasks[slot].pending.futex = Some(wait);',
     'tasks[0].pending.futex = Some(wait);'),
)


if __name__ == '__main__':
    verify(SOURCE, PROOF, MUTATIONS, 'futex::', 5)
    verify(SOURCE, PROOF, MUTATIONS, 'futex::', 2, cfg='server_root',
           profile=('--features', 'image,server-root', '--bin', 'keruba-linux'))
