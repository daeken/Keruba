/* SPDX-License-Identifier: MIT */
/* A caught signal returns through the restorer with GPR and SIMD state. */
.text
.global _start
_start:
    mov x0, #10
    adr x1, action
    mov x2, #0
    mov x3, #8
    mov x8, #134               /* rt_sigaction */
    svc #0
    cbnz x0, fail
    mov x19, #0x234
    movi v0.16b, #0x5a
    mov x8, #172               /* getpid */
    svc #0
    mov x1, #10
    mov x8, #129               /* kill(self, SIGUSR1) */
    svc #0
    cbnz x0, fail
    adr x0, seen
    ldr x0, [x0]
    cmp x0, #1
    b.ne fail
    cmp x19, #0x234
    b.ne fail
    umov x0, v0.d[0]
    movz x1, #0x5a5a
    movk x1, #0x5a5a, lsl #16
    movk x1, #0x5a5a, lsl #32
    movk x1, #0x5a5a, lsl #48
    cmp x0, x1
    b.ne fail
    mov x0, #1
    adr x1, ok
    mov x2, #10
    mov x8, #64
    svc #0
    cmp x0, #10
    b.ne fail
    mov x0, #0
    b exit_now
handler:
    adr x1, seen
    mov x2, #1
    str x2, [x1]
    mov x19, #0
    movi v0.16b, #0
    ret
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
ok: .ascii "signal-ok\n"
forbidden: .ascii "after-exit\n"
.data
.p2align 3
action: .quad handler, 0, 0, 0
seen: .quad 0
