# First-fit mmap placement

Run the proof and hosted search tests with the pinned Verus and Rust tools
and cached networking dependencies. [Toolchain instructions](../../docs/verification.md)

```sh
VERUS=/absolute/path/to/verus python3 -B verification/mmap-placement/verify.py
```

The live [search](../../kernel/linux/src/vm/placement.rs) and the
[proof](proof.rs) use the same [executable steps](../../kernel/linux/src/vm/placement/step.rs).
The last possible start is computed once. If a page-aligned candidate can
fit, the exclusive probe end is `candidate + bytes` within the arena.
An occupied page in that probe excludes every aligned start from the
candidate through the occupied page inclusive, since all those requests
would still contain that page. The next candidate is exactly one page
beyond the conflict, strictly later and at most the old probe end.

The proof composes that exclusion with the starts already ruled out.
It shows that the first fully free probe is the lowest fitting start and
that exhausting the start bound leaves no fitting range. The cursor for
future searches advances only when the occupied page is its exact next
page. A too-small hole can be skipped for this request while remaining
visible to a smaller future request.

The proof assumes a fixed arena with page-aligned endpoints and a nonzero
page-aligned request. Each search sees a stable occupancy predicate, and
the iterator probes every page in the proposed range until it sees a hit.
The cached prefix must contain only occupied pages. A mapping change that
can free any prefix page must rewind the correct cursor to the earliest
affected address or earlier before the change. The caller initializes
fresh cursors on new address spaces and rewinds before mmap replacement
and munmap. These assumptions cover only first-fit fallback, so accepting
a usable explicit hint remains a separate decision.

The runner checks six altered implementations and runs the exhaustive
small-layout comparison, aligned upper-bound case, dense-prefix probe
count, and separate low and normal cursor tests. It runs separately from
the historical bootstrap verification schedule.
