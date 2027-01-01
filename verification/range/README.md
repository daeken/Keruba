# User byte-range and page-walk proof

Run the standalone check from the repository root with the
[pinned tools](../../docs/verification.md) installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/range/verify.py
```

The verifier expands the same planner and iterator bodies
[`Memory::check`](../../kernel/linux/src/memory.rs) uses from
[`range.rs`](../../kernel/linux/src/range.rs). The runner checks pinned
versions and invokes Verus with `--no-cheating` for the default layout
and with `--cfg 'feature="bootstrap"'` for the shared
bootstrap layout. It runs standalone arithmetic tests for both layouts
and linked memory tests for the default layout.

A zero-length input produces the empty plan for every address. The
default layout accepts a nonempty request wholly inside `[0, 1 GiB)`.
The bootstrap layout also accepts requests wholly inside
`[4 GiB, 8 GiB)`. A request that intersects the supervisor gap
`[1 GiB, 4 GiB)` is refused. The planner checks the upper bound before
adding, so overflowing inputs are refused. The iterator starts at the
aligned page containing the first requested byte and returns exactly
the aligned user pages intersecting the half-open range. Every successful
step advances one page and decreases the remaining distance to the
limit. The composed proof derives the exact step count and termination
for every accepted nonempty range.

The [space suite](../space/README.md#user-copies) reuses the
[iterator contract](contract.rs) to check the linked permission loop,
including slot and frame selection and the access required for each page.
The standalone tests cover both edges of the supervisor gap, whole
segments, overflow, and the last user byte. The linked host tests fetch
ledger entries through the software backend and cover the default upper
bound, an end on a page boundary, and an inaccessible middle page. The
hardware root, page-table lookup and the copy itself remain separate
obligations.

## Dynamic RAM image

`VERUS=/absolute/path/to/verus python3 -B verification/range/runtime.py`
runs the same range and [copy](../space/) proofs under `--cfg keruba_runtime`.
The low segment remains below 1 GiB. The mmap segment extends from 4 GiB
up to 68 GiB, so accesses crossing the supervisor gap must still fail.
The separate runner checks both ends of that gap with three negative
controls and three native tests, including a walk of both entire segments.
It does not establish correct firmware reservations, physical frame
selection, page-table edits, TLB behavior or the heap implementation.
