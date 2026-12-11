/*
 * Lower-EL AArch64, FIQ row (+0x500). Group 0 is armed and PPI 30 pended
 * before this is called; the row's own `eret` writes SPSR_EL1 with D, A and I
 * masked and F clear, so the pending interrupt is taken at EL0.
 *
 * The row declares its own ERET: it writes SPSR_EL1 from the one `movz`
 * immediate here (EL0t, D/A/I masked, F clear, NZCV zero) and ELR_EL1 from
 * this file's `adr` of `__m2bv_site`, then `eret` loads PSTATE and PC from
 * those two registers. The `isb` completes both `msr` writes before the
 * `eret` that consumes them.
 *
 * EL0 executes from this same image because the MMU is off (the pinned
 * envelope of `linker-panic.ld`): no translation, so EL0 fetches the loop at
 * its physical address. EL0 performs no data access.
 *
 * PSTATE.F is set for as long as this row runs at EL1, so the pending
 * interrupt cannot be taken before the `eret` completes: the first EL0
 * instruction it can be taken on is `__m2bv_site`, and that branch is the
 * only instruction that context ever executes. `ELR_EL1` is therefore
 * `__m2bv_site`, a pinned relation to a symbol rather than a typed address.
 */

    .section .text, "ax", %progbits
    .balign 4
    .global __m2bv_probe
    .type   __m2bv_probe, %function
__m2bv_probe:
    msr     sp_el0, x0
    msr     nzcv, xzr
    movz    x1, #0x380
    msr     spsr_el1, x1
    adr     x2, __m2bv_site
    msr     elr_el1, x2
    isb
    eret
    .size   __m2bv_probe, . - __m2bv_probe

    .global __m2bv_site
__m2bv_site:
    b       __m2bv_site
