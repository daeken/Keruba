# Linux memory service frame indices

Run this suite from the repository root with the Verus release and Rust toolchain in [the lock file](../toolchain.lock.json).

```sh
VERUS=/absolute/path/to/verus python3 verification/frame-ids/verify.py
```

The suite verifies the executable transitions in [`frame_ids.rs`](../../kernel/linux/src/frame_ids.rs) using the executable [retirement transitions](../../kernel/linux/src/retirement.rs) and their checked contracts under `--no-cheating`. Both production and Verus expand the same transition bodies. The static empty initializer and all mutating operations establish or preserve the invariant. The ordinary instantiation selects the production `u16` slot type. The bootstrap instantiation passes `--cfg keruba_x86 --cfg 'feature="bootstrap"'` to select the production `u32` type.

- Indices below the first-issue cursor are either exclusively leased or present exactly once in the recyclable stack. Indices at or past the cursor are untouched. Capacity is bounded by one more than the largest representable slot index. The verified bound is 65,536 for `u16` and 4,294,967,296 for `u32`. The kernel checks its actual frame count against the selected bound at compile time.
- Issue pops the last recycled frame when one is available and otherwise advances the unused cursor. It records the new lease at the selected index before returning it. Each successful issue consumes one available frame. Rejected identities leave the allocator unchanged.
- Only the exact withdrawn record can move to the clean stack. That transition accounts for one returned frame. Replays and wrong effects leave the available count unchanged.
- Publication, cut, acknowledgement and reprotection apply the corresponding retirement transition to the exact selected record. They succeed exactly when that transition accepts and preserve every other record and the stack.
- Available frames plus leased frames equal capacity. The proof derives spare stack room on retirement from the duplicate-free partition, so no allocation or retirement scans the stack.

A lease remains charged through cut and acknowledgement. In [`Memory::recycle`](../../kernel/linux/src/memory.rs), the single-owner backend first consumes the linear hardware withdrawal and completes exclusive scrub. The allocator then checks the captured effect before exposing its index. The proof takes completion of that hardware step and the kernel's exclusive ownership as caller obligations. It covers the software index, record and accounting transitions. QEMU smoke and host backend fault injection exercise the call order, including the A/B sequence, stale acknowledgements and scrub failure.

The runner checks that the verifier rejects storing the wrong frame in either width and truncating a bootstrap index to `u16` before storing it. The native bootstrap test retires and reissues frames 0 and 65,536 in LIFO order. The runner also checks exhaustion, replay, rejected serials, and reprotection without release and runs the linked memory service's host tests for both configurations.
