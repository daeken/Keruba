# From one XRGB pixel to one display word

On the Xavier KMS image, a program submits pixels as little-endian
XRGB8888. The inherited screen uses the opposite red and blue byte
order and has its own transfer curve. The driver also accepts three
16-bit color ramps. [The display path](../../kernel/linux/src/xavier/kms.rs)
combines the two transformations in three tables once per frame.

For a single channel the reference operation looks up the incoming
8-bit value in its 16-bit ramp, keeps the high byte, and looks that
byte up in the 256-entry display table. Red goes into the least
significant byte of the output, followed by green and blue. Alpha
is always 255.

The [production arithmetic](../../kernel/linux/src/drm/rgb_math.rs)
and [Verus proof](proof.rs) share the two helper bodies. Verus proves
the individual table entry calculation for all 65,536 ramp values and
each channel. For any 32-bit pixel and tables populated by this rule,
it proves that the assembled word has exactly the four reference bytes.
The input’s unused byte has no effect. The specification uses base-256
digits, independent of the implementation’s shifts and masks.

The proof does not cover the loops that populate tables and walk
pages, the standard Rust little-endian conversions, or the physical
transfer curve. [Rust tests](../../kernel/linux/src/drm/rgb.rs)
compare the fused conversion with a two-pass reference, including
unaligned slices, partial tails and aligned upload pages.

From the checkout root with the [pinned tools](../../docs/verification.md),
run `python3 -B verification/xavier-color/verify.py`. It uses
`--no-cheating` and checks 13 Verus obligations, six altered
implementations that must fail verification, and six native tests.
