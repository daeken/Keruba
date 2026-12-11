/*
 * Lower-EL AArch64, synchronous row (+0x400). Group 1 is armed and PPI 30
 * pended before this is called, and the row's own `eret` carries DAIF masked,
 * so the only exception this row can take is the `svc` below: the pending PPI
 * stays pending across the whole row and the terminal path acknowledges it
 * afterwards, which is what the `intid` pin says.
 *
 * The row declares its own ERET: it writes SPSR_EL1 from the one `movz`
 * immediate here (EL0t, D/A/I/F masked, NZCV zero) and ELR_EL1 from this
 * file's `adr` of `__m2bv_site`, then `eret` loads PSTATE and PC from those
 * two registers and nothing else runs at EL1 before EL0 does. The `isb`
 * completes both `msr` writes before the `eret` that consumes them.
 *
 * EL0 executes from this same image because the MMU is off (the pinned
 * envelope of `linker-panic.ld`): no translation, so EL0 fetches the `svc`
 * below at its physical address. That one instruction performs no data
 * access, and the exception is the row's only way out, so the image's own
 * three PT_LOADs are the whole memory this row touches.
 *
 * `__m2bv_site` is the `svc` itself: it is the instruction the exception is
 * taken on, and the architecture's preferred return address for an SVC is the
 * following instruction, so `ELR_EL1` is `__m2bv_site + 4` - the loop word,
 * which is never reached because this row's terminal path power-off does not
 * return.
 */

    .section .text, "ax", %progbits
    .balign 4
    .global __m2bv_probe
    .type   __m2bv_probe, %function
__m2bv_probe:
    msr     sp_el0, x0
    msr     nzcv, xzr
    movz    x1, #0x3c0
    msr     spsr_el1, x1
    adr     x2, __m2bv_site
    msr     elr_el1, x2
    isb
    eret
    .size   __m2bv_probe, . - __m2bv_probe

    .global __m2bv_site
__m2bv_site:
    svc     #0
    b       __m2bv_site
