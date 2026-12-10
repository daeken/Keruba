/*
 * Keruba M3 EL0 probe: vector table, lower-EL trap route, EL0 transition and
 * the fixed MMU-enable sequence.
 *
 * Vector table
 * ------------
 * 16 architectural entries of 0x80 bytes, 2 KiB aligned for VBAR_EL1. The
 * architectural order is current-EL SP_EL0 slots first (0x000-0x180), then
 * current-EL SP_ELx (0x200-0x380), then lower-EL AArch64 (0x400-0x580), then
 * lower-EL AArch32 (0x600-0x780). `image.rs::check_vector_layout` verifies
 * every exported slot label against its offset before VBAR_EL1 is written.
 *
 * Fifteen slots are terminal: they repurpose x0 as the semantic kind and tail
 * call the Rust fail-stop, which prints the panic banner and powers off. The
 * lower-EL AArch64 synchronous slot is the one route that can return, and only
 * after the Rust trap handler has authenticated the captured event.
 *
 * Route authentication
 * --------------------
 * The slot saves EL0's x0/x1, passes the frame address to `m3_el0_trap`, and
 * resumes only when that function returns non-zero after checking the exact
 * ESR/ELR/SPSR/SP_EL0/FAR and x0/x1 values of the compiled scenario. The route
 * itself then installs the return address and PSTATE: ELR_EL1 is this file's
 * `__m3_el0_resume` label and SPSR_EL1 is EL1h with DAIF masked (0x3c5). The
 * handler never writes ELR_EL1 or SPSR_EL1, so a bug there cannot redirect the
 * return. Every other return value lands in the same fail-stop.
 *
 * Resume frame
 * ------------
 * `__m3_el0_enter` is an AAPCS64 function: it preserves x19-x29 and SP for its
 * Rust caller, because the EL0 program and the trap handler both clobber the
 * machine's general registers. It updates ELR_EL1, SP_EL0 and SPSR_EL1, makes
 * the user instruction bytes visible (IC IALLU, DSB, ISB), and ERETs. The
 * exception returns to `__m3_el0_resume` in the middle of the same function,
 * which pops the saved frame and returns to Rust.
 *
 * No FP/SIMD state is touched anywhere: the pinned target is soft-float.
 */

    .section .m3.vectors, "ax", %progbits
    .balign 2048
    .global __m3_vectors
    .type   __m3_vectors, %object
__m3_vectors:

.macro m3_ventry_fatal kind, name
    .balign 0x80
    .global __m3_vector_\name
__m3_vector_\name:
    mov     x0, #\kind
    b       m3_el0_unexpected
.endm

/* Current EL with SP_EL0 (never used: the image runs EL1h). */
    m3_ventry_fatal  0, sp0_sync
    m3_ventry_fatal  1, sp0_irq
    m3_ventry_fatal  2, sp0_fiq
    m3_ventry_fatal  3, sp0_serror

/* Current EL with SP_ELx: a fault inside the kernel or the trap route. */
    m3_ventry_fatal  4, spx_sync
    m3_ventry_fatal  5, spx_irq
    m3_ventry_fatal  6, spx_fiq
    m3_ventry_fatal  7, spx_serror

/* Lower EL, AArch64, synchronous (`+0x400`): the only resumable slot. */
    .balign 0x80
    .global __m3_vector_lower_a64_sync
__m3_vector_lower_a64_sync:
    sub     sp, sp, #16
    stp     x0, x1, [sp]
    mov     x0, sp
    bl      m3_el0_trap
    add     sp, sp, #16
    cbz     x0, .Lm3_route_rejected
    adrp    x1, __m3_el0_resume
    add     x1, x1, :lo12:__m3_el0_resume
    msr     elr_el1, x1
    mov     x1, #0x3c5              /* EL1h, DAIF all masked */
    msr     spsr_el1, x1
    isb
    eret
.Lm3_route_rejected:
    mov     x0, #0x400               /* sentinel: handler rejected the trap */
    b       m3_el0_unexpected

    m3_ventry_fatal  9, lower_a64_irq
    m3_ventry_fatal 10, lower_a64_fiq
    m3_ventry_fatal 11, lower_a64_serror
    m3_ventry_fatal 12, lower_a32_sync
    m3_ventry_fatal 13, lower_a32_irq
    m3_ventry_fatal 14, lower_a32_fiq
    m3_ventry_fatal 15, lower_a32_serror

/*
 * EL0 transition.
 *
 * extern "C" fn __m3_el0_enter(pc: u64, sp: u64, spsr: u64)
 *   x0 = EL0 entry virtual address
 *   x1 = EL0 stack pointer (SP_EL0)
 *   x2 = SPSR_EL1 to return with (0x3c0: EL0t, DAIF masked)
 */
    .section .text, "ax", %progbits
    .balign 4
    .global __m3_el0_enter
    .type   __m3_el0_enter, %function
__m3_el0_enter:
    stp     x29, x30, [sp, #-16]!
    stp     x19, x20, [sp, #-16]!
    stp     x21, x22, [sp, #-16]!
    stp     x23, x24, [sp, #-16]!
    stp     x25, x26, [sp, #-16]!
    stp     x27, x28, [sp, #-16]!
    msr     elr_el1, x0
    msr     sp_el0, x1
    msr     spsr_el1, x2
    ic      iallu                   /* user code bytes are data until now */
    dsb     sy
    isb
    eret

/* The trap route returns here at EL1h with DAIF masked. */
    .global __m3_el0_resume
    .type   __m3_el0_resume, %function
__m3_el0_resume:
    ldp     x27, x28, [sp], #16
    ldp     x25, x26, [sp], #16
    ldp     x23, x24, [sp], #16
    ldp     x21, x22, [sp], #16
    ldp     x19, x20, [sp], #16
    ldp     x29, x30, [sp], #16
    ret
    .size   __m3_el0_enter, . - __m3_el0_enter

/*
 * Enable the fixed translation regime.
 *
 * extern "C" fn __m3_enable_mmu(l1: u64, mair: u64, tcr: u64)
 *   x0 = physical address of the 4 KiB aligned L1 table
 *   x1 = MAIR_EL1 value (attr0 Normal WB RA/WA, attr1 Device-nGnRnE)
 *   x2 = TCR_EL1 value (T0SZ=25, 4 KiB TG0, T1SZ=16 with EPD1 set, IPS=0)
 *
 * The ordered `DSB SY; TLBI VMALLE1; DSB SY; ISB` sequence appears both before
 * the system-register writes and after SCTLR_EL1.M is set, exactly as the
 * contract requires. The function refuses to run when M is already set; the
 * instruction after the SCTLR_EL1 write is fetched through the new tables,
 * which is why the identity map must already describe this text page.
 */
    .balign 4
    .global __m3_enable_mmu
    .type   __m3_enable_mmu, %function
__m3_enable_mmu:
    mrs     x3, sctlr_el1
    tbnz    x3, #0, .Lm3_mmu_already_on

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

.Lm3_mmu_already_on:
    bl      m3_mmu_already_on
    b       .
    .size   __m3_enable_mmu, . - __m3_enable_mmu
