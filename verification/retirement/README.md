# Frame retirement and user page descriptors

Run from the repository root with the [pinned tools](../../docs/verification.md)
installed and Rust on `PATH`.

```sh
VERUS=/absolute/path/to/verus python3 verification/retirement/verify.py
```

The runner checks the Verus release and commit and invokes `--no-cheating`.
It compiles host tests directly against
[`retirement.rs`](../../kernel/linux/src/retirement.rs) and
[`user_leaf.rs`](../../kernel/linux/src/user_leaf.rs). The proof expands the
same Rust declarations, initial record and function bodies with Verus
contracts. The production expansion requires no verifier dependency.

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

The Arm `--large-root` wrapper also maps 16,384 frames starting at
`0x4a000000` by translating the second bank into the first bank's
encoding domain. Exhaustive host tests cover this wrapper for valid
frames and permissions. Its address translation and the boot-time
exclusion of that bank from the input map remain outside this proof.

The [reference specification](leaf.rs) tests membership in these four
sets by distance from the first word. The implementation removes the
fourteen frame-index bits and checks all remaining bits. Only zero
represents a vacant slot. An address-only word records a hidden frame
for `PROT_NONE`. Any other word outside the four sets is an error.

Verus checks total classification of a 64-bit input, exact encoding,
round trips and uniqueness. A composed check relates comparison with the
encoded word and the software access decision to the decoded frame,
permission and current record. Its inputs are the supplied record and
word. The selection of the actual slot, table reads and stores, hardware
interpretation of the bits, barriers and TLBI remain open.

The host tests enumerate all 65,536 frame and permission combinations and
check explicit out-of-pool and reserved-bit examples. The runner also
requires the solver to reject six changes to frame bounds, permission
bits, stride, vacancy, readback and handling of unknown words.
