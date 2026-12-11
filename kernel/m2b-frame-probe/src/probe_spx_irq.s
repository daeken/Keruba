/*
 * Current-EL SP_ELx, IRQ row (+0x280). Group 1 is armed and PPI 30 pended
 * before this is called. The interrupted context already runs on SP_EL1, so
 * there is no `SPSel` switch: clear the condition flags and unmask IRQ (DAIF.I,
 * bit 1 of the `daifclr` immediate).
 *
 * Nothing that writes PSTATE.NZCV or reads/writes memory through a stack
 * pointer sits between `msr nzcv, xzr` and the unmask: the `isb` completes the
 * `nzcv` write before the `daifclr` write that follows it, and the captured
 * SPSR_EL1 is then a function of this sequence.
 *
 * The site label is the one instruction the CPU can have reached when the
 * interrupt is taken, so `ELR_EL1` is the site address whether the exception
 * is taken at the unmask or one instruction later.
 */

    .section .text, "ax", %progbits
    .balign 4
    .global __m2bv_probe
    .type   __m2bv_probe, %function
__m2bv_probe:
    msr     nzcv, xzr
    isb
    msr     daifclr, #2
    .global __m2bv_site
__m2bv_site:
    b       __m2bv_site
    .size   __m2bv_probe, . - __m2bv_probe
