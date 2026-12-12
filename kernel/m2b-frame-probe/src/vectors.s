/*
 * Keruba M2b frame-pool probe: fault vectors and the fixed MMU-enable sequence.
 *
 * Vector table
 * -----------
 * 16 architectural entries of 0x80 bytes, 2 KiB aligned for VBAR_EL1. The
 * architectural order is current-EL SP_EL0 slots first (0x000-0x180), then
 * current-EL SP_ELx (0x200-0x380), then lower-EL AArch64 (0x400-0x580), then
 * lower-EL AArch32 (0x600-0x780). `image.rs::check_vector_layout` verifies every
 * exported slot label against its offset before VBAR_EL1 is written.
 *
 * Fifteen slots are terminal. This block describes the `image` bin, which never
 * enters a lower EL, so every lower-EL and current-EL-SP0 slot, and the IRQ,
 * FIQ and SError slots, are a fail-stop that prints the banner and powers off.
 * That is deliberate -- `docs/m2b-platform.md` section 3 allows no IRQ into the
 * managed core and no recovery path for an unexpected fault. The `vector-gate`
 * bin compiles this same source and enters the slot its row arms, one per
 * build: `+0x080`, `+0x100`, `+0x280`, `+0x300`, `+0x400`, `+0x480`, `+0x500`,
 * `+0x600`, `+0x680` and `+0x700` today (`docs/m2b-frame-pool.md` section 11).
 * Every other terminal slot is the same terminal path in that image too, and
 * the panic image adds `+0x000`.
 *
 * The one exception is the current-EL SP_ELx synchronous slot at +0x200. It
 * branches to `__m2bf_spx_sync_handler`, which captures the interrupted
 * context, records the five special registers in the pinned
 * `__m2bf_exception_record`, and resumes at ELR_EL1 + 4 only when the syndrome
 * is exactly the one deliberate fault of `docs/m2b-frame-pool.md` section 7
 * step 7 (a read from the withdrawn window VA, at the pinned
 * `__m2bf_probe_read` instruction). Every other exception taken on this entry
 * from the interrupted context is still a fail-stop: the handler branches to
 * `m2bf_unexpected` after the capture. A fault raised by the handler's own
 * frame subtraction or capture stores is outside that claim: it re-enters this
 * vector with nowhere left to save a frame, so it never reaches the banner
 * unless the nested frame happens to be writable. Nothing here is a general
 * exception dispatcher.
 *
 * MMU-enable sequence
 * -------------------
 * `__m2bf_enable_mmu` is the same reviewed sequence as the M3 EL0 probe's
 * `__m3_enable_mmu` (same tables shape, same MAIR/TCR values, same masks): an
 * ordered `DSB SY; TLBI VMALLE1; DSB SY; ISB` before the register writes and
 * after SCTLR_EL1.M is set, the two SCTLR_EL1 reads, and a refusal to run when M
 * is already set. The instruction after the SCTLR_EL1 write is fetched through
 * the new tables, which is why the identity map must already describe this text
 * page.
 *
 * No FP/SIMD state is touched anywhere: the pinned target is soft-float.
 */

    .section .m2bf.vectors, "ax", %progbits
    .balign 2048
    .global __m2bf_vectors
    .type   __m2bf_vectors, %object
__m2bf_vectors:

.macro m2bf_ventry kind, name
    .balign 0x80
    .global __m2bf_vector_\name
__m2bf_vector_\name:
    mov     x0, #\kind
    b       m2bf_unexpected
.endm

/* Current EL with SP_EL0. Unused by the `image` bin, which runs EL1h: the panic
 * image enters `sp0_sync` through it, and the vector-gate bin's `sp0_irq` and
 * `sp0_fiq` rows select SP_EL0. */
    m2bf_ventry  0, sp0_sync
    m2bf_ventry  1, sp0_irq
    m2bf_ventry  2, sp0_fiq
    m2bf_ventry  3, sp0_serror

/* Current EL with SP_ELx. The synchronous slot is the one recoverable route
 * in this image and branches to the handler below; the other three stay
 * terminal. */
    .balign 0x80
    .global __m2bf_vector_spx_sync
__m2bf_vector_spx_sync:
    b       __m2bf_spx_sync_handler

    m2bf_ventry  5, spx_irq
    m2bf_ventry  6, spx_fiq
    m2bf_ventry  7, spx_serror

/* Lower EL, AArch64. Never entered by the `image` bin; the vector-gate bin's
 * three lower-EL rows enter `lower_a64_sync`, `lower_a64_irq` and
 * `lower_a64_fiq`. */
    m2bf_ventry  8, lower_a64_sync
    m2bf_ventry  9, lower_a64_irq
    m2bf_ventry 10, lower_a64_fiq
    m2bf_ventry 11, lower_a64_serror

