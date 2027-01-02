# Futex wait, wake, requeue and robust ownership

## Preparing and applying a request

The [syscall handler](../../kernel/linux/src/futex.rs) supplies the
registers and address limit to the [entry code](../../kernel/linux/src/futex/entry.rs).
The kernel and Verus expand the same control flow. If the current
thread has a saved wait, it takes precedence even if the registers
would otherwise wake a different thread. This path samples the clock
once, does no user reads and leaves every other slot and the sequence
counter alone. The current slot and result obey the retry rule below.

With no saved wait, the legacy entry function calls
[prepare and apply](../../kernel/linux/src/futex/arguments.rs) in one
turn. The proof records the user access log at every clock sample. On
return, the old sample history must have grown by exactly one entry
containing the final access log. This detects an extra sample, sampling
before a required read and fetching a pointer on retry. The complete
table, counter and status must match the application of the value
specified for these registers, even after a failed read.

For arbitrary values of all six registers, `prepare` checks which
timespec reads, word reads and stores are attempted, including failing
accesses. Its contract compares the return value and the ordered log.
The VM adapter supplies a stable result for each input address and
maps an address and private flag to a queue identity.

- Decode the low 32 bits of flags, values and masks. Keep unknown command
  bits. A wait with a timeout reads it before validating the futex
  address or mask. A relative wait and an absolute wait keep their
  respective clock rules. Wakes ignore the timeout register.
- A private wake checks alignment and range without reading the word.
  A non-private wake checks readability. A nonpositive signed wake
  count still permits one match. Waits keep the expected value and
  the observed word separate.
- Requeue rejects negative signed counts. Both keys must be in range.
  A shared request checks the destination before the source. A private
  request reads only the source and only when a comparison is requested.
  A comparison failure leaves both queues alone.

Given an empty wait slot, `apply` preserves the entire table and sequence
on a preparation error and returns the same error. Otherwise it invokes
the verified wait, wake or transfer operation. The postcondition checks
the resulting table, counter and return value against the corresponding
contract. The wait case includes the rest of the calling task as well
as every other slot. The entry contract ties this result to the original
slot and input. It assumes CPU 0 has exclusive access throughout, the VM
reader leaves the table and clock alone and the clock returns the
supplied observation. Raw register decoding, VM access and timekeeping
still need independent checks.

[Six native argument cases](../../compat/thread-arguments/README.md)
exercise this order through the real VM and both syscall ABIs.

## Typed waits, wakes and requeue

The [single-word entry](../../kernel/linux/src/futex/typed.rs) first
checks for a saved wait. A retry cannot read new descriptors, even when
the new register values look like a requeue. For a fresh call the
[executable translation](../../kernel/linux/src/futex/typed_map.rs)
and the [contract](typed.rs) check the following.

- For a 32-bit word, preserve scope, mask, expected value and deadline.
  Ignore the clock selector without a deadline. A timed wait accepts
  only the monotonic or realtime clock.
- For requeue, check the call flags first. Fetch and validate each
  descriptor in order, 24 bytes apart. Stop at the first error, including
  address overflow. Both values must fit, both scopes must agree and
  only the first value supplies the comparison.
- Translation errors and zero-count wakes leave the table, counter and
  sample history unchanged. A zero-count wake still performs normal
  validation. Every other accepted request goes through the existing
  entry contract with the translated registers and ordered read log.

A [hosted kernel test](../../kernel/linux/src/futex/typed.rs) places
the first record at the end of a mapped page. A valid first record
allows the second read to return `EFAULT`. A nonzero reserved field in
the first record returns `EINVAL` before the second read.

The VM adapter supplies the little-endian descriptor fields or a read
error. The proof assumes that this copy reflects user memory and that
the syscall dispatcher supplies the native register values. The
[six guest cases](../../compat/thread-futex2/README.md) exercise the
two ABIs and the shared queue with the original futex interface. They
do not cover vector waits.

## Updating a word and waking two queues

`FUTEX_WAKE_OP` [updates the second word](../../kernel/linux/src/futex/wake_op.rs)
before waking any thread. The [contract](operation.rs) checks signed
12-bit arguments, the optional bit shift, all five updates including
32-bit wraparound, and six signed comparisons against the **old** word.
A failed store leaves the queues alone. An unsupported comparison can
fail after a successful store, also leaving both queues alone.

