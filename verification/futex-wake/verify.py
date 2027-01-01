#!/usr/bin/env python3
"""Verify futex wait, wake, requeue and exit decisions in both profiles."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from linked_checks import verify

SOURCE = Path('kernel/linux/src/futex/selection.rs')
ENROLL = Path('kernel/linux/src/futex/enrollment.rs')
TRANSFER = Path('kernel/linux/src/futex/transfer.rs')
OWNER = Path('kernel/linux/src/futex/owner.rs')
LIST = Path('kernel/linux/src/futex/list.rs')
PROOF = Path('verification/futex-wake/proof.rs')
STORE = 'ops.write_lock(slot, address, abandoned)?;'
SIGNAL = 'ops.wake_lock(slot, address, false, u32::MAX, 1);'
WRITE = f"""if let Some(abandoned) = write {{
                    {STORE}
                }}"""
WAKE = f"""if wake {{
                    {SIGNAL}
                }}"""
BETWEEN = '\n                '
FETCH = 'let next = ops.read_link(list.slot, node);'
CURRENT = '''if node != list.pending & !PI {
                    release_owner(ops, list.slot, list.tid, link, list.offset, false)?;
                }'''
PENDING = 'release_owner(ops, list.slot, list.tid, list.pending, list.offset, true)?;'
MUTATIONS = (
    (LIST, 'follow a disabled registration', 'if head == 0 {', 'if head == 1 {'),
    (LIST, 'read a different list owner', 'ops.read_link(slot, head)?;', 'ops.read_link(0, head)?;'),
    (LIST, 'skip a failed header read', 'ops.read_link(slot, head)?;',
     'match ops.read_link(slot, head) { Ok(link) => link, Err(_) => return Ok(()) };'),
    (LIST, 'read a different offset field', 'head.checked_add(8).ok_or', 'head.checked_add(4).ok_or'),
    (LIST, 'discard the signed displacement', 'let offset = raw as isize;', 'let offset = 0isize;'),
    (LIST, 'truncate a negative displacement', 'let offset = raw as isize;',
     'let offset = if raw > isize::MAX as usize { 0isize } else { raw as isize };'),
    (LIST, 'read the wrong pending field', 'head.checked_add(16)', 'head.checked_add(8)'),
    (LIST, 'hide header address overflow', 'head.checked_add(16).ok_or(14)', 'head.checked_add(16).ok_or(22)'),
    (LIST, 'start on the pending entry', 'let mut link = first;', 'let mut link = list.pending;'),
    (LIST, 'skip the last allowed list entry', 'LIST_LIMIT: usize = 2048', 'LIST_LIMIT: usize = 2047'),
    (LIST, 'allow an extra list entry', 'LIST_LIMIT: usize = 2048', 'LIST_LIMIT: usize = 2049'),
    (LIST, 'mistake a tagged sentinel for a node', 'link & !PI != list.head', 'link != list.head'),
    (LIST, 'read through a tagged successor', 'let node = link & !PI;', 'let node = link;'),
    (LIST, 'fetch after releasing the current word', FETCH + BETWEEN + CURRENT, CURRENT + BETWEEN + FETCH),
    (LIST, 'read another slot for the next link', FETCH, 'let next = ops.read_link(0, node);'),
    (LIST, 'stop before handling the current lock on a failed fetch', FETCH,
     'let next = ops.read_link(list.slot, node); if let Err(e) = next { return Err(e); }'),
    (LIST, 'release a linked pending lock twice', 'if node != list.pending & !PI {', 'if true {'),
    (LIST, 'use the pending tag to suppress a skip', 'if node != list.pending & !PI {',
     'if node != list.pending {'),
    (LIST, 'drop the current PI tag', 'list.tid, link, list.offset, false', 'list.tid, node, list.offset, false'),
    (LIST, 'apply pending semantics to an ordinary node', 'list.offset, false)?;', 'list.offset, true)?;'),
    (LIST, 'continue after a failed current lock operation', CURRENT, CURRENT.replace('release_owner(',
     'let _ = release_owner(').replace(')?;', ');')),
    (LIST, 'use the first link again', 'link = next?;', 'link = first;'),
    (LIST, 'skip a pending unlock at the list limit', 'if list.pending & !PI != 0 {',
     'if left != 0 && list.pending & !PI != 0 {'),
    (LIST, 'treat only a tag as a pending pointer', 'if list.pending & !PI != 0 {', 'if list.pending != 0 {'),
    (LIST, 'omit priority tag on pending release', PENDING, PENDING.replace('list.pending,', 'list.pending & !PI,')),
    (LIST, 'forget the pending unlock', PENDING, PENDING.replace('true', 'false')),
    (LIST, 'release the pending operation twice', PENDING, PENDING + ' ' + PENDING),
    (LIST, 'swallow the pending operation error', PENDING, 'let _ = ' + PENDING.replace(')?;', ');')),

    (OWNER, 'keep the PI tag in the address', '(link & !PI).checked_add_signed', 'link.checked_add_signed'),
    (OWNER, 'ignore the signed lock offset', '.checked_add_signed(offset)', '.checked_add_signed(0)'),
    (OWNER, 'wrap the lock address on overflow', 'None => return Err(14)', 'None => 0'),
    (OWNER, 'load an unaligned lock', 'if address & 3 != 0', 'if address & 1 != 0'),
    (OWNER, 'return a fault for misalignment', 'return Err(22);', 'return Err(14);'),
    (OWNER, 'read the leader instead of the retiring slot', 'ops.read_lock(slot,', 'ops.read_lock(0,'),
    (OWNER, 'read the node instead of the word', 'ops.read_lock(slot, address)', 'ops.read_lock(slot, link)'),
    (OWNER, 'treat a failed load as an unlocked word', 'ops.read_lock(slot, address)?;',
     'match ops.read_lock(slot, address) { Ok(word) => word, Err(_) => 0 };'),
    (OWNER, 'treat every lock as pending', 'retire_word(word, tid, pending,', 'retire_word(word, tid, true,'),
    (OWNER, 'drop the PI tag on release', 'pending, link & PI != 0', 'pending, false'),
    (OWNER, 'write a different slot', 'ops.write_lock(slot,', 'ops.write_lock(0,'),
    (OWNER, 'write the node instead of the word', 'slot, address, abandoned)', 'slot, link, abandoned)'),
    (OWNER, 'store the old word', 'slot, address, abandoned)', 'slot, address, word)'),
    (OWNER, 'swallow a failed store', STORE, 'let _ = ops.write_lock(slot, address, abandoned);'),
    (OWNER, 'publish a wake after a failed store', STORE,
     f'if let Err(e) = ops.write_lock(slot, address, abandoned) {{ {SIGNAL} return Err(e); }}'),
    (OWNER, 'wake before storing abandonment', WRITE + BETWEEN + WAKE, WAKE + BETWEEN + WRITE),
    (OWNER, 'wake the leader instead of the retiring slot', 'ops.wake_lock(slot,', 'ops.wake_lock(0,'),
    (OWNER, 'wake using the node address', 'ops.wake_lock(slot, address,', 'ops.wake_lock(slot, link,'),
    (OWNER, 'wake a private robust key', 'ops.wake_lock(slot, address, false,', 'ops.wake_lock(slot, address, true,'),
    (OWNER, 'filter robust waiters', SIGNAL, 'ops.wake_lock(slot, address, false, 1, 1);'),
    (OWNER, 'wake two robust waiters', SIGNAL, 'ops.wake_lock(slot, address, false, u32::MAX, 2);'),
    (OWNER, 'write through a disabled registration', 'address == 0 || owners', 'owners'),
    (OWNER, 'clear on last VM release', 'owners <= 1', 'owners < 1'),
    (OWNER, 'skip a two-owner VM', 'owners <= 1', 'owners <= 2'),
    (OWNER, 'leave a stale TID', 'ops.store_tid(address, 0)', 'ops.store_tid(address, 1)'),
    (OWNER, 'write to another word', 'ops.store_tid(address, 0)', 'ops.store_tid(0, 0)'),
    (OWNER, 'skip the clear attempt', 'let stored = ops.store_tid(address, 0);', 'let stored = true;'),
    (OWNER, 'wake an unaligned address', 'address & 3 == 0 && ', ''),
    (OWNER, 'lose a read-only shared wake', 'stored || ops.readable_shared_tid(address)', 'stored'),
    (OWNER, 'wake without a usable key', 'stored || ops.readable_shared_tid(address)', 'true'),
    (OWNER, 'wake a private join key', 'ops.wake_tid(address, false, u32::MAX, 1', 'ops.wake_tid(address, true, u32::MAX, 1'),
    (OWNER, 'restrict the join bitset', 'ops.wake_tid(address, false, u32::MAX, 1', 'ops.wake_tid(address, false, 1, 1'),
    (OWNER, 'wake two joiners', 'ops.wake_tid(address, false, u32::MAX, 1', 'ops.wake_tid(address, false, u32::MAX, 2'),
    (OWNER, 'wake before clearing', 'let stored = ops.store_tid(address, 0);',
     'ops.wake_tid(address, false, u32::MAX, 1); let stored = ops.store_tid(address, 0);'),
    (OWNER, 'issue owner zero', 'cursor <= 0', 'cursor < 0'),
    (OWNER, 'skip the last owner', 'cursor as u32 > TID_MASK', 'cursor as u32 >= TID_MASK'),
    (OWNER, 'overlap the owner died bit', 'cursor as u32 > TID_MASK', 'cursor as u32 > TID_MASK + 1'),
    (OWNER, 'fail with a different exhaustion error', 'return Err(AGAIN);', 'return Err(22);'),
    (OWNER, 'reissue the same owner', 'Ok((cursor, cursor + 1))', 'Ok((cursor, cursor))'),
    (OWNER, 'compare mutex flags as part of the owner', 'word & TID_MASK', 'word'),
    (OWNER, 'replace a different owner', 'if owner == tid {', 'if owner != tid {'),
    (OWNER, 'drop the waiter flag', '(word & WAITERS) | OWNER_DIED', 'OWNER_DIED'),
    (OWNER, 'retain the dead owner', '(word & WAITERS) | OWNER_DIED', 'word | OWNER_DIED'),
    (OWNER, 'clear the owner without marking its death', '(word & WAITERS) | OWNER_DIED', 'word & WAITERS'),
    (OWNER, 'suppress the waiter wake', 'Some(abandoned), waiting && !pi', 'Some(abandoned), false'),
    (OWNER, 'wake a priority-inheritance waiter', 'Some(abandoned), waiting && !pi', 'Some(abandoned), waiting'),
    (OWNER, 'wake an unlinked non-pending record', '!pi && pending &&', '!pi &&'),
    (OWNER, 'miss a pending release', 'owner == 0 || !waiting', 'owner == 0 && !waiting'),
    (OWNER, 'wake on a pending priority-inheritance unlock', '!pi && pending &&', 'pending &&'),
    (TRANSFER, 'count only a prefix of the table', 'while [slot < TASKS]', 'while [slot + 1 < TASKS]'),
    (TRANSFER, 'count completed or unrelated waiters', 'if found {', 'if true {'),
    (TRANSFER, 'count only one source mask', 'candidate(&tasks[slot].pending.futex, source, u32::MAX)',
     'candidate(&tasks[slot].pending.futex, source, 1)'),
    (TRANSFER, 'skip the last transfer', 'while [*last < end]', 'while [*last < end && false]'),
    (TRANSFER, 'move a destination waiter', 'select(tasks, source, u32::MAX)',
     'select(tasks, destination, u32::MAX)'),
    (TRANSFER, 'omit sequence advance during a move', '*last += 1;', ''),
    (TRANSFER, 'change sequence without moving', 'wait.identity = destination;', ''),
    (TRANSFER, 'reuse the old source sequence', 'wait.sequence = *last;', ''),
    (TRANSFER, 'reset the deadline', 'wait.sequence = *last;', 'wait.sequence = *last; wait.deadline = None;'),
    (TRANSFER, 'lose the wake mask', 'wait.sequence = *last;', 'wait.sequence = *last; wait.bits = 0;'),
    (TRANSFER, 'restart a moved relative wait', 'wait.sequence = *last;',
     'wait.sequence = *last; wait.restartable = true;'),
    (TRANSFER, 'skip expiration before counting', 'expire_all(tasks, now);', ''),
    (TRANSFER, 'include woken slots in the move count', 'waiting - wake', 'waiting'),
    (TRANSFER, 'ignore move limit', 'remaining < move_limit', 'true'),
    (TRANSFER, 'append same-key waiters', 'if source == destination', 'if false'),
    (TRANSFER, 'wake before reporting sequence exhaustion', 'return Err(AGAIN);',
     'wake_many(tasks, source, u32::MAX, wake); return Err(AGAIN);'),
    (TRANSFER, 'lose the moved count', 'Ok(woken + moved)', 'Ok(woken)'),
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
    verify(SOURCE, PROOF, MUTATIONS, 'futex::', 35, extra_sources=(ENROLL, TRANSFER, OWNER, LIST),
           extra_filters=('process::tests::anonymous::clear_tid_', 'process::tests::robust_'))
    verify(SOURCE, PROOF, MUTATIONS, 'futex::', 19, cfg='server_root', extra_sources=(ENROLL, TRANSFER, OWNER, LIST),
           profile=('--features', 'image,server-root', '--bin', 'keruba-linux'))
