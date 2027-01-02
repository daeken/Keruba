# GV11B copy queue cursor

The Xavier KMS driver prepares 128 packets and publishes one at a time.
[The cursor](../../kernel/xavier/gv11b/cursor.rs) supplies the slot release
value when building packets, advances the producer and tests completion.
The [Verus proof](proof.rs) uses the same executable bodies.

For a cursor starting at zero and a fixed odd seed, the next index stays
in range, including 127 to 0. The release differs from zero and from the
preceding completion. After a full turn the values repeat. This is why the
one-outstanding-job rule matters. The completion check requires matching
GET, PUT and release. The proof accepts partial progress in either order
and distinguishes an inconsistent observation.

This covers arithmetic and the decision on three supplied words. Coherent
DMA, correct hardware reporting, the ordering of reads and writes, and
retaining the allocation through shutdown are assumptions. The
[hardware replay](../../compat/results/xavier-20270101/gpu/stream/README.md)
checks the recorded positions, fences and images on the original build.

From the repository root with Verus available, run

```sh
python3 -B verification/gv11b-cursor/verify.py
```

The focused run verified 14 obligations, passed two native tests and
rejected seven mutations. The mutations change the initial cursor,
wraparound, slot releases and each of the three completion inputs.
