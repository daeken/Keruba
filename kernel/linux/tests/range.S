/* SPDX-License-Identifier: MIT */
/* The final byte of the mapped trampoline followed by an unmapped byte. */
.text
.global _start
_start:
    mov x0, #1
    movz x1, #0xffff
    movk x1, #0x3fff, lsl #16
    mov x2, #2
    mov x8, #64
    svc #0
    cmn x0, #14                  /* EFAULT */
    b.ne fail
    mov x0, #1
    adr x1, ok
    mov x2, #9
    mov x8, #64
    svc #0
    cmp x0, #9
    b.ne fail
    mov x0, #0
    b exit_now
fail:
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
    mov x0, #1
    adr x1, forbidden
    mov x2, #11
    mov x8, #64
    svc #0
1:  b 1b
ok: .ascii "range-ok\n"
forbidden: .ascii "after-exit\n"