/* Lower EL, AArch32. Never entered by the `image` bin; the vector-gate bin's
 * three lower-EL AArch32 rows enter `lower_a32_sync`, `lower_a32_irq` and
 * `lower_a32_fiq`. The SError slot is entered by no bin. */
    m2bf_ventry 12, lower_a32_sync
    m2bf_ventry 13, lower_a32_irq
    m2bf_ventry 14, lower_a32_fiq
    m2bf_ventry 15, lower_a32_serror

/*
 * The pinned exception record.
 *
 * One 0x120-byte object with the same layout as the capture frame in
 * `crates/el0-sync-capture/src/capture.S`: GPR slots at 0x00..0xf0, then
 * SP_EL0 0xf8, ELR_EL1 0x100, SPSR_EL1 0x108, ESR_EL1 0x110, FAR_EL1 0x118.
 * The handler copies the five special registers into it after the GPRs are on
 * the stack; the scenario reads them back after the eret. The linker script
 * places the section at the fixed address 0x4009_3000 and asserts its size, so
 * the handler's `adrp`/`add` target is a pinned constant, not a placement the
 * source cannot see.
 */
    .section .m2bf.record, "aw", %nobits
    .balign 16
    .global __m2bf_exception_record
    .type   __m2bf_exception_record, %object
__m2bf_exception_record:
    .space  0x120
    .size   __m2bf_exception_record, . - __m2bf_exception_record

/*
 * The one instruction the recoverable phase is allowed to fault on.
 *
 * `extern "C" fn __m2bf_probe_read(va: u64) -> u64` loads one aligned 64-bit
 * word from `va`. It is called once, with the withdrawn window VA, after the
 * scenario clears the record. The translation fault leaves ELR_EL1 at this
 * label, so the handler's exact-syndrome and exact-ELR gate admits nothing
 * else, and ELR_EL1 + 4 is the `ret` that returns to the caller.
 */
    .section .text, "ax", %progbits
    .balign 4
    .global __m2bf_probe_read
    .type   __m2bf_probe_read, %function
__m2bf_probe_read:
    ldr     x0, [x0]
    ret
    .size   __m2bf_probe_read, . - __m2bf_probe_read

/*
 * The recoverable current-EL SP_ELx synchronous entry.
 *
 * The capture sequence through the five `mrs`/`str` pairs is the exact shape of
 * `crates/el0-sync-capture/src/capture.S`: one 0x120-byte frame below the entry
 * SP, every GPR saved before any of them is reused, then SP_EL0, ELR_EL1,
 * SPSR_EL1, ESR_EL1 and FAR_EL1 at the documented slots. Only after that does
 * it copy the specials into the pinned record, gate on the exact syndrome, and
 * restore the interrupted GPRs before eret.
 *
 * The gate admits exactly three equalities: ESR_EL1 = 0x9600_0007 (current-EL
 * data abort, IL=1 for the 32-bit instruction, translation fault level 3, read),
 * FAR_EL1 = 0x5000_0000 (the
 * managed window), and ELR_EL1 = `__m2bf_probe_read`. A synchronous exception
 * that does not match all three is a fail-stop through `m2bf_unexpected`, so
 * the recoverable route cannot swallow an unrelated fault.
 *
 * The frame is not a task context: this handler does not dispatch, schedule or
 * authenticate anything. It resumes the one instruction it is configured for
 * and nothing else.
 */
    .balign 4
    .global __m2bf_spx_sync_handler
    .type   __m2bf_spx_sync_handler, %function
