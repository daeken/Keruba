/*
 * The two leaf operations the provider performs on the live scratch leaf
 * (`docs/m2b-platform.md` section 3). Each is a single function with no Rust
 * inlining around it, so the reviewed instruction sequence is the compiled
 * sequence the static check inspects.
 *
 * Publish
 * -------
 * `str x1, [x0]` is one naturally aligned 64-bit store: x0 is the leaf entry
 * address (the base of the 4 KiB-aligned scratch page table, index 0) and x1 is
 * the complete descriptor. Descriptor publication and walk visibility are
 * ordered by `DSB ISHST; ISB` before the caller reports success or touches the
 * window. Nothing here reads back, checks or retries: completion is the barrier
 * sequence, and the caller's readback of the descriptor is a separate check, not
 * a substitute for it.
 *
 * Withdraw
 * --------
 * `DSB ISH` completes prior scratch accesses (this image has none in flight at
 * a withdrawal point, but the sequence is the contract's), the invalid
 * descriptor is published with the same single aligned 64-bit store, and
 * `DSB ISHST; TLBI VMALLE1; DSB ISH; ISB` orders descriptor publication, the
 * broad local invalidate and the context synchronization on the sole PE before
 * any subsequent use. The previous valid descriptor is never overwritten with a
 * different valid descriptor; the invalidation completion is the break before
 * the next make.
 *
 * The pool's own bytes are never touched by these functions: they write only the
 * leaf entry, which is a page-table word in the tables arena.
 */

    .section .text, "ax", %progbits

    .balign 4
    .global __m2bf_publish_leaf
    .type   __m2bf_publish_leaf, %function
__m2bf_publish_leaf:
    str     x1, [x0]
    dsb     ishst
    isb
    ret
    .size   __m2bf_publish_leaf, . - __m2bf_publish_leaf

    .balign 4
    .global __m2bf_withdraw_leaf
    .type   __m2bf_withdraw_leaf, %function
__m2bf_withdraw_leaf:
    dsb     ish
    str     xzr, [x0]
    dsb     ishst
    tlbi    vmalle1
    dsb     ish
    isb
    ret
    .size   __m2bf_withdraw_leaf, . - __m2bf_withdraw_leaf
