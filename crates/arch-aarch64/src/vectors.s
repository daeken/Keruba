/*
 * Keruba M2 entry vector table and planned-SVC probe.
 *
 * Only the current-EL synchronous and IRQ entries can return. Every entry
 * that may return saves x0-x30 on the current SP_EL1 before entering Rust,
 * and restores them before ERET. The lower-EL AArch64 synchronous entry
 * (offset 0x400) is terminal: it captures the protected frame and stops the
 * core through the existing fatal diagnostic instead of returning. No
 * FP/SIMD state exists for the soft-float target.
 *
 * The vector block is 16 architectural entries of 0x80 bytes and must be
 * 2 KiB aligned for VBAR_EL1. Rust verifies the runtime alignment and the
 * VBAR_EL1 readback before any source is enabled.
 */

    .section .text.vectors, "ax", %progbits
    .balign 2048
    .global __keruba_vectors
    .type   __keruba_vectors, %object
__keruba_vectors:

/* One vector entry: reserve a 256-byte frame, save the two registers we need
 * to repurpose to pass the vector kind, then join the shared full save.
 *
 * The architectural order is SP_EL0 first, then SP_ELx (ARM ARM "Exception
 * vector table"):
 *   0x000-0x180 current EL, SP_EL0,      sync/IRQ/FIQ/SError
 *   0x200-0x380 current EL, SP_ELx,      sync/IRQ/FIQ/SError
 *   0x400-0x580 lower EL, AArch64,       sync/IRQ/FIQ/SError
 *   0x600-0x780 lower EL, AArch32,       sync/IRQ/FIQ/SError
 * The kind passed to Rust is the semantic group index 0-15 above, and
 * `entry.rs::check_vector_layout` verifies every label sits at its offset.
 */
.macro ventry kind, name
    .balign 0x80
    .global __keruba_vector_\name
