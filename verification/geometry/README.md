# Linux boot geometry proof

Run from the repository root with the [pinned tools](../../docs/verification.md)
installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/geometry/verify.py
```

The normal kernel and proof expand the same executable
[`geometry.rs`](../../kernel/linux/src/geometry.rs) declarations and function
bodies. The standalone runner checks the pinned verifier and runs it with
`--no-cheating`, then compiles the public
[`layout.rs`](../../kernel/linux/src/layout.rs) entry points as host tests.

The proof characterizes the exact accepted inputs and first error on
rejection. RAM geometry must match the fixed 512 MiB bank, and the image end
must lie in its page-aligned reservation. The FDT accepts eight-byte
alignment. The external initramfs starts on a page boundary. Checked
half-open byte ranges keep both inputs within the input region. Rounding those
ranges outward to pages preserves disjointness between the inputs and keeps
both outside the image and exact 64 MiB managed pool. The host tests cover the
RAM endpoint, wraparound, error order, a byte-disjoint but page-overlapping
pair, and 17,576 boundary combinations against the old rule.

The contracts start with parsed scalar boot inputs. They cover the two
geometry functions and the exact extents returned to the layout adapter.
The FDT parser, launch provenance, real RAM exclusions, mappings, and
consumption of the resulting plan belong to the separate boot boundary.
