# JBD2 publication barriers

The synchronous writer and Verus execute the same publication tail. With the ordered data, descriptors, payloads, zero commit slot, and zero terminator already submitted, it flushes those writes before advertising the log. The active header write includes its own flush. Only then can the commit marker be submitted. Its flush must succeed before any journaled home block can be written, and a second flush must succeed before the header can be cleared. The empty header write also includes its own flush.

The proof checks the barrier prerequisites at each attempted step and the returned result at every failure position. A failed step stops the sequence. It may still have written data, and the model credits new durability only after a successful flush. The result is conditional on a serialized transaction beginning with an admitted empty log, whole-block writes, and a device whose successful flush makes earlier writes durable. Writes may persist before a flush. Ordered-mode file data can reach its home blocks before commit. The proof covers the shared orchestration, using the concrete header write-and-flush and the submitted record contents as assumptions. It does not establish recovery validity, torn-write behavior, hardware durability, or atomicity for all file data.

Native tests record reads, writes, and flushes from the concrete publisher. They check failure at every device operation of a single-redo publication, including header helper operations, and exercise ordered-mode writes before the journaled-home barriers. Six faulty variants must fail the shared code's Verus contracts.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 \
  VERUS=/path/to/pinned/verus python3 verification/journal-order/verify.py
```
