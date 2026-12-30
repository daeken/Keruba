# Ext4 range-edit page windows

The shared arithmetic admits nonempty edits whose end fits the file limit and uses an empty interval for truncation alone. It computes the page base from a 32-bit logical page number and intersects the admitted edit with a 4 KiB page. An empty intersection produces no copy. Otherwise the returned source and destination ranges are directly usable for the slice copy. Both ranges are in bounds, have the same nonzero length, and each paired byte has the same absolute file offset.

The earlier of the old and new EOF is the boundary for keeping prior bytes. The proof checks that an initialized page preserves exactly the prefix below that boundary and that an uninitialized page preserves none. The caller clears the remaining bytes before overlaying the edit. The proof covers the window arithmetic and uses the caller's initialized-page decision.

Run from an internal checkout with the pinned Verus binary. The suite checks the proof with `--no-cheating`, requires faulty variants to violate the contracts, and runs host tests for the range arithmetic and the ext4 range-edit path.

```sh
CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0 VERUS=/path/to/pinned/verus \
  python3 verification/ext4-window/verify.py
```
