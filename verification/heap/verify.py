#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Prove fixed heap range admission and check both syscall ABIs."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify, verify_both_abis

SOURCE = Path('kernel/linux/src/vm/heap.rs')
PROOF = Path('verification/heap/proof.rs')
MUTATIONS = tuple((SOURCE, *edit) for edit in (
    ('ignore misaligned unmap', 'start % PAGE != 0 || len == 0', 'len == 0'),
    ('allow a zero-length request', 'start % PAGE != 0 || len == 0', 'start % PAGE != 0'),
    ('swap the rounding error', 'return Err(22);', 'return Err(12);'),
    ('shorten a full page', 'return Ok(end);', 'return Ok(end - 1);'),
    ('round down instead of up', 'Ok(end + padding)', 'Ok(end - tail)'),
    ('allow the last unroundable byte', 'if padding > usize::MAX - end {\n                    return Err(12);',
     'if padding > usize::MAX - end {\n                    return Ok(end);'),
    ('start below the user floor', 'floor >= 0x10000', 'true'),
    ('accept a misaligned floor', 'floor % PAGE == 0', 'true'),
    ('ignore the ELF boundary', 'floor <= start', 'true'),
    ('exclude the first heap page', 'floor <= start', 'floor < start'),
    ('allow a misaligned replacement', 'start % PAGE == 0', 'true'),
    ('reduce the heap window', '0x0800_0000', '0x07ff_f000'),
    ('allow a partial replacement page', 'bytes % PAGE == 0', 'true'),
    ('reject a single page', 'bytes >= PAGE', 'bytes > PAGE'),
    ('accept the page above the break', 'bytes - PAGE < top', 'bytes - PAGE <= top'),
    ('reject a final partial page', 'start + bytes - PAGE < top', 'start + bytes <= top'),
    ('change the page size', 'const PAGE: usize = 4096;', 'const PAGE: usize = 8192;'),
))


if __name__ == '__main__':
    verify_both_abis(SOURCE, PROOF, MUTATIONS, {'vm::heap::tests::': 2, 'process::tests::heap::': 4})
    xavier = tuple((path, name, '0x0a00_0000', '0x09ff_f000') if old == '0x0800_0000'
                   else (path, name, old, new) for path, name, old, new in MUTATIONS)
    verify(SOURCE, PROOF, xavier, 'vm::heap::tests::', 3, cfg='keruba_xavier',
           profile=('--features', 'xavier', '--bin', 'keruba-linux'),
           extra_filters=('memory::tests::main_memory_must_stop_before_the_first_possible_mmio_page',))
