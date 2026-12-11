/*
 * Lower-EL AArch32, synchronous row (+0x600). Group 1 is armed and PPI 30
 * pended before this is called. The row's own `eret` carries an AArch32
 * `PSTATE`, so the only exception this row can take is the A32 `svc` below:
 * the pending PPI stays pending across the whole row and the terminal path
 * acknowledges it afterwards, which is what the `intid` pin says.
 *
 * The row declares its own ERET. `SPSR_EL1` is the one `movz` immediate here:
 * `M[4] = 1` (`nRW`, the target is AArch32), `M[3:0] = 0b0000` (User, the only
 * AArch32 mode EL0 can run in), `T = 0` (A32, not T32), `A`, `I` and `F` set
 * and NZCV zero. Bit 9 of an AArch32 SPSR word is CPSR.E (data endianness),
 * not AArch64 `PSTATE.D`; this literal sets it, and it changes nothing the row
 * does, because the site performs no data access and instruction fetch is
 * little-endian in A32 state. `ELR_EL1` comes from this file's `adr` of
 * `__m2bv_site`. The `isb` completes both `msr` writes before the `eret` that
 * consumes them.
 *
 * At AArch32 EL0 the stack pointer is R13, which is `SP_EL0`; the prologue
 * installs the same mapped stack top the AArch64 rows install and nothing in
 * this row reads it. EL0 executes from this same image because the MMU is off
 * (the pinned envelope of `linker-panic.ld`).
 *
 * The site's two words are raw AArch32 encodings, emitted with `.inst` so the
 * pinned disassembler renders them as units of the executable section rather
 * than as `.word` data (it decodes this section as AArch64, so its text for
 * them means nothing: `0xef000000` is `svc #0` in A32 and `<unknown>` to it,
 * while `0xeafffffe` is `b .`). The audit pins both values exactly.
 *
 * `__m2bv_site` is the A32 `svc`. The preferred return address for an SVC is
 * the following instruction, and an A32 instruction is four bytes, so
 * `ELR_EL1` is `__m2bv_site + 4` - the loop word, which is never reached
 * because this row's terminal path power-off does not return.
 */

    .section .text, "ax", %progbits
    .balign 4
    .global __m2bv_probe
    .type   __m2bv_probe, %function
__m2bv_probe:
    msr     sp_el0, x0
    msr     nzcv, xzr
    movz    x1, #0x3d0
    msr     spsr_el1, x1
    adr     x2, __m2bv_site
    msr     elr_el1, x2
    isb
    eret
    .size   __m2bv_probe, . - __m2bv_probe

    .global __m2bv_site
__m2bv_site:
    .inst   0xef000000              /* A32 `svc #0` */
    .inst   0xeafffffe              /* A32 `b .` */