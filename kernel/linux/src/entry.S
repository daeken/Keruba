// Arm64 Image entry. x0 is the physical FDT pointer. No ELF loader,
// firmware or embedded initramfs. The size covers the zero-fill and stack.
.section .linux.head, "ax"
.if {xavier}
// Preserve x0 on both the CBoot entry and PSCI secondary paths.
.macro xavier_enter_el1
    cmp x1, #8
    b.ne 9f
    mrs x1, sctlr_el2
    tbnz x1, #0, 9f
    mov x1, #(1 << 31)          // HCR.RW = AArch64, no stage 2
    msr hcr_el2, x1
    isb
    mov x1, #3                   // EL1 physical counter and timer
    msr cnthctl_el2, x1
    msr cntvoff_el2, xzr
    msr cntp_ctl_el0, xzr
    msr cntv_ctl_el0, xzr
    msr cnthp_ctl_el2, xzr
    mov x1, #0x33ff              // CPTR_EL2 RES1, FP/SIMD available
    msr cptr_el2, x1
    msr hstr_el2, xzr
    msr mdcr_el2, xzr
    mrs x1, midr_el1
    msr vpidr_el2, x1
    mrs x1, mpidr_el1
    msr vmpidr_el2, x1
    movz x1, #0x30d0, lsl #16
    movk x1, #0x0800             // SCTLR_EL1 RES1, M/C/I clear
    msr sctlr_el1, x1
    mov x1, #0x3c5               // EL1h, DAIF masked
    msr spsr_el2, x1
    adr x1, .Lxavier_el1\@
    msr elr_el2, x1
    isb
    eret
.Lxavier_el1\@:
    mrs x1, CurrentEL
.endm
.endif

.global linux_start
linux_start:
    b   1f
    nop
    .quad 0x80000
    .quad __image_size
    .quad 2                 // little endian, 4 KiB pages, near RAM base
    .quad 0, 0, 0
    .word 0x644d5241
    .word 0
1:
    msr daifset, #15
    mrs x1, CurrentEL
    .if {xavier}
    xavier_enter_el1
    msr tpidr_el1, xzr
    .endif
    cmp x1, #4
    b.ne 9f
    mrs x1, mpidr_el1
    and x2, x1, #0xffffff
    ubfx x1, x1, #32, #8
    orr x1, x1, x2
    cbnz x1, 9f
    msr spsel, #1
    ldr x1, =__stack_top
    mov sp, x1
    ldr x1, =linux_vectors
    msr vbar_el1, x1
    isb
    ldr x1, =__bss_start
    ldr x2, =__bss_end
2:
    cmp x1, x2
    b.hs 3f
    stp xzr, xzr, [x1], #16
    b 2b
3:
    dsb sy
    bl linux_boot
9:
    wfe
    b 9b

.section .linux.vectors, "ax"
.balign 2048
.global linux_vectors
linux_vectors:
.macro fatal slot
    .balign 128
    mov x0, #\slot
    b fatal_exception
