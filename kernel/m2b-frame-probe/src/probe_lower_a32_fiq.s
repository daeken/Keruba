/*
 * Lower-EL AArch32, FIQ row (+0x700). Group 0 is armed and PPI 30 pended
 * before this is called; the row's own `eret` writes an AArch32 `PSTATE` with
 * F clear, so the pending interrupt is taken at EL0.
 *
 * The row declares its own ERET. `SPSR_EL1` is the one `movz` immediate here,
 * read in the AArch32 view: `M[4] = 1` (`nRW`) with `M[3:0] = 0b0000` is
 * AArch32 User mode, `T` `[5]` is clear (A32), `A` `[8]` and `I` `[7]` are set,
 * `F` `[6]` and `E` `[9]` are clear - bit 9 is `CPSR.E` in this view and there
 * is no `D` bit - and NZCV is zero. The word is `0x190`. `ELR_EL1` comes from
 * this file's `adr` of `__m2bv_site`; the `isb` completes both `msr` writes
 * before the `eret`.
 *
 * At AArch32 EL0 the stack pointer is R13, which is `SP_EL0`: the prologue
 * installs the mapped stack top and nothing reads it. EL0 fetches from this
 * same image because the MMU is off.
 *
 * PSTATE.F is set for as long as this row runs at EL1, so the pending
 * interrupt cannot be taken before the `eret` completes: the first EL0
 * instruction it can be taken on is `__m2bv_site`, and that branch is the only
 * instruction that context ever executes. `ELR_EL1` is therefore
 * `__m2bv_site` - the interrupted instruction, not a word past it.
 *
 * The site's word is a raw AArch32 encoding, emitted with `.inst` so the
 * pinned disassembler renders it as a unit rather than `.word` data. It
 * decodes this section as AArch64 and prints the word as `bics x30, xzr, xzr,
 * ror #63`, which is not what it means: as A32 it is `b .`. The audit pins the
 * value exactly.
 */

    .section .text, "ax", %progbits
    .balign 4
    .global __m2bv_probe
    .type   __m2bv_probe, %function
__m2bv_probe:
    msr     sp_el0, x0
    msr     nzcv, xzr
    movz    x1, #0x190
    msr     spsr_el1, x1
    adr     x2, __m2bv_site
    msr     elr_el1, x2
    isb
    eret
    .size   __m2bv_probe, . - __m2bv_probe

    .global __m2bv_site
__m2bv_site:
    .inst   0xeafffffe              /* A32 `b .` */