The proof starts with the input snapshot. The access log records the
address and exact value requested from the store adapter. This operation
makes no further user reads. The adapter must perform the requested
store on success. CPU 0 must also have exclusive access to the word
through every shared alias for the duration of the operation.

After sampling deadlines once, the first wake takes its prefix. The
comparison can enable a second prefix from the remaining table. Both
prefixes contain only eligible waiters. Their changed slots are
disjoint even for identical keys. The sum fits in the task limit and
counts every newly completed slot exactly once. The [guest tests](../../compat/thread-wake-op/README.md)
also exercise two different mappings of the same memory.

## Enrolling and retrying

The kernel and Verus use the same [wait types and
transitions](../../kernel/linux/src/futex/enrollment.rs). With an empty
wait slot, a changed word or a full sequence counter returns `EAGAIN`.
A deadline that has arrived returns `ETIMEDOUT`. These paths leave the
counter and slot alone. Success advances the counter by one without
wrapping and installs a pending wait. Two successful enrollments through
the same counter get strictly increasing sequence numbers.

A relative wait records its deadline once, saturating at the largest
representable timestamp. An absolute realtime wait compares against
monotonic time plus the supplied offset. Retrying a pending wait leaves
it unchanged until its deadline. A recorded success or timeout takes
precedence over all later clock samples. Retry consumes the result and
clears the slot. Cancellation clears the slot and reports whether the
wait had no deadline. This result follows from the saved deadline,
so there is no separate flag that could fall out of sync when the
kernel moves a waiter.

The [signal path](../../kernel/linux/src/blocking.rs) calls the
[same decision](../../kernel/linux/src/blocking/restart.rs) that Verus
checks. It removes any wait and decides whether the call can restart.
Without `SA_RESTART` the answer is always no. With the flag, a legacy
futex resumes only an untimed wait. The [single-word `futex_wait`
syscall](../../compat/thread-futex2/README.md) can also restart with
an absolute deadline. Verus checks the full list of eligible operations
against common syscall numbers and the saved slot. The caller supplies
the decoded number and signal flags. This includes a blocked UDP
`sendmmsg` in the developer kernel. The proof covers the restart
decision. The separate datagram tests check that a batch returns its
completed count when a later send fails.

## Restoring registers on interruption

When a caught signal interrupts a blocked syscall,
[the caller](../../kernel/linux/src/blocking.rs)
passes the program counter, all 31 saved frame words, and the saved
native number and arguments to [the register step](../../kernel/linux/src/blocking/restart.rs).
The scheduler has already truncated the syscall number to 32 bits.
The `preadv2` and `pwritev2` restart tests include the offset that selects
the ordinary vector operation internally. A restart still needs the
original native number and all six original arguments.

| Outcome | Program counter | Register changes |
| --- | --- | --- |
| Return an error | Unchanged | Only slot zero receives the negative error as a machine word. |
| Restart AArch64 | Subtract four bytes | X8 gets the saved number. X0 through X5 get the arguments. |
| Restart x86-64 | Subtract two bytes | RAX gets the saved number. RDI, RSI, RDX, R10, R8 and R9 get the arguments. |
| Counter too small for a restart | Unchanged | The step returns `EFAULT` without writing any register. |

Verus checks the same function for either ABI, including the words that
must stay unchanged. The [host tests](../../kernel/linux/src/blocking/tests.rs)
give each slot a distinct value. They check the boundary where a rewind
lands exactly at zero and the smaller counters where it must fail.
The caller has already taken the pending call and cancelled the wait.
The register guarantee on error does not undo that cleanup.

This claim assumes the slot layout and the supplied values are correct.
It excludes the trap instruction itself, the caller's choice between
return and restart, signal-frame construction, `sigreturn` and actual
execution after the handler. Those links remain part of
`PO-M4-CONTEXT`. The [signal tests](../../compat/thread-futex2/README.md)
exercise delivery and restart in a guest.

