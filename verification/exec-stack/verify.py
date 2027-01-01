#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Verify stack limit updates and the exec layout, then exercise both syscall ABIs."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify_both_abis

SOURCE = Path('kernel/linux/src/exec_stack.rs')
PROOF = Path('verification/exec-stack/proof.rs')
MUTATIONS = tuple((SOURCE, name, prior, after) for name, prior, after in (
    ('reject equal limits', 'if soft > hard {\n                    return', 'if soft >= hard {\n                    return'),
    ('misclassify bad order', 'return Err(LimitError::Invalid);', 'return Err(LimitError::Denied);'),
    ('allow the cap to be exceeded', 'hard > STACK_SIZE as u64', 'false'),
    ('require permission for a non-raise', 'hard > previous_hard as u64', 'hard >= previous_hard as u64'),
    ('discard the supplied permission', '&& !may_raise', '&& true'),
    ('swap the two returned limits', 'Ok((soft as usize, hard as usize))\n            }',
     'Ok((hard as usize, soft as usize))\n            }'),
    ('accept a zero-sized initial vector', 'sp >= STACK_TOP', 'sp > STACK_TOP'),
    ('exclude the first staged byte', 'sp < staged', 'sp <= staged'),
    ('reject a precise fit', 'STACK_TOP - sp > soft', 'STACK_TOP - sp >= soft'),
    ('admit a stack larger than the cap', 'soft > STACK_SIZE ||', 'soft > STACK_SIZE + 1 ||'),
    ('omit rounding a partial page', 'low - low % PAGE', 'low'),
    ('round down by a half-page', 'low % PAGE', 'low % 2048'),
    ('copy the entire staging area onto small stacks', 'if bottom > staged', 'if false'),
    ('reuse the beginning of the staging buffer', 'skip: copy_at - staged', 'skip: 0'),
    ('move the initial stack ceiling', '0x3ff0_0000', '0x3fe0_0000'),
))


if __name__ == '__main__':
    verify_both_abis(SOURCE, PROOF, MUTATIONS, {'exec_stack::tests::': 2, 'process::tests::limits::': 5})
