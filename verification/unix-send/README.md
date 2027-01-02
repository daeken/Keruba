# Unix socket send admission

Run the linked proof and hosted queue tests with the pinned tools and
cached dependencies. [Toolchain instructions](../../docs/verification.md)

```sh
VERUS=/absolute/path/to/verus python3 -B verification/unix-send/verify.py
```

[Queue::send](../../kernel/linux/src/unix.rs) calls the
[same executable planner](../../kernel/linux/src/unix/send.rs) that the
[Verus proof](proof.rs) checks.

- A packet either fits whole or fails. An empty packet needs a record,
  and an empty stream send leaves the queue alone.
- A blocking stream request that could fit the configured limit retries
  until there is room for the entire request. Nonblocking streams and
  requests larger than that limit can use an available prefix. A reduced
  limit below the queued depth grants no space for more bytes.
- An accepted plan gives the exact byte count and in-bounds ring slices.
  Appending preserves the existing live interval even across wrap, and
  the machine arithmetic stays within its range.

The planner takes the receive limit and record availability from the
queue. The live path applies its plan only after admission succeeds. The
hosted tests check that a rejected send preserves the buffer, records
and queued rights, then check the retry after draining the peer. Scheduler
wakeups, credential merging and receive-side invariants are outside the
planner contract.
