/* SPDX-License-Identifier: MIT */
/* Actual EL0 accesses must fault: write to RX, execute stack, read guard. */
.text
.global _start
_start:
    sub sp, sp, #16
    mov x19, #0
next:
    mov x0, #17
    mov x1, #0
    mov x2, #0
    mov x3, #0
    mov x4, #0
    mov x8, #220
    svc #0
    cmp x0, #0
    b.lt fail
    cbz x0, child
    mov x20, x0
    mov x1, sp
    mov x2, #0
    mov x3, #0
    mov x8, #260
    svc #0
    cmp x0, x20
    b.ne fail
    ldr w1, [sp]
    and w1, w1, #0x7f
    cmp w1, #11
    b.ne fail
    add x19, x19, #1
    cmp x19, #3
    b.lo next
    mov x0, #1
    adr x1, ok
    mov x2, #9
    mov x8, #64
    svc #0
    cmp x0, #9
    b.ne fail
    mov x0, #0
    b exit_now
child:
    cbnz x19, exec_stack
    adr x0, _start
    str wzr, [x0]              /* user RX must reject stores */
    b fail
exec_stack:
    cmp x19, #1
    b.ne read_guard
    ldr w0, =0xd65f03c0       /* ret */
    str w0, [sp, #8]
    add x0, sp, #8
    blr x0                    /* stack is NX */
    b fail
read_guard:
    movz x0, #0xffff
    movk x0, #0x3fe7, lsl #16 /* 0x3fe7ffff, just below stack */
    ldrb w1, [x0]
    b fail
fail:
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
1:  b 1b
ok: .ascii "guard-ok\n"
