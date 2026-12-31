# JBD2 publication barriers

The synchronous writer and Verus execute the same publication tail. With the ordered data, descriptors, payloads, zero commit slot, and zero terminator already submitted, it flushes those writes before advertising the log. The active header write includes its own flush. Only then can the commit marker be submitted. Its flush must succeed before any journaled home block can be written, and a second flush must succeed before the header can be cleared. The empty header write also includes its own flush.

The proof checks the barrier prerequisites at each attempted step and the returned result at every failure position. A failed step stops the sequence. It may still have written data, and the model credits new durability only after a successful flush. The result is conditional on a serialized transaction beginning with an admitted empty log, whole-block writes, and a device whose successful flush makes earlier writes durable. Writes may persist before a flush. Ordered-mode file data can reach its home blocks before commit. The proof covers the shared orchestration, using the concrete header write-and-flush and the submitted record contents as assumptions. It does not establish recovery validity, torn-write behavior, hardware durability, or atomicity for all file data.

## Interrupting a publication

The proof checks a possible power loss at **every attempted action**.
The device may have persisted any submitted whole block, including one
from an operation that reports an error. It must retain everything
covered by a successful flush. We allow stale bytes in the commit slot
until the first flush. We also allow an early commit marker and a mix
of old and new home blocks during checkpoint.

Pick any one journaled home block. In the model, recovery reads its
redo payload if the header is active and the commit marker is present.
Otherwise it reads the home block. Verus shows that an active header
always has complete records and that this rule gives the new value
exactly when the marker for this transaction persisted. That condition
is the same for every journaled home block, independent of its checkpoint
progress. Witnesses include a marker that has yet to be flushed, both
states of a home block during checkpoint and an early empty header.

This is a result about one transaction and an abstract replay rule.
The [replay proof](../journal-replay/README.md) checks descriptor and
revoke selection separately. Bridging validation of actual disk records,
the I/O adapters and recovery to this model remains open.

## Reproduce the check

Native tests record reads, writes, and flushes from the concrete publisher.
They check failure at every device operation of a single-redo publication,
including header helper operations, and exercise ordered-mode writes
before the journaled-home barriers. The proof runner requires six changes
to the shared sequence and seven changes to the crash model or replay rule
to fail their contracts.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 \
  VERUS=/path/to/pinned/verus python3 verification/journal-order/verify.py
```
