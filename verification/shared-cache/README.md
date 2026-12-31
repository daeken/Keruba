# Arm shared file-cache geometry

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
The runner uses `--no-cheating`, requires nine semantic mutations to fail,
and host-tests the production layout with and without the optional bank.
The host cases enumerate every accepted page and exercise interval edges
and out-of-range indices. Set `CARGO_TARGET_DIR` to choose the scratch root.

```sh
VERUS=/absolute/path/to/verus python3 -B verification/shared-cache/verify.py
```
