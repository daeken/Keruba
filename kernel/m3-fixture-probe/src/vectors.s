/*
 * Keruba M3 fixture probe: vector table, terminal lower-EL capture, the
 * one-shot EL0 transition leaf and the fixed MMU-enable sequence.
 *
 * Vector table
 * ------------
 * 16 architectural entries of 0x80 bytes, 2 KiB aligned for VBAR_EL1. The
 * architectural order is current-EL SP_EL0 slots first (0x000-0x180), then
 * current-EL SP_ELx (0x200-0x380), then lower-EL AArch64 (0x400-0x580), then
 * lower-EL AArch32 (0x600-0x780). `image.rs::check_vector_layout` verifies
 * every exported slot label against its offset before VBAR_EL1 is written.
 *
 * Every slot is terminal in a stop build. Fifteen of them repurpose x0 as the
 * semantic kind and tail-branch to the Rust stop, which prints the panic banner
 * and powers off. The lower-EL AArch64 synchronous slot at +0x400 is one direct
 * branch, with no veneer and no prior clobber, to the capture body below;
 * nothing in this file returns to EL0. A service build reaches the same capture
 * body and its Rust handler returns through the leaf in `service.s`, which
 * ERETs back into the fixture exactly once.
 *
 * The capture body
 * ----------------
 * Hardware has already selected SP_EL1 (the probe's boot stack) and masked
 * DAIF. The body saves a 0x120-byte frame downward with one adjustment, stores
 * every general register before it writes one, then reads the five special
 * registers through the already-saved x0. Frame layout: x0..x30 at 8*i (x30 at
 * 0xf0), SP_EL0 at 0xf8, ELR_EL1 at 0x100, SPSR_EL1 at 0x108, ESR_EL1 at 0x110,
 * FAR_EL1 at 0x118. The body's only other register writes are x0 (the five
 * special captures and then the frame address) and x30 (the single `bl`); it
 * never reads x29 and never returns, so live x29 is left exactly as captured
 * instead of being cleared - the design prose permits clearing it, and the
 * audited write set does not include it.
 *
 * After the frame is complete the body makes exactly one `bl` to the Rust stop.
 * The instruction after the call is a local, stackless self-park. A stop
 * build's handler diverges and never returns; a service build returns through
 * `service.s`, which puts SP_EL1 back to `frame + 0x120` before its `eret`, so
 * the park is not reached there either and the frame is not left allocated.
 *
 * The transition leaf
 * -------------------
 * `m3f_entry_self_check(pc, sp, spsr)` writes ELR_EL1, SP_EL0 and SPSR_EL1 from
 * the three arguments, reads all three back, refuses unless each equals its
 * argument, zeros all 31 general registers (including x18) and then
 * `IC IALLU; DSB SY; ISB; ERET`s. It saves nothing, uses no stack, contains no
 * `bl`, and returns nowhere; the refusal stubs are outside its symbol. A leaf
 * bug therefore cannot masquerade as a model difference.
 *
 * No FP/SIMD state is touched anywhere: the pinned target is soft-float.
 */

    .section .m3fp.vectors, "ax", %progbits
    .balign 2048
    .global __m3fp_vectors
    .type   __m3fp_vectors, %object
__m3fp_vectors:

.macro m3fp_ventry kind, name
    .balign 0x80
    .global __m3fp_vector_\name
__m3fp_vector_\name:
    mov     x0, #\kind
    b       m3f_unexpected
.endm

/* Current EL with SP_EL0 (never used: the image runs EL1h). */
    m3fp_ventry  0, sp0_sync
    m3fp_ventry  1, sp0_irq
    m3fp_ventry  2, sp0_fiq
    m3fp_ventry  3, sp0_serror

/* Current EL with SP_ELx: a fault inside the probe or in the capture body. */
    m3fp_ventry  4, spx_sync
    m3fp_ventry  5, spx_irq
    m3fp_ventry  6, spx_fiq
    m3fp_ventry  7, spx_serror

/* Lower EL, AArch64, synchronous (`+0x400`): one direct branch, no clobber. */
    .balign 0x80
    .global __m3fp_vector_lower_a64_sync
__m3fp_vector_lower_a64_sync:
    b       m3f_lower_a64_capture

    m3fp_ventry  9, lower_a64_irq
    m3fp_ventry 10, lower_a64_fiq
    m3fp_ventry 11, lower_a64_serror
    m3fp_ventry 12, lower_a32_sync
    m3fp_ventry 13, lower_a32_irq
    m3fp_ventry 14, lower_a32_fiq
    m3fp_ventry 15, lower_a32_serror

