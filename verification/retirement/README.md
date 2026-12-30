# Per-frame retirement proof

Run from the repository root with the [pinned tools](../../docs/verification.md)
installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/retirement/verify.py
```

The runner checks the Verus release and commit and invokes `--no-cheating`.
It compiles host tests directly against
[`retirement.rs`](../../kernel/linux/src/retirement.rs). The proof expands the
same Rust declarations, initial record and function bodies with Verus
contracts. The production expansion requires no verifier dependency.

A record accepts exact publication of a reservation, then an exact cut and
withdrawal. Acknowledged withdrawal permits either physical scrub and release
or a new revision of the same lease, frame, address space and virtual
address. Reprotection cannot cross into or out of execute permission. Software
access requires the exact active effect, the exact space key, and the
appropriate permissions. A free record retains its frame identity and its
highest lease and revision. Reissuing the frame requires both values to
increase, even after reprotection near the integer limit.

The composed trace proves that old evidence cannot publish, authorize
access, cut, acknowledge or scrub a successor effect. It exercises withdrawal,
reprotection, a second acknowledgement, scrub and fresh reuse. The host tests
vary every effect field, exercise all permission pairs, and test issuance at
the counter ceiling.

These contracts apply to one software record and to callers that commit a
successful transition against the current ledger entry for that frame. The
memory service owns per-frame table selection, space generation and
authorization, CPU quiescence, page-table changes, withdrawal receipt
provenance, zeroing and allocator updates. Those obligations, and any device
DMA exclusion, require linked composition and platform evidence.
