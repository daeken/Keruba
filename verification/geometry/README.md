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
[`layout.rs`](../../kernel/linux/src/layout.rs) entry points as host tests in
the base, disk, large-root and Server profiles, with warnings denied.
It also requires a failed Verus contract on each of 13 altered
implementations. These include ignoring the low bank, reserving it in
every profile, rejecting an exact fit and changing the first error.

The proof characterizes the exact accepted inputs and first error on
rejection. RAM geometry must match the fixed 512 MiB bank, and the image end
must lie in its page-aligned reservation. For a small image the final
2 MiB before the private pool is reserved for 512 shared pages. A
compile-time assertion connects this bound to the
[anonymous page layout](../shared-cache/README.md). A large image can
occupy the full reservation. An invalid RAM bank takes precedence over
an excessive image size in both cases.

The DTB accepts eight-byte alignment
and its occupied pages must fit beyond the exact 64 MiB managed pool and within
RAM. Initramfs admission also requires a page-aligned archive start and checks
that the archive's occupied pages fit in the same input region and are disjoint
from the DTB pages. Disk-root admission checks the shared RAM, image and DTB
geometry and returns an empty archive range with the same fixed pool. The
host tests cover boundary arithmetic, shared rejection order, byte-disjoint
inputs that overlap a page, 17,576 comparisons with the original initramfs
rule, and disk-root acceptance with the feature enabled.

The contracts start with parsed scalar boot inputs and the presence or absence
of an archive. They cover the two geometry functions and the exact extents
returned to the layout adapter. The Server host tests also check a DTB adjacent to the final RAM page.
The text store occupies the preceding page, so a DTB there is rejected.
The FDT parser, low-bank and disk-root profile selection,
launch provenance, real RAM exclusions, mappings, and consumption of the
resulting plan belong to the separate boot boundary.
