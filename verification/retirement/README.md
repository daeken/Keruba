# Frame retirement and user page descriptors

Run from the repository root with the [pinned tools](../../docs/verification.md)
installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/retirement/verify.py
```

The runner checks the Verus release and commit and invokes `--no-cheating`.
It compiles host tests against
[`retirement.rs`](../../kernel/linux/src/retirement.rs) and
the private codecs in [`user_leaf.rs`](../../kernel/linux/src/user_leaf.rs)
and [`server_leaf.rs`](../../kernel/linux/src/server_leaf.rs). The proof
expands the same Rust declarations, initial record and function bodies
with Verus contracts. The production expansion requires no verifier
dependency.

A record accepts exact publication of a reservation, then an exact cut and
withdrawal. Acknowledged withdrawal permits either physical scrub and release
or a new revision of the same lease, frame, address space and virtual
address. The lease records whether the frame holds code or data. Code may
lose and regain execute permission, even across a period with no access.
It cannot become writable. Data cannot become executable. Software
access requires the exact active effect, the exact space key, and the
appropriate permissions. A free record retains its frame identity and its
highest lease and revision. Reissuing the frame requires both values to
increase, even after reprotection near the integer limit.

The composed trace proves that old evidence cannot publish, authorize
access, cut, acknowledge or scrub a successor effect. It exercises withdrawal,
reprotection, a second acknowledgement, scrub and fresh reuse. The host tests
vary every effect field, exercise all permission pairs, and test issuance at
the counter ceiling. Four private edits exercise the code and data checks,
including an attempt to change the class of a binding.

These contracts apply to one software record and to callers that commit a
successful transition against the current ledger entry for that frame. The
memory service owns per-frame table selection, space generation and
authorization, CPU quiescence, page-table changes, withdrawal receipt
provenance, zeroing and allocator updates. Those obligations, and any device
DMA exclusion, require linked composition and platform evidence.

## User page descriptors

The [platform](../../kernel/linux/src/platform.rs) stores one 64-bit L3
word per user page. The original pool has 16,384 frames starting at
`0x44000000`. Compile-time checks tie the pool, 4 KiB stride and capacity
to the descriptor implementation. Each mode has a distinct frame-zero
word. For every mode the next frame adds 4096.

| Software permission | Frame-zero word |
| --- | --- |
| None | `0x0000000044000000` |
| Read | `0x0060000044000fc3` |
| Write | `0x0060000044000f43` |
| Execute | `0x0020000044000fc3` |

The Arm `--large-root` codec also maps 16,384 frames starting at
`0x4a000000`. The `server-root` codec adds two more banks of 16,384
frames each in the range `0x55c00000..0x5dc00000`. Compile-time
assertions match the proved bounds to the layout. Each additional bank
translates its addresses into the original encoding domain for the complete
tag check.

The [reference specification](leaf.rs) tests membership in each bank's
four sets by distance from its frame-zero word. The primary decoder
removes the fourteen frame-index bits and checks all remaining bits.
Only zero represents a vacant slot. An address-only word records a
hidden frame for `PROT_NONE`. Other words outside the admitted sets
produce an error.

Verus checks the exact physical address, encoding and total 64-bit
classification for each profile. Each admissible frame and permission
round-trips, and each accepted occupied word has a unique encoding.
For each profile, a composed check relates exact word comparison and the
software access decision to the decoded frame, permission and supplied
current record. We prove the descriptor equivalence before combining it
with the ledger decision. This keeps the Server check within the default
solver resource limit with both the Linux and macOS releases of Verus.
The scope is the private descriptor codec. Frame-bank
admission, shared mappings, table selection, hardware interpretation,
barriers and TLBI require separate evidence.

The default host tests exercise all 65,536 frame and permission pairs.
The large-root host test uses the actual linked layout and exercises
131,072 pairs across two banks, and the Server test exercises 262,144 pairs
across four banks. The runner checks six deliberate errors for each of the
primary, supplemental and Server codecs. They exercise frame and bank bounds,
permission choice, address extraction, translation and frame index.
