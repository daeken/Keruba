/* SPDX-License-Identifier: MIT */
/* Ordinary EL0 register round trip during an affinity change. Keep every
 * sampled register live from the first syscall until the final snapshot. */
.arch armv8-a+simd
.text

.macro transfer pair, single
    \pair x19, x20, [x9, #0]
    \pair x21, x22, [x9, #16]
    \pair x23, x24, [x9, #32]
    \pair x25, x26, [x9, #48]
    \pair x27, x28, [x9, #64]
    \single x29, [x9, #80]
    \pair x4, x5, [x9, #88]
    \single x6, [x9, #104]
    \pair q0, q1, [x9, #112]
    \pair q2, q3, [x9, #144]
    \pair q4, q5, [x9, #176]
    \pair q6, q7, [x9, #208]
    \pair q8, q9, [x9, #240]
    \pair q10, q11, [x9, #272]
    \pair q12, q13, [x9, #304]
    \pair q14, q15, [x9, #336]
    \pair q16, q17, [x9, #368]
    \pair q18, q19, [x9, #400]
    \pair q20, q21, [x9, #432]
    \pair q22, q23, [x9, #464]
    \pair q24, q25, [x9, #496]
    \pair q26, q27, [x9, #528]
    \pair q28, q29, [x9, #560]
    \pair q30, q31, [x9, #592]
.endm

.macro caller op
    \op x19, x20, [sp, #0]
    \op x21, x22, [sp, #16]
    \op x23, x24, [sp, #32]
    \op x25, x26, [sp, #48]
    \op x27, x28, [sp, #64]
    \op x29, x30, [sp, #80]
    \op q8, q9, [sp, #96]
    \op q10, q11, [sp, #128]
    \op q12, q13, [sp, #160]
    \op q14, q15, [sp, #192]
.endm

.global move_registers
.type move_registers, %function
move_registers:
    sub sp, sp, #272
    caller stp
    mrs x4, tpidr_el0
    mrs x5, fpcr
    mrs x6, fpsr
    stp x4, x5, [sp, #224]
    str x6, [sp, #240]
    stp x1, x3, [sp, #248]         /* output and getcpu destination */

    mov x9, x0
    transfer ldp, ldr
    msr tpidr_el0, x4
    msr fpcr, x5
    msr fpsr, x6

    mov x0, #0
    mov x1, #8
    mov x8, #122                   /* sched_setaffinity(0, 8, x2) */
    svc #0
    cbnz x0, restore
    mov x8, #124                   /* sched_yield */
    svc #0
    cbnz x0, restore
    ldr x0, [sp, #256]
    mov x1, #0
    mov x2, #0
    mov x8, #168                   /* getcpu */
    svc #0
    cbnz x0, restore

    mov x7, #0x180000
1:  subs x7, x7, #1
    b.ne 1b
    ldr x9, [sp, #248]
    mrs x4, tpidr_el0
    mrs x5, fpcr
    mrs x6, fpsr
    transfer stp, str

restore:
    ldp x4, x5, [sp, #224]
    ldr x6, [sp, #240]
    msr tpidr_el0, x4
    msr fpcr, x5
    msr fpsr, x6
    caller ldp
    add sp, sp, #272
    ret
.size move_registers, .-move_registers