.endm
    fatal 0
    fatal 1
    fatal 2
    fatal 3
    fatal 4
    fatal 5
    fatal 6
    fatal 7
    .balign 128
    stp x0, x1, [sp, #-16]!
    mov x1, #0
    b save_user
    .balign 128
    stp x0, x1, [sp, #-16]!
    mov x1, #1
    b save_user
    fatal 10
    fatal 11
    fatal 12
    fatal 13
    fatal 14
    fatal 15
    .balign 128

.section .text
// PSCI CPU_ON supplies a context in x0. Reject a different physical
// CPU before touching a stack, the BSS, or any mailbox.
.balign 16
.global linux_secondary_start
linux_secondary_start:
    msr daifset, #15
    mrs x1, CurrentEL
    .if {xavier}
    cmp x1, #4
    b.eq .Lsecondary_el1
    xavier_enter_el1
.Lsecondary_el1:
    .endif
    cmp x1, #4
    b.ne 9f
    mrs x1, mpidr_el1
    ubfx x2, x1, #32, #8
    cbnz x2, 9f
    and x1, x1, #0xffffff
    .if {xavier}
    // CPU 0 packed the full expected affinity above the logical index.
    cmp x1, x0, lsr #8
    and x0, x0, #0xff
    .else
    cmp x1, x0
    .endif
    b.ne 9f
    cbz x0, 9f
    cmp x0, #{last_cpu}
    b.hi 9f
    .if {xavier}
    msr tpidr_el1, x0
    .endif
    msr spsel, #1
    ldr x1, =__secondary_stacks
    mov x2, #0x21
    lsl x2, x2, #12
    madd x1, x0, x2, x1
    mov sp, x1
    ldr x1, =linux_vectors
    msr vbar_el1, x1
    isb
    bl linux_secondary
9:
    wfe
    b 9b

fatal_exception:
    mrs x1, esr_el1
    mrs x2, elr_el1
    mrs x3, far_el1
    // A current-EL stack fault may have used up the kernel stack. Execution
    // is terminal, so restart on the reserved emergency top before reporting.
    .if {xavier}
    mrs x4, tpidr_el1
    .else
    mrs x4, mpidr_el1
    .endif
    and x4, x4, #{last_cpu}
    add x4, x4, #1
    ldr x5, =__emergency_stacks
    mov x6, #0x9000
    madd x4, x4, x6, x5
    mov sp, x4
    b linux_fatal

// enter_user(&mut Registers) returns only via one lower-EL synchronous
// exception or IRQ. SP_EL1 carries the private kernel continuation, including
// the save destination. No EL0 register supplies an address for the capture.
.arch armv8-a+simd
.global enter_user
.type enter_user,%function
enter_user:
    stp x29, x30, [sp, #-112]!
    stp x27, x28, [sp, #16]
    stp x25, x26, [sp, #32]
    stp x23, x24, [sp, #48]
    stp x21, x22, [sp, #64]
    stp x19, x20, [sp, #80]
    stp x0, x18, [sp, #96]

    ldp x1, x2, [x0, #248]
    msr sp_el0, x1
    msr elr_el1, x2
    ldp x1, x2, [x0, #264]
    msr spsr_el1, x1
    msr tpidr_el0, x2
    ldp x1, x2, [x0, #280]
    msr fpcr, x1
    msr fpsr, x2
    ldp q0, q1, [x0, #320]
    ldp q2, q3, [x0, #352]
    ldp q4, q5, [x0, #384]
    ldp q6, q7, [x0, #416]
    ldp q8, q9, [x0, #448]
    ldp q10, q11, [x0, #480]
    ldp q12, q13, [x0, #512]
    ldp q14, q15, [x0, #544]
    ldp q16, q17, [x0, #576]
    ldp q18, q19, [x0, #608]
    ldp q20, q21, [x0, #640]
    ldp q22, q23, [x0, #672]
    ldp q24, q25, [x0, #704]
    ldp q26, q27, [x0, #736]
    ldp q28, q29, [x0, #768]
    ldp q30, q31, [x0, #800]
    ldp x2, x3, [x0, #16]
    ldp x4, x5, [x0, #32]
    ldp x6, x7, [x0, #48]
    ldp x8, x9, [x0, #64]
    ldp x10, x11, [x0, #80]
    ldp x12, x13, [x0, #96]
    ldp x14, x15, [x0, #112]
    ldp x16, x17, [x0, #128]
    ldp x18, x19, [x0, #144]
    ldp x20, x21, [x0, #160]
    ldp x22, x23, [x0, #176]
    ldp x24, x25, [x0, #192]
    ldp x26, x27, [x0, #208]
    ldp x28, x29, [x0, #224]
    ldr x30, [x0, #240]
    ldp x0, x1, [x0]
    eret

save_user:
    ldr x0, [sp, #112]
    stp x2, x3, [x0, #16]
    stp x4, x5, [x0, #32]
    stp x6, x7, [x0, #48]
    stp x8, x9, [x0, #64]
    stp x10, x11, [x0, #80]
    stp x12, x13, [x0, #96]
    stp x14, x15, [x0, #112]
    stp x16, x17, [x0, #128]
    stp x18, x19, [x0, #144]
    stp x20, x21, [x0, #160]
    stp x22, x23, [x0, #176]
    stp x24, x25, [x0, #192]
    stp x26, x27, [x0, #208]
    stp x28, x29, [x0, #224]
    str x30, [x0, #240]
    ldp x2, x3, [sp], #16
    stp x2, x3, [x0]
    mrs x2, sp_el0
    mrs x3, elr_el1
    stp x2, x3, [x0, #248]
    mrs x2, spsr_el1
    mrs x3, tpidr_el0
    stp x2, x3, [x0, #264]
    mrs x2, fpcr
    mrs x3, fpsr
    stp x2, x3, [x0, #280]
    mrs x2, esr_el1
    mrs x3, far_el1
    stp x2, x3, [x0, #296]
    stp q0, q1, [x0, #320]
    stp q2, q3, [x0, #352]
    stp q4, q5, [x0, #384]
    stp q6, q7, [x0, #416]
    stp q8, q9, [x0, #448]
    stp q10, q11, [x0, #480]
    stp q12, q13, [x0, #512]
    stp q14, q15, [x0, #544]
    stp q16, q17, [x0, #576]
    stp q18, q19, [x0, #608]
    stp q20, q21, [x0, #640]
    stp q22, q23, [x0, #672]
    stp q24, q25, [x0, #704]
    stp q26, q27, [x0, #736]
    stp q28, q29, [x0, #768]
    stp q30, q31, [x0, #800]
    mov x0, x1
    ldr x18, [sp, #104]
    ldp x19, x20, [sp, #80]
    ldp x21, x22, [sp, #64]
    ldp x23, x24, [sp, #48]
    ldp x25, x26, [sp, #32]
    ldp x27, x28, [sp, #16]
    ldp x29, x30, [sp], #112
    ret
.size enter_user, .-enter_user
