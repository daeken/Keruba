/*
 * The one deliberate exception of the M2b terminal-slot panic image.
 *
 * `svc` is taken from EL1 with `SP_EL0` selected, so the architectural vector
 * table selects the *current EL with SP_EL0, synchronous* slot at
 * `VBAR_EL1 + 0x000`. That slot is `mov x0, #0; b m2bf_unexpected`, the same
 * source fragment the clean image links, so this reaches the terminal path with
 * kind 0. No GIC, timer, DMA, lower EL or MMU is involved.
 *
 * Preconditions (the caller's): EL1h with a valid `SP_EL1`, DAIF masked, the
 * MMU off, and `x0` = the `SP_EL0` value to install. `SP_EL0` is installed only
 * so that the architecturally unreachable fall-through below still has mapped
 * memory to panic on; nothing between the `SPSel` switch and the `svc` reads or
 * writes memory through a stack pointer.
 *
 * `msr nzcv, xzr` clears the condition flags so the captured `SPSR_EL1` is a
 * function of the image's own state rather than of whatever the compiler left
 * in `PSTATE.NZCV`; the `isb` orders both `PSTATE` writes before the exception.
 *
 * The `svc #0` never falls through on this machine: EL1 has no higher EL to
 * route it to, so it is always taken to EL1. If it ever did, the two
 * instructions after it enter the terminal path with kind `0xff`, which no line
 * of the probe's oracle accepts.
 */

    .section .text, "ax", %progbits
    .balign  4
    .global  __m2bf_sp0_sync_probe
    .type    __m2bf_sp0_sync_probe, %function
__m2bf_sp0_sync_probe:
    msr     sp_el0, x0
    msr     spsel, #0
    msr     nzcv, xzr
    isb
    .global  __m2bf_sp0_svc
__m2bf_sp0_svc:
    svc     #0
    mov     x0, #0xff
    b       m2bf_unexpected
    .size    __m2bf_sp0_sync_probe, . - __m2bf_sp0_sync_probe
