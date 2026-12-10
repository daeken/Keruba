// Capture-only lower-AArch64 synchronous entry fragment.
//
// Intended as the direct target of `VBAR_EL1 + 0x400` (lower AArch64
// synchronous). Nothing here installs a vector, restores state or returns: the
// fragment saves the interrupted context on the protected EL1 stack, hands the
// frame address to a private composition continuation and branches there
// once. `docs/m3-el0-sync-capture.md` is the normative text; the inventory row
// stays `specified_unverified`.
//
// Frame: 0x120 bytes, GPR `i` at `8*i` (x0..x30 -> 0x00..0xf0), then
// SP_EL0 0xf8, ELR_EL1 0x100, SPSR_EL1 0x108, ESR_EL1 0x110, FAR_EL1 0x118.
//
// Preconditions the caller must already hold (not checked here, and not
// established by this object): EL1h with a private, aligned, mapped and
// capacity-checked SP_EL1, and an exclusive one-PE exception path.

    .text
    .p2align 2
    .globl KerubaEl0SyncCapture
    .type KerubaEl0SyncCapture, %function
KerubaEl0SyncCapture:
    // The only SP write: one aligned 0x120-byte frame. No GPR is touched first.
    sub sp, sp, #0x120

    // All 31 general-purpose registers, before anything else is clobbered.
    stp x0, x1, [sp, #0x00]
    stp x2, x3, [sp, #0x10]
    stp x4, x5, [sp, #0x20]
    stp x6, x7, [sp, #0x30]
    stp x8, x9, [sp, #0x40]
    stp x10, x11, [sp, #0x50]
    stp x12, x13, [sp, #0x60]
    stp x14, x15, [sp, #0x70]
    stp x16, x17, [sp, #0x80]
    stp x18, x19, [sp, #0x90]
    stp x20, x21, [sp, #0xa0]
    stp x22, x23, [sp, #0xb0]
    stp x24, x25, [sp, #0xc0]
    stp x26, x27, [sp, #0xd0]
    stp x28, x29, [sp, #0xe0]
    str x30, [sp, #0xf0]

    // The five special registers. x0 is free to use only now that it is saved.
    mrs x0, sp_el0
    str x0, [sp, #0xf8]
    mrs x0, elr_el1
    str x0, [sp, #0x100]
    mrs x0, spsr_el1
    str x0, [sp, #0x108]
    mrs x0, esr_el1
    str x0, [sp, #0x110]
    mrs x0, far_el1
    str x0, [sp, #0x118]

    // Argument for the continuation: the frame address, and nothing else.
    mov x0, sp

    // Replace the live LR with the local park before the branch, so a broken
    // continuation that returns lands in the park instead of resuming the
    // interrupted lower-EL context at EL1.
    adrp x1, KerubaEl0SyncCapturePark
    add x1, x1, :lo12:KerubaEl0SyncCapturePark
    mov x30, x1

    // The one external edge: a tail branch to the private composition
    // continuation, left unresolved in this object.
    b KerubaEl0SyncContinuation
    .size KerubaEl0SyncCapture, .-KerubaEl0SyncCapture

    // Terminal park. Non-returning, local, unreachable by any other edge.
    .local KerubaEl0SyncCapturePark
    .type KerubaEl0SyncCapturePark, %function
KerubaEl0SyncCapturePark:
    b KerubaEl0SyncCapturePark
    .size KerubaEl0SyncCapturePark, .-KerubaEl0SyncCapturePark
