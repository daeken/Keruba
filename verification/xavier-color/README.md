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

## Shared color curve on AArch64

If all three packed lanes use the same effective transfer curve, the
driver [converts 16 pixels at a time](../../kernel/linux/src/xavier/kms/neon.rs).
A lookup uses four 64-byte banks. The first lookup returns zero for
indices beyond its bank. The next three subtract 64 with byte wraparound
and keep the previous result on a miss. Exactly one bank supplies the
byte. Independent ramps use the original scalar path.

The [bank model](banks.rs) proves the lookup for every byte and any
256-byte table. It also proves that routing B, G, R and padding to the
output gives the expected red, green, blue and opaque alpha. It assumes
the table contents and bank order. It does not execute or verify the
assembly. [AArch64 tests](neon_tests.rs) run the actual instructions
on all 256 values in every lane, both in place and into a separate
guarded destination. The out-of-place test also checks every source
byte after conversion. Both paths must match the scalar routine on
full pages with identity and reordered ramps.

The driver checks the first eligible frame separately for the in-place
and PRIME paths. It replaces any differing page with the scalar result
before submission and selects scalar conversion for the rest of that
display's lifetime. The PRIME converter reads one mapped source page
at a time. The proof does not cover CPU mappings, assembly loads and
stores or GPU completion.

From the checkout root with the [pinned tools](../../docs/verification.md),
run `python3 -B verification/xavier-color/verify.py`. It uses
`--no-cheating` and checks 13 obligations for the scalar code and two
for the bank model. Twelve negative cases must fail verification. The
runner also executes seven portable tests and two more on AArch64.