__m2bf_spx_sync_handler:
    /* The only SP write: one aligned 0x120-byte frame. */
    sub     sp, sp, #0x120

    /* All 31 GPRs, before any of them is reused. */
    stp     x0, x1, [sp, #0x00]
    stp     x2, x3, [sp, #0x10]
    stp     x4, x5, [sp, #0x20]
    stp     x6, x7, [sp, #0x30]
    stp     x8, x9, [sp, #0x40]
    stp     x10, x11, [sp, #0x50]
    stp     x12, x13, [sp, #0x60]
    stp     x14, x15, [sp, #0x70]
    stp     x16, x17, [sp, #0x80]
    stp     x18, x19, [sp, #0x90]
    stp     x20, x21, [sp, #0xa0]
    stp     x22, x23, [sp, #0xb0]
    stp     x24, x25, [sp, #0xc0]
    stp     x26, x27, [sp, #0xd0]
    stp     x28, x29, [sp, #0xe0]
    str     x30, [sp, #0xf0]

    /* The five special registers, in the capture.S order. */
    mrs     x0, sp_el0
    str     x0, [sp, #0xf8]
    mrs     x0, elr_el1
    str     x0, [sp, #0x100]
    mrs     x0, spsr_el1
    str     x0, [sp, #0x108]
    mrs     x0, esr_el1
    str     x0, [sp, #0x110]
    mrs     x0, far_el1
    str     x0, [sp, #0x118]

    /* Record the captured specials in the pinned place. */
    adrp    x1, __m2bf_exception_record
    add     x1, x1, :lo12:__m2bf_exception_record
    ldr     x0, [sp, #0xf8]
    str     x0, [x1, #0xf8]
    ldr     x0, [sp, #0x100]
    str     x0, [x1, #0x100]
    ldr     x0, [sp, #0x108]
    str     x0, [x1, #0x108]
    ldr     x0, [sp, #0x110]
    str     x0, [x1, #0x110]
    ldr     x0, [sp, #0x118]
    str     x0, [x1, #0x118]

    /* Gate: ESR_EL1 = current-EL data abort, translation fault level 3. */
    movz    x0, #0x0007
    movk    x0, #0x9600, lsl #16
    mrs     x2, esr_el1
    cmp     x2, x0
    b.ne    .Lm2bf_spx_unexpected

    /* Gate: FAR_EL1 = the one managed window VA. */
    movz    x0, #0x0000
    movk    x0, #0x5000, lsl #16
    mrs     x2, far_el1
    cmp     x2, x0
    b.ne    .Lm2bf_spx_unexpected

    /* Gate: ELR_EL1 = the one pinned faulting instruction. */
    adrp    x2, __m2bf_probe_read
    add     x2, x2, :lo12:__m2bf_probe_read
    mrs     x0, elr_el1
    cmp     x0, x2
    b.ne    .Lm2bf_spx_unexpected

    /* Resume past the faulting instruction, then restore every GPR. */
    mrs     x0, elr_el1
    add     x0, x0, #4
    msr     elr_el1, x0

    ldp     x0, x1, [sp, #0x00]
    ldp     x2, x3, [sp, #0x10]
    ldp     x4, x5, [sp, #0x20]
    ldp     x6, x7, [sp, #0x30]
    ldp     x8, x9, [sp, #0x40]
    ldp     x10, x11, [sp, #0x50]
    ldp     x12, x13, [sp, #0x60]
    ldp     x14, x15, [sp, #0x70]
    ldp     x16, x17, [sp, #0x80]
    ldp     x18, x19, [sp, #0x90]
    ldp     x20, x21, [sp, #0xa0]
    ldp     x22, x23, [sp, #0xb0]
    ldp     x24, x25, [sp, #0xc0]
    ldp     x26, x27, [sp, #0xd0]
    ldp     x28, x29, [sp, #0xe0]
    ldr     x30, [sp, #0xf0]
    add     sp, sp, #0x120
    eret

.Lm2bf_spx_unexpected:
    /* Not the pinned fault: keep the fail-stop contract. */
    mov     x0, #16
    b       m2bf_unexpected
    .size   __m2bf_spx_sync_handler, . - __m2bf_spx_sync_handler

/*
 * Enable the fixed translation regime.
 *
 * extern "C" fn __m2bf_enable_mmu(l1: u64, mair: u64, tcr: u64)
 *   x0 = physical address of the 4 KiB aligned L1 table (0x4020_0000)
 *   x1 = MAIR_EL1 value (attr0 Normal WB RA/WA, attr1 Device-nGnRnE)
 *   x2 = TCR_EL1 value (T0SZ=25, 4 KiB TG0, T1SZ=16 with EPD1 set, IPS=0)
 */
    .section .text, "ax", %progbits
    .balign 4
    .global __m2bf_enable_mmu
    .type   __m2bf_enable_mmu, %function
__m2bf_enable_mmu:
    mrs     x3, sctlr_el1
    tbnz    x3, #0, .Lm2bf_mmu_already_on

    dsb     sy
    tlbi    vmalle1
    dsb     sy
    isb

    msr     mair_el1, x1
    msr     tcr_el1, x2
    msr     ttbr0_el1, x0
    msr     ttbr1_el1, xzr
    dsb     sy
    isb

    mrs     x3, sctlr_el1
    movz    x4, #0x001a              /* A | SA | SA0: bits 1, 3, 4 */
    movk    x4, #0x0600, lsl #16     /* EE | UCI: bits 25, 26 */
    bic     x3, x3, x4
    movz    x5, #0x1005              /* M | C | I */
    movk    x5, #0x0008, lsl #16     /* WXN */
    orr     x3, x3, x5
    msr     sctlr_el1, x3
    isb

    dsb     sy
    tlbi    vmalle1
    dsb     sy
    isb
    ret

.Lm2bf_mmu_already_on:
    bl      m2bf_mmu_already_on
    b       .
    .size   __m2bf_enable_mmu, . - __m2bf_enable_mmu
