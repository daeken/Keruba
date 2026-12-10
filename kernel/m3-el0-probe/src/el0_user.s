/*
 * The EL0 program, as exact 32-bit instruction words, and the read-only word it
 * reads. These bytes are file-backed data in the R-only LOAD at the physical
 * addresses the linker script asserts (0x4008_8000 and 0x4008_9000); the runtime
 * maps them at 0x2000_0000 and 0x2000_1000. Writing words rather than mnemonics
 * keeps the reviewed artifact and the smoke test's expected bytes identical.
 *
 * Positive entry, 0x2000_0000 (offsets from the code page):
 *   0x00  d2a40001  movz x1, #0x2000, lsl #16
 *   0x04  f2820001  movk x1, #0x1000          ; x1 = 0x2000_1000 (read-only page)
 *   0x08  b9400020  ldr  w0, [x1]             ; w0 = 0x4b455255
 *   0x0c  d2a968a2  movz x2, #0x4b45, lsl #16
 *   0x10  f28a4aa2  movk x2, #0x5255          ; x2 = 0x4b45_5255
 *   0x14  4a020003  eor  w3, w0, w2           ; no flag write: NZCV stays 0
 *   0x18  35000083  cbnz w3, 0x28 (fail)
 *   0x1c  d503201f  nop
 *   0x20  d4000001  svc  #0                   ; ELR_EL1 = 0x2000_0024
 *   0x24  14000000  b    .                   ; never reached
 *   0x28  d4200020  brk  #1                   ; fail path, must not run
 *
 * Refused-write entry, 0x2000_0040. The first store is a control: it writes a
 * known word to the program's own RW/NX stack page, which must succeed, so a
 * fault there would be caught instead of being mistaken for the event. Only
 * then does the program store the same word to the read-only page:
 *   0x40  d2a40001  movz x1, #0x2000, lsl #16
 *   0x44  f2840001  movk x1, #0x2000          ; x1 = 0x2000_2000 (stack page)
 *   0x48  d2a968a2  movz x2, #0x4b45, lsl #16
 *   0x4c  f28a4aa2  movk x2, #0x5255          ; x2 = 0x4b45_5255
 *   0x50  f9000022  str  x2, [x1]             ; control store: must succeed
 *   0x54  f2820001  movk x1, #0x1000          ; x1 = 0x2000_1000 (read-only)
 *   0x58  f9000022  str  x2, [x1]             ; permission fault, FAR = x1
 *   0x5c  d4200ee0  brk  #0x77                ; must not run
 *   0x60  14000000  b    .
 *
 * Rejection entry, 0x2000_0080 (`reject-probe`): the image compiles the
 * positive SVC event, and this program issues `svc #1` instead. The immediate
 * is part of the admitted event, so the handler refuses it and the route
 * fail-stops instead of resuming.
 *   0x80  d4000021  svc  #1
 *   0x84  14000000  b    .                   ; never reached
 * The read-only page holds one little-endian word; EL0 reads it as `w0` and the
 * trap handler checks the captured x0 against it.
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
    .word 0xd503201f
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