The hosted tests also park actual typed and legacy waits with both
deadline choices. With each restart setting they inspect the return
registers and check that a later wake finds no remaining waiter.

## Selecting a waiter

CPU 0 samples the clock once per wake. The kernel and Verus expand the
same expiry sweep, eligibility checks, bounded scan, result publication
and wake loop. The default, server-root and Xavier disk-root profiles
use 16, 32 and 64 task slots respectively.
[Wake caller](../../kernel/linux/src/futex.rs),
[shared source](../../kernel/linux/src/futex/selection.rs).

For one invocation, any occupied slot is eligible exactly when the supplied
identity matches, its bitset overlaps the wake mask, and its result is empty.
The returned slot has the lowest enrollment sequence of all eligible waits,
with the first slot breaking ties. The scan returns no selection exactly when
the eligible set is empty. On success, the chosen wait's result becomes
`Some(Ok(0))`. Its other fields and all other slots are preserved. A failed
selection preserves the table. A two-call client checks that the step cannot
complete the same slot twice without an intervening table edit. [Proof](proof.rs).

## Completing a batch

The sweep checks all slots against the same clock. This includes
unrelated keys. It preserves any previously published result. The wake
loop then changes exactly the smaller of the requested limit and the
number of still eligible slots. Every changed slot gets success once.
Every slot that changes precedes every eligible slot left waiting, in
sequence order with the same tie break. The proof counts distinct
changes by comparing the final table with the table after expiry.

## Moving waiters between queues

After a successful source comparison for `FUTEX_CMP_REQUEUE`, or
immediately for `FUTEX_REQUEUE`, the [caller](../../kernel/linux/src/futex/arguments.rs)
runs the [shared transfer loop](../../kernel/linux/src/futex/transfer.rs).
The proof checks the following properties for arbitrary table contents,
decoded limits and one clock sample.

- Expire the table first. Count the remaining candidates exactly. If
  the sequence numbers for the new destination positions would overflow,
  return `EAGAIN` without any further change to the table or counter.
- Complete the oldest waiters up to the wake limit. Move the next
  waiters in source order up to the move limit. Return the exact sum.
  A move to the same key counts without consuming any sequence number
  or changing the waiter.
- For distinct keys, change only the destination identity and sequence.
  The proof compares entire projected tasks, including the deadline,
  bitset and pending result. Each moved waiter gets a
  distinct sequence greater than the incoming counter. Given that the
  caller's counter covers all previous enrollments, existing destination
  waiters therefore keep their places ahead of the moved waiters.

The [native comparisons](../../compat/thread-requeue/README.md) also
exercise source-word comparison, address aliases and file lifetime.
The preparation proof checks comparison and argument handling given
accurate reads. Alias resolution and the relationship between the
counter and historical enrollments remain separate obligations.

## Clearing the thread ID

A thread can register a word for the kernel to clear when it exits.
The [exit and exec paths](../../kernel/linux/src/process/threads.rs)
release the old robust list, consume this registration and then
release a waiting `vfork` parent. The caller still owns the old address
space. At exec, sibling retirement has already finished.

Verus checks the sequence of calls in the production
[clear_tid function](../../kernel/linux/src/futex/owner.rs) against a
log of store attempts and wake requests. For a null registration or
at most one owner of the VM, the log stays unchanged. Otherwise
the kernel attempts one store of zero. An aligned word gets one
non-private wake request with all bits set and a limit of one if
the write succeeded or the shared mapping is still readable.
The latter matters when a process makes shared memory read-only.

