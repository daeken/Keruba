#!/usr/bin/env python3
"""Verify futex enrollment, expiry, wake, cancellation and retry in the default and Server profiles."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path('kernel/linux/src/futex/selection.rs')
ENROLL = Path('kernel/linux/src/futex/enrollment.rs')
PROOF = Path('verification/futex-wake/proof.rs')
MUTATIONS = (
    (ENROLL, 'expire a previous success', 'if wait.result.is_none()', 'if true'),
    (ENROLL, 'omit realtime offset', 'now.monotonic.saturating_add(now.offset)', 'now.monotonic'),
    (ENROLL, 'miss the exact deadline', 'if clock >= deadline.nanos', 'if clock > deadline.nanos'),
    (ENROLL, 'enroll despite a changed word', 'if observed != request.expected', 'if false'),
    (ENROLL, 'repeat a sequence number', 'last.checked_add(1)', 'last.checked_add(0)'),
    (ENROLL, 'ignore relative start', 'now.monotonic.saturating_add(nanos)', 'nanos'),
    (ENROLL, 'restart a relative timeout', 'request.timeout.is_none() || request.absolute', 'true'),
    (ENROLL, 'drop the waiter bitset', 'bits: request.bits,', 'bits: 0,'),
    (ENROLL, 'park an expired wait', 'expire(&mut wait, now);\n                if let Some(done) = wait.result {\n                    return done;',
     'if let Some(done) = wait.result {\n                    return done;'),
    (ENROLL, 'omit publication', '*slot = Some(wait);', '*slot = None;'),
    (ENROLL, 'omit sequence advance', '*last = sequence;', '*last = *last;'),
    (ENROLL, 'return a stale completion', '*slot = None;', '*slot = Some(wait);'),
    (ENROLL, 'leave a canceled wait enrolled', 'match slot.take()', 'match *slot'),
    (ENROLL, 'discard the restart policy', 'Some(wait) => wait.restartable,', 'Some(wait) => false,'),
    (SOURCE, 'wake only once even for a larger limit', 'while [delivered < limit]',
     'while [delivered < limit && delivered == 0]'),
    (SOURCE, 'lose a partial wake count', 'return delivered;', 'return 0;'),
    (SOURCE, 'ignore the mask in the wake loop', 'let winner = wake_one(tasks, identity, bits);',
     'let winner = wake_one(tasks, identity, 0);'),
    (SOURCE, 'skip the last timeout', 'while [index < TASKS]', 'while [index + 1 < TASKS]'),
    (SOURCE, 'forget an expired result', 'tasks[index].pending.futex = Some(wait);', ''),
    (SOURCE, 'select before sampling time', 'expire_all(tasks, now);', ''),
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
    verify(SOURCE, PROOF, MUTATIONS, 'futex::', 9, extra_sources=(ENROLL,))
    verify(SOURCE, PROOF, MUTATIONS, 'futex::', 6, cfg='server_root', extra_sources=(ENROLL,),
           profile=('--features', 'image,server-root', '--bin', 'keruba-linux'))
