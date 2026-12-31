# Arm immutable text snapshot descriptors

This suite checks the [linked encoder](../../kernel/linux/src/text_leaf.rs)
for 4,095 immutable text snapshot frames. Frame indices are local to the bank.
Each frame starts at `0x5f000000 + index * 4096` and ends at or before
`0x5ffff000`, the exclusive end of the bank.

The independent specification uses three strided intervals with literal
frame-zero words. An address-only word represents `Perm::None`. The read
and execute modes use the exact Arm user-leaf tags. Writes and indices out
of range are rejected before a descriptor is returned. The proof checks
the physical address field and that the spec decoder recovers a unique
index and permission from every emitted word. Every word accepted by the
spec decoder has an exact encoding. Only the encoder is part of the
runtime interface.

The claim covers the software encoding alone. Frame ownership, snapshot
population, hardware page-table updates and instruction-cache maintenance
require separate evidence.

Run from the repository root with the [pinned Verus and Rust
tools](../../docs/verification.md). The runner uses `--no-cheating`,
requires Verus to reject seven deliberately incorrect implementations,
and host-tests every in-range index in all four permission modes.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/text-leaf/verify.py
```
