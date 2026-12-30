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
- `take_chunk` accepts a whole number of sectors from 512 through 4096
  bytes within the remaining range. It returns the old sector and moves
  forward by the exact sector count, preserving the exclusive end.
  The proof checks that taking up to one bounce buffer from a consistent
  nonempty remainder preserves the cursor relation to the bytes left.

The runner checks eleven altered versions and exercises six native driver
tests. The proof does not cover the device's advertised values, loop
control, MMIO, descriptor submission, DMA, completion or durability.
