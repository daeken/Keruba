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
 * All sixteen slots are terminal. This image never enters a lower EL and has no
 * resumable exception route: an unexpected SVC, an unmapped scratch access, an
 * IRQ or an SError is a fail-stop that prints the banner and powers off. That is
 * deliberate -- `docs/m2b-platform.md` section 3 allows no IRQ into the managed
 * core and no recovery path for an unexpected fault.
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

/* Current EL with SP_EL0 (never used: the image runs EL1h). */
    m2bf_ventry  0, sp0_sync
    m2bf_ventry  1, sp0_irq
    m2bf_ventry  2, sp0_fiq
    m2bf_ventry  3, sp0_serror

/* Current EL with SP_ELx: a fault inside the probe. */
    m2bf_ventry  4, spx_sync
    m2bf_ventry  5, spx_irq
    m2bf_ventry  6, spx_fiq
    m2bf_ventry  7, spx_serror

/* Lower EL, AArch64: never entered by this image. */
    m2bf_ventry  8, lower_a64_sync
    m2bf_ventry  9, lower_a64_irq
    m2bf_ventry 10, lower_a64_fiq
    m2bf_ventry 11, lower_a64_serror

/* Lower EL, AArch32: never entered by this image. */
    m2bf_ventry 12, lower_a32_sync
    m2bf_ventry 13, lower_a32_irq
    m2bf_ventry 14, lower_a32_fiq
    m2bf_ventry 15, lower_a32_serror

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
    movk    x4, #0x0600, lsl #16     /* EE | E0E: bits 25, 26 */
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
