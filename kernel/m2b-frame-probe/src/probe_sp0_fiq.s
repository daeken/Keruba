/*
 * Current-EL SP_EL0, FIQ row (+0x100). Group 0 is armed and PPI 30 pended
 * before this is called; the only thing left is to select SP_EL0, clear the
 * condition flags and unmask FIQ (DAIF.F, bit 0 of the `daifclr` immediate).
 *
 * Nothing that writes PSTATE.NZCV or reads/writes memory through a stack
 * pointer sits between `msr nzcv, xzr` and the unmask: the `isb` completes the
 * `nzcv` and `sp_el0` writes before the `spsel` and `daifclr` writes that
 * follow it, and the captured SPSR_EL1 is then a function of this sequence.
 * `SP_EL0` is installed so this row's context has a mapped stack pointer,
 * not a leftover; nothing on the path reads through it, and the exception
 * to EL1 selects `SP_EL1`, so the terminal path builds its frame there.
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
    msr     sp_el0, x0
    msr     nzcv, xzr
    isb
    msr     spsel, #0
    msr     daifclr, #1
    .global __m2bv_site
__m2bv_site:
    b       __m2bv_site
    .size   __m2bv_probe, . - __m2bv_probe