The proof takes the address, VM owner count and memory permissions as
inputs. A [separate proof](../resource-lifetime/README.md#counting-owners-before-a-handoff)
checks how the kernel counts the tasks with that VM key.
Calling the function at the right time, copying to user memory,
resolving aliases and connecting this request to the verified wake
loop remain outside this proof. The [hosted tests](../../kernel/linux/src/process/tests/anonymous.rs)
exercise those connections, including a worker outliving the leader
and a `vfork` child exiting or replacing its program.

## Robust mutex ownership

The [executable decisions](../../kernel/linux/src/futex/owner.rs) reserve
one numeric ID and handle one copied word during exit or exec. An ID in
the range 1 through 1,073,741,823 gets the next cursor. Its successor
can be the first exhausted value. The next reservation then returns
`EAGAIN`. Both process and thread creation call this function.

The proof interprets the low 30 bits as the word modulo 2³⁰. A bit-vector
lemma relates that number to the actual mask. For any such retiring ID
and any 32-bit word, only its owner can get a replacement. The replacement
must be `0x40000000` without waiters or `0xc0000000` with waiters. Both
values clear the ID and set `OWNER_DIED`.

For a matching ID, a non-PI waiter's flag requests a wake. For a different
ID, an unfinished unlock requests a wake only when the owner field is
zero or the waiter bit is clear. No priority-inheritance tag requests a
wake. This last rule excludes PI waiter handling from the supported path.

[The list walker](../../kernel/linux/src/futex/list.rs) supplies a
thread slot, its old TID, a tagged link, a signed offset and a pending
flag. Verus also checks the executable `release_owner` routine. It computes
the word address after removing the low tag. Overflow returns `EFAULT`
and an unaligned word returns `EINVAL`, both before any VM access.

The contract records every load, store attempt and wake request against
the supplied slot, even when the caller is retiring a sibling. A failed
load or store returns the access error without waking. If a replacement is
needed, a wake must follow a successful store. An unfinished unlock with
no owner can wake without storing. Every wake requests one waiter at the
same address with a non-private key and all mask bits set.

## Walking a robust list

The [kernel adapter](../../kernel/linux/src/futex/robust.rs) takes the
registered pointer before dropping the old VM or changing the TID. Verus
checks the [executable header reads and loop](../../kernel/linux/src/futex/list.rs)
against a recursive specification of the remaining operations. A disabled
registration produces no access. The three native words are the first
link, signed offset and pending link. The second word denotes a negative
displacement when its sign bit is set. The proof relates the machine cast
to mathematical subtraction of the entire unsigned range.

A loop invariant equates the required result and complete log at entry
with the result and log for the remaining links at each iteration.
The specification accepts any reply for each access, indexed by event
position, slot and address. Two visits to the same pointer may return
different values. The loop consumes one unit of its 2,048-link budget
even if the link belongs to the pending operation.

- Each step fetches the successor first. A failed fetch still permits
  release of the current ordinary lock. A failed release stops the walk.
  Neither failure can trigger an extra pending release.
- The sentinel and the pending address are compared after stripping the
  link tag. The pending operation is skipped during the walk. On reaching
  the sentinel or the limit, process a nonzero pending address exactly
  once with its own tag.
- The log includes every access and wake request from
  [the single-lock operation](#robust-mutex-ownership). The caller
  deliberately ignores a walk error so a partial list cannot block exit.

[Six paired cases](../../compat/thread-robust/README.md) observe the
resulting words on both ABIs. The proof assumes a correct slot, head,
TID and VM adapter. Publishing TIDs, keeping the space stable, choosing
the correct key and delivering the wake remain separate obligations.

## Scope and reproduction

The model uses scalar tokens for the production identity equality classes, and
models the rest of the task with fields untouched by wake. The key construction
for VM generations, addresses and shared backing remains a caller
obligation. A client in the proof composes wake with a retry after
an arbitrary clock change and checks that it consumes success once.
The proof assumes that CPU 0 owns the slot and counter, the supplied
word and clock observations are correct, and no intervening write or
wake occurs during enrollment. The raw ABI entry, VM and timespec
adapters, and ordering between syscall dispatch, signal delivery,
exit and the robust-list walk remain outside the proof.

Run from the repository root with the [pinned Verus and Rust tools](../../docs/verification.md).

```sh
VERUS=/absolute/path/to/verus CARGO_BUILD_JOBS=2 python3 -B verification/futex-wake/verify.py
```

The runner checks all three task limits. At each limit it requires 245
deliberate source changes to violate the contracts. The 64-slot case
also rejects a selection scan that ignores slots 32–63. It runs the
hosted futex tests at each capacity. The default suite additionally
exercises enrollment and wake through the kernel, including timeout,
masked FIFO, retry and thread-exit wake. The hosted tests use the real
task array and check counter and time boundaries, cancellation and
completion precedence.
