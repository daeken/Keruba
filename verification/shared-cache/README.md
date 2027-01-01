# Geometry of shared anonymous and file-backed pages

## Initramfs and ordinary disk kernels

The [anonymous page helper](../../kernel/linux/src/anonymous_geometry.rs)
selects 512 pages in the half-open range `0x43e00000..0x44000000`.
The range is one 2 MiB block. The Verus contract admits exactly those
indices, proves every page is 4 KiB aligned and shows that increasing
indices select disjoint pages. Both the kernel and the proof expand
the same executable body.

Given an image ending at or before the first byte, a private bank
starting at or above the exclusive end and later loader inputs, no
selected byte overlaps any of them. Subtracting the x86 supervisor
offset of 1 GiB gives `0x03e00000..0x04000000`. That arithmetic does
not prove a particular virtual address maps to that physical address.

The [layout](../../kernel/linux/src/layout.rs) checks the constant
endpoints at compile time. The [Arm](../../kernel/linux/src/platform.rs)
and [x86-64](../../kernel/linux/src/x86/platform.rs) platform code checks
the linked image bound before installing the mapping. Linking, page
table updates, scrubbing and lifetime are separate obligations.
[Process-shared musl tests](../../compat/shared-anon/README.md) exercise
the resulting mappings on both architectures.

## Large and Server kernels

The [kernel helpers](../../kernel/linux/src/shared_cache_geometry.rs) select
the physical start of a 4 KiB cache page and check whether loader inputs
occupy the optional bank. The [boot layout](../../kernel/linux/src/layout.rs)
ties the helper's page size and endpoints to the corresponding ranges with
compile-time assertions.

The first 4,096 indices address `0x4e000000..0x4f000000`, with an exclusive
end. With the extra bank included, the next 7,680 indices address
`0x48200000..0x4a000000`. The verified address helper returns the exact
start for every supported index and rejects all others. Each returned
page is aligned and fits entirely inside its bank. Distinct indices
select disjoint pages, including when they select different banks.

The boot predicate reports the extra bank available exactly when neither
the DTB nor the supplied initrd shares a byte with it. An empty interval
occupies no bytes and touching endpoints are allowed. If the predicate
reports availability, no byte of any selected optional page lies in
either supplied interval. The executable checks use byte endpoints and
leave input parsing and validation to the existing boot code.

The proof scope is the address and interval arithmetic. Runtime fallback
enforcement on Server, physical ownership, page-table permissions, and
TLB behavior require separate evidence.

Run from the repository root with the [pinned toolchain](../../docs/verification.md).
The runner uses `--no-cheating` and requires 15 semantic changes to
break a contract, six in the low window and nine in the file cache.
It host-tests the production layout on initramfs, disk, large and Server.
The host cases enumerate every accepted page and exercise interval edges
and out-of-range indices. Set `CARGO_TARGET_DIR` to choose the scratch root.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/shared-cache/verify.py
```
