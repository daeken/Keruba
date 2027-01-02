# DRM sync-object handles

A Nouveau client can create and destroy sync objects while other objects still carry fence state. Deletion moves later entries in the table's vector. A lookup using a surviving handle must still reach its own fence, and a retired handle must stay absent as the vector grows again. The [sync-object table](../../kernel/linux/src/nouveau/syncobj.rs) supplies that lookup to the [Nouveau renderer](../../kernel/linux/src/nouveau.rs).

The verifier reads the production declarations, signatures and executable bodies and adds contracts and two loop invariants. The [proof](proof.rs.in) checks the following properties for a single serialized table.

- The empty table starts at handle 1. Successful insertion appends the supplied head with the next unused handle, advances the frontier by one and records the peak live count. Handles stay positive and strictly increasing. Exhaustion at the maximum frontier returns EOVERFLOW. A failed vector reservation returns ENOMEM. Both error paths preserve the logical table.
- Binary search returns the exact vector position of a present handle and ENOENT for an absent handle.
- Updating a head preserves the selected handle, every other object, the timeline records and the allocation counters.
- Deletion removes the requested object and clears precisely its timeline records. Surviving objects retain their heads and relative order. The frontier and peak remain unchanged. A missing handle returns ENOENT and leaves the table unchanged.
- After each verified insertion, head update or deletion, every previously absent handle below the old frontier remains absent. This gives non-reuse over any sequence of those operations.

The proof uses the pinned Verus standard library contracts for Rust vectors. It covers logical vector contents and successful or failed reservation. It assumes a live, serialized table and a valid input index for the internal head update. Ioctl decoding, allocator internals, cross-open ownership, job-mask propagation, generation checks for asynchronous completion and physical GPU completion remain outside this slice.

Run from the repository root with the [pinned toolchain](../../docs/verification.md).

```sh
python3 -B verification/drm-syncobj-handles/verify.py
```

The runner checks 17 Verus obligations with `--no-cheating`, requires ten altered implementations to fail their contracts, and runs the native sync-object table tests, including growth, unrelated removal and handle exhaustion.
