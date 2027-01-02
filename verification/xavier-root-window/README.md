# Xavier NVMe and eMMC root window

Run the suite with the pinned Verus and Rust toolchain on `PATH`. The
native tests use the cached Xavier networking dependencies in offline
mode. [Toolchain instructions](../../docs/verification.md)

```sh
VERUS=/absolute/path/to/verus python3 -B verification/xavier-root-window/verify.py
```

The guarded NVMe and eMMC roots share one window constructor and address
calculation. Rust and Verus expand that same source.
The build asserts that 4 KiB requests and 512-byte sectors agree with the
eight-sector stride. [Shared source](../../kernel/linux/src/xavier/root_window.rs)
· [Root driver](../../kernel/linux/src/xavier/root.rs)

- `Window::within` accepts exactly the aligned, nonempty layout with a
  complete guard page at each end and the inclusive GPT end below namespace
  capacity. An exact fit at that partition boundary succeeds.
- For an admitted window, `Window::tail` computes the first tail-guard
  sector. `Window::lba` accepts exactly the logical blocks below the data
  block count. A successful request starts at the exact block offset and
  its complete eight-sector interval fits before the tail guard.
- The composed proof uses the accepted window at both calls. Every sector
  of the request is after the head guard and before the tail guard, inside
  the supplied partition and namespace. Verus checks the machine arithmetic
  for overflow.

The runner requires eight altered variants to fail under `--no-cheating`.
Native tests exercise both disks, including the maximum logical block count
at the largest aligned exclusive end. They also check mixed boot arguments,
guard magic from the wrong disk, eMMC identification, the APP partition
and what happens when a sector write fails. [Proof](proof.rs)
· [Native tests](../../kernel/linux/src/xavier/root_tests.rs)

The proof assumes the supplied GPT bounds and namespace capacity represent
the disk. Guard contents, the persistence of the Linux extent, actual
transport lengths, PIO, DMA, and write durability require separate evidence.
