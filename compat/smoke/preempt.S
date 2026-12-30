/* SPDX-License-Identifier: MIT */
/* Two independent syscall-free EL0 loops must both survive timer preemption.
 * SIGUSR1 changes saved PC to leave the loop; rt_sigreturn must restore the
 * child's distinct GPR and SIMD state despite deliberate handler clobbers.
 */
.macro addr reg, sym
    adrp \reg, \sym
    add \reg, \reg, :lo12:\sym
.endm
.text
.global _start
_start:
    sub sp, sp, #16
    mov x0, #10
    addr x1, action
    mov x2, #0
    mov x3, #8
    mov x8, #134                  /* rt_sigaction(SIGUSR1, SA_SIGINFO) */
    svc #0
    cbnz x0, parent_fail
    mov x0, #17                   /* clone(SIGCHLD) */
    mov x1, #0
    mov x2, #0
    mov x3, #0
    mov x4, #0
    mov x8, #220
    svc #0
    cmp x0, #0
    b.lt parent_fail
    cbz x0, child_one
    mov x25, x0
    mov x0, #17
    mov x1, #0
    mov x2, #0
    mov x3, #0
    mov x4, #0
    mov x8, #220
    svc #0
    cmp x0, #0
    b.lt parent_fail
    cbz x0, child_two
    mov x26, x0
    addr x0, delay
    mov x1, #0
    mov x8, #101                  /* nanosleep: two loops must preempt */
    svc #0
    cbnz x0, parent_fail
    mov x0, x25
    mov x1, #10
    mov x8, #129                  /* kill(SIGUSR1) */
    svc #0
    cbnz x0, parent_fail
    mov x0, x26
    mov x1, #10
    mov x8, #129
    svc #0
    cbnz x0, parent_fail
    mov x27, x25
    bl wait_child
    cbnz x0, parent_fail
    mov x27, x26
    bl wait_child
    cbnz x0, parent_fail
    mov x0, #1
    addr x1, okay
    mov x2, #11
    mov x8, #64
    svc #0
    cmp x0, #11
    b.ne parent_fail
    mov x0, #0
    b exit_now
wait_child:
    mov x0, x27
    mov x1, sp
    mov x2, #0
    mov x3, #0
    mov x8, #260
    svc #0
    cmn x0, #4
    b.eq wait_child
    cmp x0, x27
    b.ne wait_bad
    ldr w0, [sp]
    cbnz w0, wait_bad
    mov x0, #0
    ret
wait_bad:
    mov x0, #1
    ret
child_one:
    mov x28, #1
    mov x19, #0x111
    mov x20, #0x222
    mov x9, #0x333
    mov x10, #0x444
    mov x24, #0x555
    mov x27, #0x666
    mov x0, #0x400000
    msr fpcr, x0
    mov x0, #0x8000000
    msr fpsr, x0
    movi v0.16b, #0x11
    movi v31.16b, #0x33
    b start_spin
child_two:
    mov x28, #2
    mov x19, #0x777
    mov x20, #0x888
    mov x9, #0x999
    mov x10, #0xaaa
    mov x24, #0xbbb
    mov x27, #0xccc
    mov x0, #0x800000
    msr fpcr, x0
    mov x0, #1
    msr fpsr, x0
    movi v0.16b, #0x22
    movi v31.16b, #0x44
start_spin:
    msr tpidr_el0, x24
    mov x23, #0
spin:
    add x23, x23, #1
    b spin                        /* intentionally no syscall */
after_spin:
    cbz x23, child_fail
    addr x0, seen
    ldr x0, [x0]
    cmp x0, #1
    b.ne child_fail
    mrs x0, tpidr_el0
    cmp x0, x24
    b.ne child_fail
    cmp x28, #1
    b.eq check_one
    cmp x28, #2
    b.ne child_fail
check_two:
    cmp x19, #0x777
    b.ne child_fail
    cmp x20, #0x888
    b.ne child_fail
    cmp x9, #0x999
    b.ne child_fail
    cmp x10, #0xaaa
    b.ne child_fail
    cmp x24, #0xbbb
    b.ne child_fail
    cmp x27, #0xccc
    b.ne child_fail
    mrs x0, fpcr
    mov x1, #0x800000
    cmp x0, x1
    b.ne child_fail
    mrs x0, fpsr
    cmp x0, #1
    b.ne child_fail
    movi v1.16b, #0x22
    cmeq v2.16b, v0.16b, v1.16b
    uminv b2, v2.16b
    umov w0, v2.b[0]
    cmp w0, #255
    b.ne child_fail
    movi v1.16b, #0x44
    b check_v31
check_one:
    cmp x19, #0x111
    b.ne child_fail
    cmp x20, #0x222
    b.ne child_fail
    cmp x9, #0x333
    b.ne child_fail
    cmp x10, #0x444
    b.ne child_fail
    cmp x24, #0x555
    b.ne child_fail
    cmp x27, #0x666
    b.ne child_fail
    mrs x0, fpcr
    mov x1, #0x400000
    cmp x0, x1
    b.ne child_fail
    mrs x0, fpsr
    mov x1, #0x8000000
    cmp x0, x1
    b.ne child_fail
    movi v1.16b, #0x11
    cmeq v2.16b, v0.16b, v1.16b
    uminv b2, v2.16b
    umov w0, v2.b[0]
    cmp w0, #255
    b.ne child_fail
    movi v1.16b, #0x33
check_v31:
    cmeq v2.16b, v31.16b, v1.16b
    uminv b2, v2.16b
    umov w0, v2.b[0]
    cmp w0, #255
    b.ne child_fail
    mov x0, #0
    b exit_now
child_fail:
    mov x0, #1
    b exit_now
parent_fail:
    mov x0, #1
    addr x1, bad
    mov x2, #13
    mov x8, #64
    svc #0
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
1:  b 1b
handler:
    /* AArch64 ucontext mcontext.pc is at ucontext offset 440. */
    addr x3, after_spin
    str x3, [x2, #440]
    addr x3, seen
    ldr x4, [x3]
    add x4, x4, #1
    str x4, [x3]
    mov x9, #0
    mov x10, #0
    mov x19, #0
    mov x20, #0
    mov x23, #0
    mov x24, #0
    mov x27, #0
    mov x28, #0
    mov x3, #0
    msr fpcr, x3
    msr fpsr, x3
    movi v0.16b, #0
    movi v31.16b, #0
    ret
okay: .ascii "preempt-ok\n"
bad: .ascii "preempt-fail\n"
.data
.balign 8
action: .quad handler, 4, 0, 0
delay: .quad 0, 300000000
seen: .quad 0
