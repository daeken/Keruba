# User byte-range and page-walk proof

Run the standalone check from the repository root with the
[pinned tools](../../docs/verification.md) installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/range/verify.py
```

The verifier expands the same planner and iterator bodies
[`Memory::check`](../../kernel/linux/src/memory.rs) uses from
[`range.rs`](../../kernel/linux/src/range.rs). The runner checks pinned
versions, invokes Verus with `--no-cheating`, and runs the arithmetic
and integrated memory host tests.

A zero-length input produces the empty plan for every address. A nonempty
input is accepted exactly when its mathematical exclusive end is at or
below 1 GiB. The planner checks the bound before adding, so overflowing
inputs are refused. The iterator starts at the aligned page containing the
first requested byte and returns exactly the aligned pages that intersect
the half-open range. Every successful step advances one page and decreases
the remaining distance to the limit. The composed proof derives the exact
step count and termination for every accepted nonempty range.

The linked loop still checks the selected space and CPU root, looks up
each yielded page, and checks its exact active authority before a copy.
The integrated host tests fetch real ledger entries through the software
backend and cover the final address at 1 GiB, an end exactly on a page
boundary, and an inaccessible middle page. The numeric proof supplies the
iterator contract. Hardware roots, page-table lookup, and the copy itself
remain separate linked obligations.
