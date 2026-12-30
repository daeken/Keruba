/* SPDX-License-Identifier: MIT */
/* Clock, sleep, interval timer, signal interruption and resource queries. */
.macro ptr Reg,Symbol
    adrp \Reg, \Symbol
    add \Reg, \Reg, :lo12:\Symbol
.endm
.text
.global _start
_start:
    mov w19, #'1'
    mov x0, #1
    ptr x1, begin
    mov x8, #113
    svc #0
    cbnz x0, failure
    mov w19, #'2'
    mov x0, #1
    ptr x1, ending
    mov x8, #114
    svc #0
    cbnz x0, failure
    ptr x20, ending
    ldp x21, x22, [x20]
    cbnz x21, failure
    cbz x22, failure
    mov w19, #'3'
    ptr x0, delay
    mov x1, #0
    mov x8, #101
    svc #0
    cbnz x0, failure
    mov x0, #1
    ptr x1, ending
    mov x8, #113
    svc #0
    cbnz x0, failure
    ptr x20, ending
    ptr x23, begin
    ldp x21, x22, [x20]
    ldp x24, x25, [x23]
    sub x21, x21, x24
    sub x22, x22, x25
    ldr x23, =1000000000
    madd x22, x21, x23, x22
    ldr x23, =2000000
    cmp x22, x23
    b.lt failure
    mov w19, #'4'
    mov x0, #14
    ptr x1, action
    mov x2, #0
    mov x3, #8
    mov x8, #134
    svc #0
    cbnz x0, failure
    mov w19, #'5'
    mov x0, #0
    ptr x1, timer
    ptr x2, previous
    mov x8, #103
    svc #0
    cbnz x0, failure
    mov w19, #'6'
    ptr x0, longer
    ptr x1, remainder
    mov x8, #101
    svc #0
    cmn x0, #4
    b.ne failure
    ptr x20, signaled
    ldr x21, [x20]
    cmp x21, #1
    b.ne failure
    ptr x20, remainder
    ldp x21, x22, [x20]
    cbnz x21, failure
    cbz x22, failure
    ldr x23, =1000000000
    cmp x22, x23
    b.hs failure
    mov w19, #'7'
    mov x0, #0
    ptr x1, previous
    mov x8, #102
    svc #0
    cbnz x0, failure
    ptr x20, previous
    ldp x21, x22, [x20, #16]
    orr x21, x21, x22
    cbnz x21, failure
    mov w19, #'8'
    ptr x0, sysinfo
    mov x8, #179
    svc #0
    cbnz x0, failure
    ptr x20, sysinfo
    ldrh w21, [x20, #80]
    cbz w21, failure
    ldr w21, [x20, #104]
    cbz w21, failure
    ldp x21, x22, [x20, #32]
    cbz x22, failure
    cmp x22, x21
    b.hi failure
    mov w19, #'9'
    mov x0, #0
    mov x1, #7
    mov x2, #0
    ptr x3, rlimit
    mov x8, #261
    svc #0
    cbnz x0, failure
    ptr x20, rlimit
    ldp x21, x22, [x20]
    cmp x21, #2
    b.ls failure
    cmp x21, x22
    b.hi failure
    mov x0, #1
    ptr x1, okay
    mov x2, #15
    mov x8, #64
    svc #0
    mov x0, #0
    b exit_now
failure:
    ptr x20, error
    strb w19, [x20, #18]
    mov x0, #1
    mov x1, x20
    mov x2, #20
    mov x8, #64
    svc #0
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
    brk #0
handler:
    ptr x10, signaled
    mov x11, #1
    str x11, [x10]
    ret
.data
.balign 8
action: .quad handler, 0, 0, 0
delay: .quad 0, 2000000
longer: .quad 1, 0
timer: .quad 0, 0, 0, 20000
okay: .ascii "CLOCK-PROBE OK\n"
error: .ascii "CLOCK-PROBE ERROR 0\n"
.bss
.balign 8
begin: .skip 16
ending: .skip 16
previous: .skip 32
remainder: .skip 16
signaled: .skip 8
rlimit: .skip 16
sysinfo: .skip 112
