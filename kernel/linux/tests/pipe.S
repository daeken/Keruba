/* SPDX-License-Identifier: MIT */
/* Fork, shared pipe, EOF after the final writer, and child wait status. */
.text
.global _start
_start:
    sub sp, sp, #32
    mov x0, sp
    mov x1, #0
    mov x8, #59                 /* pipe2 */
    svc #0
    cbnz x0, fail
    ldr w19, [sp]
    ldr w20, [sp, #4]
    mov x0, #17                 /* clone(SIGCHLD) */
    mov x1, #0
    mov x2, #0
    mov x3, #0
    mov x4, #0
    mov x8, #220
    svc #0
    cmp x0, #0
    b.lt fail
    cbz x0, child
    mov x21, x0
    mov x0, x20
    mov x8, #57
    svc #0
    cbnz x0, fail
    mov x0, x19
    add x1, sp, #16
    mov x2, #1
    mov x8, #63
    svc #0
    cmp x0, #1
    b.ne fail
    ldrb w0, [sp, #16]
    cmp w0, #'P'
    b.ne fail
    mov x0, x19
    add x1, sp, #16
    mov x2, #1
    mov x8, #63
    svc #0
    cbnz x0, fail
    mov x0, x19
    mov x8, #57
    svc #0
    cbnz x0, fail
    mov x0, x21
    add x1, sp, #20
    mov x2, #0
    mov x3, #0
    mov x8, #260               /* wait4 */
    svc #0
    cmp x0, x21
    b.ne fail
    ldr w0, [sp, #20]
    cbnz w0, fail
    adr x1, ok
    mov x2, #8
    b finish
child:
    mov x0, x19
    mov x8, #57
    svc #0
    cbnz x0, fail
    mov x0, x20
    adr x1, byte
    mov x2, #1
    mov x8, #64
    svc #0
    cmp x0, #1
    b.ne fail
    mov x0, x20
    mov x8, #57
    svc #0
    cbnz x0, fail
    mov x0, #0
    b exit_now
fail:
    mov x0, #1
    b exit_now
finish:
    mov x0, #1
    mov x8, #64
    svc #0
    cmp x0, #8
    b.ne fail
    mov x0, #0
exit_now:
    mov x8, #93
    svc #0
    mov x0, #1                  /* must never execute after exit */
    adr x1, forbidden
    mov x2, #11
    mov x8, #64
    svc #0
1:  b 1b
ok: .ascii "pipe-ok\n"
byte: .ascii "P"
forbidden: .ascii "after-exit\n"
