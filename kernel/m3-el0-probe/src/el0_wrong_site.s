/*
 * The EL0 program of `el0_user.s` with exactly one word changed: the `nop` at
 * code offset 0x1c is a second `svc #0`. Entered at offset 0x00, the same
 * program loads the read-only word, compares it and traps one instruction
 * before the compiled site, so `ESR_EL1` is identical to the positive build's
 * (EC 0x15, IL, imm 0) while `ELR_EL1` is 0x2000_0020 instead of 0x2000_0024.
 * That is the `wrong-site-probe` build: it isolates the trap handler's
 * comparison of the preferred return address from every other admission field.
 *
 * This file is included instead of `el0_user.s` only for that feature. The two
 * payloads must differ in this one word and nowhere else; the smoke pins every
 * word of the code page in every build, so any other drift fails the run.
 *
 * Rejection entry, 0x80 (`reject-probe`): `svc #1`, as in `el0_user.s`.
 */

    .section .m3.el0.code, "a", %progbits
    .balign 4
    .global __m3_el0_code
__m3_el0_code:
    .word 0xd2a40001
    .word 0xf2820001
    .word 0xb9400020
    .word 0xd2a968a2
    .word 0xf28a4aa2
    .word 0x4a020003
    .word 0x35000083
    /* The positive payload has `nop` here; this build traps one word early. */
    .word 0xd4000001
    .global __m3_el0_svc_site
__m3_el0_svc_site:
    .word 0xd4000001
    .word 0x14000000
    .word 0xd4200020
    /* Pad to the refused-write entry at offset 0x40. */
    .space 0x40 - (. - __m3_el0_code), 0
    .global __m3_el0_refused
__m3_el0_refused:
    .word 0xd2a40001                  /* movz x1, #0x2000, lsl #16 */
    .word 0xf2840001                  /* movk x1, #0x2000: stack page */
    .word 0xd2a968a2                  /* movz x2, #0x4b45, lsl #16 */
    .word 0xf28a4aa2                  /* movk x2, #0x5255 */
    .word 0xf9000022                  /* str x2, [x1]: control store */
    .word 0xf2820001                  /* movk x1, #0x1000: read-only page */
    .global __m3_el0_store_site
__m3_el0_store_site:
    .word 0xf9000022                  /* str x2, [x1]: must fault */
    .word 0xd4200ee0                  /* brk #0x77: must not run */
    .word 0x14000000                  /* b . */
    /* Pad to the rejection entry at offset 0x80. */
    .space 0x80 - (. - __m3_el0_code), 0
    .global __m3_el0_reject
__m3_el0_reject:
    .word 0xd4000021                  /* svc #1: the near-miss trap */
    .word 0x14000000

    .section .m3.el0.rodata, "a", %progbits
    .balign 4
    /* `__m3_el0_rodata` is defined by linker.ld at this page's start. */
    .word 0x4b455255
