# VirtIO block transfer ranges

Run the [pinned verifier](../../docs/verification.md) with Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/block-range/verify.py
```

The [driver](../../kernel/linux/src/virtio_block.rs) checks the **entire**
caller buffer before issuing a request. Verus and the kernel expand the
same [Rust functions](../../kernel/linux/src/virtio_block_range.rs).
Their contracts express the bounds using mathematical integers.

- `checked_capacity` combines the low and high words, accepting exactly
  nonzero counts and 512-byte sectors.
- `check_range` requires a multiple of 512 bytes and an end sector within
  capacity. A zero-length transfer can start at the exclusive end.
- `transfer_limit` selects 64 KiB for Server reads and writes and 4 KiB for
  both operations in the other profiles. `take_chunk` accepts a whole number
  of sectors from 512 bytes through that limit, within the remaining range.
  It returns the old sector and moves
  forward by the exact sector count, preserving the exclusive end.
  The proof checks that taking up to one bounce buffer from a consistent
  nonempty remainder preserves the cursor relation to the bytes left.

The runner checks 14 altered versions and runs seven native driver tests in
each of the disk and Server profiles. They include maximum and oversized
requests in both directions and exact writable completion lengths. The proof
scope is the transfer arithmetic. Values advertised by the device, driver
loop control, MMIO, descriptor submission, DMA, completion and durability
require separate evidence.
