# Ext4 cache tail rotation

The first phase of cache compaction gives each live extent a disjoint range inside the packed prefix of the RAM arena. When the target is nonempty and has live bytes after it, the kernel rotates the slice from the target start to the packed end by the target's capacity. The shared arithmetic leaves earlier extents in place, places the target at the packed end, and shifts each later extent back by the target's capacity.

The proof checks that the rotation condition is exact and that the position calculation is bounded for every live packed extent. It proves that every byte in an extent maps to its unique position under the left rotation, measured from the extent's returned start. Pairwise disjoint extents remain disjoint and stay inside the packed prefix. The proof takes the first-phase packing and the semantics of Rust slice rotation as assumptions.

Run from an internal checkout with the pinned Verus binary. The suite checks the linked arithmetic with `--no-cheating`, verifies that each faulty variant fails a contract, and runs host tests for both the rotation arithmetic and the cache paths.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-packing/verify.py
```
