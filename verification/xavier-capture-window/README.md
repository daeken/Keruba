# Xavier HD60 capture window

Run the linked Verus checks and the native Xavier storage suite with the
pinned toolchain. [Toolchain instructions](../../docs/verification.md)

```sh
VERUS=/absolute/path/to/verus python3 -B verification/xavier-capture-window/verify.py
```

The driver and proof expand the same slot and interval arithmetic. The
slot check accepts only indices 0 through 3 with a 1,382,400-byte 720p or
3,110,400-byte 1080p I420 frame. It gives the exact slot offset and frame
length in 64-bit words. The full slot is page-aligned and ends by the start
of the audio tail. The proof checks that reads from any pair of different
slots are disjoint for either combination of frame lengths.
[Shared source](../../kernel/xavier/hd60/window.rs) · [Proof](proof.rs)

The copy checks require the preceding poll, the current sample and the
post-copy sample to be in nondecreasing order. The elapsed time from the
preceding poll must be strictly less than 40,000,000 ns. Backward samples,
including a numerical wrap, and a sample at the exact limit are rejected.
The driver takes the new baseline before requesting another preview after
a late candidate. [Capture driver](../../kernel/linux/src/xavier/capture.rs)

The runner checks six altered variants and runs the native storage tests
with both frame sizes, malformed lengths and boundary indices, ticks at
the time limit, backward samples, and wrap. The proof concerns the configured
layout and the supplied timestamps. Device completion, DMA, cache
coherence and physical timing require separate evidence.