__keruba_vector_\name:
    sub     sp, sp, #256
    stp     x0, x1, [sp, #0]
    mov     x0, #\kind
    b       keruba_entry_common
.endm

    ventry  4, el0_sync
    ventry  5, el0_irq
    ventry  6, el0_fiq
    ventry  7, el0_serror
    ventry  0, spx_sync
    ventry  1, spx_irq
    ventry  2, spx_fiq
    ventry  3, spx_serror
/* Lower-EL AArch64 synchronous (`+0x400`) is the one slot that does not join
 * the shared save/call/restore stub. An exception from a lower EL must not
 * reuse the interrupted kernel LR or SP_EL0, and this route is terminal: the
 * slot holds one direct branch, with no veneer and no prior clobber, to a
 * capture body outside the 16-entry table. That body saves the protected
 * frame, passes the captured ESR/ELR/SPSR values to a private fatal handler
 * and never returns; it has no edge to `keruba_entry_common` or its `eret`.
 * The slot label and its 0x80 spacing are unchanged. */
    .balign 0x80
    .global __keruba_vector_lower_a64_sync
__keruba_vector_lower_a64_sync:
    b       __keruba_lower_a64_sync_capture
    ventry  9, lower_a64_irq
    ventry 10, lower_a64_fiq
    ventry 11, lower_a64_serror
    ventry 12, lower_a32_sync
    ventry 13, lower_a32_irq
    ventry 14, lower_a32_fiq
    ventry 15, lower_a32_serror

/* Lower-EL AArch64 synchronous capture, reached only by the direct branch in
 * the `+0x400` slot and placed deliberately outside the 2 KiB table. Hardware
 * has already selected SP_EL1 (a protected, mapped, 16-byte-aligned stack) and
 * masked DAIF; nothing here re-enables interrupts, and SP_EL0 is only read
 * into the frame, never used for allocation or addressing.
 *
 * Frame: 0x120 bytes at that aligned SP. All of x0..x30 are stored at 8*i
 * (x30 at 0xf0) before any of them is reused, then SP_EL0, ELR_EL1, SPSR_EL1,
 * ESR_EL1 and FAR_EL1 at 0xf8, 0x100, 0x108, 0x110 and 0x118. The frame never
 * escapes: no captured address is dereferenced, FAR_EL1 is diagnostic only,
 * and the original x29 is preserved here and cleared live before the call so
 * the terminal diagnostic starts a clean frame chain instead of inheriting
 * whatever the interrupted context had.
 *
 * The three scalar loads are the whole C-ABI handoff: x0 = ESR_EL1 (0x110),
 * x1 = ELR_EL1 (0x100), x2 = SPSR_EL1 (0x108). `bl` is the only call; the
 * original x30 is already saved, so the call's return address is not the
 * guest's LR. If the terminal handler ever returned, the self-branch at
 * `bl + 4` parks this core at this stack depth rather than falling into other
 * entry code. There is no path from here to the shared restore/`eret` stub,
 * no additional ERET and no lower-EL return. Note that this fragment does not
 * contain a faulting stack: 0x120 bytes of headroom are the caller's
 * precondition, not something proved here. */
    .balign 0x80
    .global __keruba_lower_a64_sync_capture
    .type   __keruba_lower_a64_sync_capture, %function
__keruba_lower_a64_sync_capture:
    sub     sp, sp, #0x120
    str     x0, [sp, #0x0]
    str     x1, [sp, #0x8]
    str     x2, [sp, #0x10]
    str     x3, [sp, #0x18]
    str     x4, [sp, #0x20]
    str     x5, [sp, #0x28]
    str     x6, [sp, #0x30]
    str     x7, [sp, #0x38]
    str     x8, [sp, #0x40]
    str     x9, [sp, #0x48]
    str     x10, [sp, #0x50]
    str     x11, [sp, #0x58]
    str     x12, [sp, #0x60]
    str     x13, [sp, #0x68]
    str     x14, [sp, #0x70]
    str     x15, [sp, #0x78]
    str     x16, [sp, #0x80]
    str     x17, [sp, #0x88]
    str     x18, [sp, #0x90]
    str     x19, [sp, #0x98]
    str     x20, [sp, #0xa0]
    str     x21, [sp, #0xa8]
    str     x22, [sp, #0xb0]
    str     x23, [sp, #0xb8]
    str     x24, [sp, #0xc0]
    str     x25, [sp, #0xc8]
    str     x26, [sp, #0xd0]
    str     x27, [sp, #0xd8]
    str     x28, [sp, #0xe0]
    str     x29, [sp, #0xe8]
    str     x30, [sp, #0xf0]
    mrs     x9, sp_el0
    str     x9, [sp, #0xf8]
    mrs     x9, elr_el1
    str     x9, [sp, #0x100]
    mrs     x9, spsr_el1
    str     x9, [sp, #0x108]
    mrs     x9, esr_el1
    str     x9, [sp, #0x110]
    mrs     x9, far_el1
    str     x9, [sp, #0x118]
    ldr     x0, [sp, #0x110]
    ldr     x1, [sp, #0x100]
    ldr     x2, [sp, #0x108]
    mov     x29, #0
    bl      keruba_lower_a64_sync_fatal
    b       .
    .size   __keruba_lower_a64_sync_capture, . - __keruba_lower_a64_sync_capture

/* Shared save/call/restore stub. On entry x0 holds the vector kind and
 * [sp, #0]/[sp, #8] hold the original x0/x1. */
keruba_entry_common:
    stp     x2, x3, [sp, #16]
    stp     x4, x5, [sp, #32]
    stp     x6, x7, [sp, #48]
    stp     x8, x9, [sp, #64]
    stp     x10, x11, [sp, #80]
    stp     x12, x13, [sp, #96]
    stp     x14, x15, [sp, #112]
    stp     x16, x17, [sp, #128]
    stp     x18, x19, [sp, #144]
    stp     x20, x21, [sp, #160]
    stp     x22, x23, [sp, #176]
    stp     x24, x25, [sp, #192]
    stp     x26, x27, [sp, #208]
    stp     x28, x29, [sp, #224]
    str     x30, [sp, #240]

    bl      keruba_entry_dispatch

    ldp     x2, x3, [sp, #16]
    ldp     x4, x5, [sp, #32]
    ldp     x6, x7, [sp, #48]
    ldp     x8, x9, [sp, #64]
    ldp     x10, x11, [sp, #80]
    ldp     x12, x13, [sp, #96]
    ldp     x14, x15, [sp, #112]
    ldp     x16, x17, [sp, #128]
    ldp     x18, x19, [sp, #144]
    ldp     x20, x21, [sp, #160]
    ldp     x22, x23, [sp, #176]
    ldp     x24, x25, [sp, #192]
    ldp     x26, x27, [sp, #208]
    ldp     x28, x29, [sp, #224]
    ldr     x30, [sp, #240]
    ldp     x0, x1, [sp, #0]
    add     sp, sp, #256
    isb
    eret

/* Planned-SVC probe.
 *
 * The caller expects the AAPCS64 callee-saved registers to survive. We use
 * x0-x28 as sentinels around SVC and compare every one after the handler
 * returns; x19-x28 and x29/x30 are saved/restored here because this function
 * is itself called from Rust. The exported site symbol is the `svc` itself;
 * its preferred return address (ELR_EL1) is the following instruction. */
    .section .text, "ax", %progbits
    .balign 4
    .global __keruba_entry_probe_svc
    .type   __keruba_entry_probe_svc, %function
__keruba_entry_probe_svc:
    sub     sp, sp, #96
    stp     x29, x30, [sp, #0]
    stp     x19, x20, [sp, #16]
    stp     x21, x22, [sp, #32]
    stp     x23, x24, [sp, #48]
    stp     x25, x26, [sp, #64]
    stp     x27, x28, [sp, #80]

.macro setreg reg, value
    mov     \reg, #\value
.endm
.macro checkreg reg, value
    cmp     \reg, #\value
    b.ne    .Lsvc_fail
.endm

    setreg x0, 0x100
    setreg x1, 0x101
    setreg x2, 0x102
    setreg x3, 0x103
    setreg x4, 0x104
    setreg x5, 0x105
    setreg x6, 0x106
    setreg x7, 0x107
    setreg x8, 0x108
    setreg x9, 0x109
    setreg x10, 0x10a
    setreg x11, 0x10b
    setreg x12, 0x10c
    setreg x13, 0x10d
    setreg x14, 0x10e
    setreg x15, 0x10f
    setreg x16, 0x110
    setreg x17, 0x111
    setreg x18, 0x112
    setreg x19, 0x113
    setreg x20, 0x114
    setreg x21, 0x115
    setreg x22, 0x116
    setreg x23, 0x117
    setreg x24, 0x118
    setreg x25, 0x119
    setreg x26, 0x11a
    setreg x27, 0x11b
    setreg x28, 0x11c

    .global __keruba_entry_probe_svc_site
__keruba_entry_probe_svc_site:
    svc     #0

    checkreg x0, 0x100
    checkreg x1, 0x101
    checkreg x2, 0x102
    checkreg x3, 0x103
    checkreg x4, 0x104
    checkreg x5, 0x105
    checkreg x6, 0x106
    checkreg x7, 0x107
    checkreg x8, 0x108
    checkreg x9, 0x109
    checkreg x10, 0x10a
    checkreg x11, 0x10b
    checkreg x12, 0x10c
    checkreg x13, 0x10d
    checkreg x14, 0x10e
    checkreg x15, 0x10f
    checkreg x16, 0x110
    checkreg x17, 0x111
    checkreg x18, 0x112
    checkreg x19, 0x113
    checkreg x20, 0x114
    checkreg x21, 0x115
    checkreg x22, 0x116
    checkreg x23, 0x117
    checkreg x24, 0x118
    checkreg x25, 0x119
    checkreg x26, 0x11a
    checkreg x27, 0x11b
    checkreg x28, 0x11c

    mov     x0, #0
    b       .Lsvc_done
.Lsvc_fail:
    mov     x0, #1
.Lsvc_done:
    ldp     x19, x20, [sp, #16]
    ldp     x21, x22, [sp, #32]
    ldp     x23, x24, [sp, #48]
    ldp     x25, x26, [sp, #64]
    ldp     x27, x28, [sp, #80]
    ldp     x29, x30, [sp, #0]
    add     sp, sp, #96
    ret
    .size   __keruba_entry_probe_svc, . - __keruba_entry_probe_svc
