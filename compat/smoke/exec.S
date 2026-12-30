/* SPDX-License-Identifier: MIT */
/* Failed exec retains the caller, then fork/vfork honor CLOEXEC on success. */
.macro addr reg, sym
    adrp \reg, \sym
    add \reg, \reg, :lo12:\sym
.endm
.text
.global _start
_start:
    sub sp, sp, #32
    mov x0, sp
    mov x1, #0x80000          /* O_CLOEXEC */
    mov x8, #59
    svc #0
    cbnz x0, fail
    ldr w19, [sp]
    ldr w20, [sp, #4]
    cmp x19, #3
    b.ne fail
    cmp x20, #4
    b.ne fail
    mov x0, x19
    mov x1, #10
    mov x2, #0
    mov x8, #24              /* dup3 */
    svc #0
    cmp x0, #10
    b.ne fail
    mov x0, x19
    mov x1, #1               /* F_GETFD */
    mov x8, #25
    svc #0
    cmp x0, #1
    b.ne fail
    mov x0, #10
    mov x1, #1
    mov x8, #25
    svc #0
    cbnz x0, fail
    addr x0, missing
    addr x1, argv
    addr x2, env
    mov x8, #221
    svc #0
    cmn x0, #2                /* ENOENT, caller must survive */
    b.ne fail
    mov x0, x19
    mov x1, #1
    mov x8, #25
    svc #0
    cmp x0, #1
    b.ne fail
    mov x0, x20
    addr x1, byte
    mov x2, #1
    mov x8, #64
    svc #0
    cmp x0, #1
    b.ne fail
    mov x0, x19
    add x1, sp, #16
    mov x2, #1
    mov x8, #63
    svc #0
    cmp x0, #1
    b.ne fail
    ldrb w0, [sp, #16]
    cmp w0, #'X'
    b.ne fail
    mov x21, #0
fork_again:
    cbnz x21, vfork
    mov x0, #17
    b cloning
vfork:
    mov x0, #0x4111          /* CLONE_VM | CLONE_VFORK | SIGCHLD */
cloning:
    mov x1, #0
    mov x2, #0
    mov x3, #0
    mov x4, #0
    mov x8, #220
    svc #0
    cmp x0, #0
    b.lt fail
    cbz x0, child
    mov x22, x0
    mov x1, sp
    mov x2, #0
    mov x3, #0
    mov x8, #260
    svc #0
    cmp x0, x22
    b.ne fail
    ldr w0, [sp]
    cbnz w0, fail
    add x21, x21, #1
    cmp x21, #2
    b.lo fork_again
    mov x0, #1
    adr x1, ok
    mov x2, #8
    mov x8, #64
    svc #0
    cmp x0, #8
    b.ne fail
    mov x0, #0
    b exit_now
child:
    addr x0, helper
    addr x1, argv
    addr x2, env
    mov x8, #221
    svc #0
fail:
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
1:  b 1b
ok: .ascii "exec-ok\n"
missing: .asciz "/missing"
helper: .asciz "/helper"
byte: .ascii "X"
.data
.balign 8
argv: .quad helper, 0
env: .quad 0