/*
 * Lower-EL capture, shared by every build. Reached only by the `+0x400` direct
 * branch, from each of the fixture's `svc`s; every store below lands in the
 * 0x120-byte frame the boot stack reserves. Terminal in a stop build, served
 * and returned from once in a service build - the body itself is identical.
 */
    .section .text, "ax", %progbits
    .balign 0x80
    .global m3f_lower_a64_capture
    .type   m3f_lower_a64_capture, %function
m3f_lower_a64_capture:
    sub     sp, sp, #0x120
    str     x0, [sp, #0x00]
    str     x1, [sp, #0x08]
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
    mov     x0, sp
    bl      m3f_lower_a64_stop
    b       m3f_lower_a64_park
    .size   m3f_lower_a64_capture, . - m3f_lower_a64_capture

/* Stackless self-park. No frame, no register write, no way out. */
    .balign 4
    .global m3f_lower_a64_park
    .type   m3f_lower_a64_park, %function
m3f_lower_a64_park:
    b       m3f_lower_a64_park
    .size   m3f_lower_a64_park, . - m3f_lower_a64_park

/*
 * The one-shot EL0 transition leaf.
 *
 * extern "C" fn m3f_entry_self_check(pc: u64, sp: u64, spsr: u64)
 *   x0 = EL0 entry virtual address (0x400078 in every build)
 *   x1 = EL0 stack pointer (SP_EL0)
 *   x2 = SPSR_EL1 to return with
 */
    .balign 4
    .global m3f_entry_self_check
    .type   m3f_entry_self_check, %function
m3f_entry_self_check:
    msr     elr_el1, x0
    msr     sp_el0, x1
    msr     spsr_el1, x2
    isb
    mrs     x3, elr_el1
    cmp     x3, x0
    b.ne    .Lm3fp_leaf_refused_pc
    mrs     x3, sp_el0
    cmp     x3, x1
    b.ne    .Lm3fp_leaf_refused_sp
    mrs     x3, spsr_el1
    cmp     x3, x2
    b.ne    .Lm3fp_leaf_refused_spsr
    mov     x0, xzr
    mov     x1, xzr
    mov     x2, xzr
    mov     x3, xzr
    mov     x4, xzr
    mov     x5, xzr
    mov     x6, xzr
    mov     x7, xzr
    mov     x8, xzr
    mov     x9, xzr
    mov     x10, xzr
    mov     x11, xzr
    mov     x12, xzr
    mov     x13, xzr
    mov     x14, xzr
    mov     x15, xzr
    mov     x16, xzr
    mov     x17, xzr
    mov     x18, xzr
    mov     x19, xzr
    mov     x20, xzr
    mov     x21, xzr
    mov     x22, xzr
    mov     x23, xzr
    mov     x24, xzr
    mov     x25, xzr
    mov     x26, xzr
    mov     x27, xzr
    mov     x28, xzr
    mov     x29, xzr
    mov     x30, xzr
    ic      iallu                   /* the fixture's bytes are data until now */
    dsb     sy
    isb
    eret
    .size   m3f_entry_self_check, . - m3f_entry_self_check

/* Refusal stubs: outside the leaf symbol, so the leaf itself has no call. */
.Lm3fp_leaf_refused_pc:
    mov     x0, #1
    b       m3f_entry_refused
.Lm3fp_leaf_refused_sp:
    mov     x0, #2
    b       m3f_entry_refused
.Lm3fp_leaf_refused_spsr:
    mov     x0, #3
    b       m3f_entry_refused

/*
 * Enable the fixed translation regime.
 *
 * extern "C" fn m3f_enable_mmu(l1: u64, mair: u64, tcr: u64)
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
    .global m3f_enable_mmu
    .type   m3f_enable_mmu, %function
m3f_enable_mmu:
    mrs     x3, sctlr_el1
    tbnz    x3, #0, .Lm3fp_mmu_already_on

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
    movk    x4, #0x0700, lsl #16     /* E0E | EE | UCI: bits 24, 25, 26 */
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

.Lm3fp_mmu_already_on:
    bl      m3f_mmu_already_on
    b       .
    .size   m3f_enable_mmu, . - m3f_enable_mmu
