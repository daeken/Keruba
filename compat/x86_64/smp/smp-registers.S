/* SPDX-License-Identifier: MIT */
.text

.macro load_gpr offset, register
    mov \offset(%rdx), %\register
.endm
.macro save_gpr offset, register
    mov %\register, \offset(%rdx)
.endm
.macro transfer_gprs operation
    \operation 0, rbx
    \operation 8, rbp
    \operation 16, r8
    \operation 24, r9
    \operation 32, r10
    \operation 40, r12
    \operation 48, r13
    \operation 56, r14
    \operation 64, r15
.endm

.macro arch_prctl operation
    mov $\operation, %edi
    mov $158, %eax
    syscall
.endm

.global move_registers
.type move_registers, @function
move_registers:
    push %rbx
    push %rbp
    push %r12
    push %r13
    push %r14
    push %r15
    sub $584, %rsp                /* 64 bytes local, 512 bytes FP, align RSP */
    mov %rdi, (%rsp)              /* input */
    mov %rsi, 8(%rsp)             /* output */
    mov %rdx, 16(%rsp)            /* affinity mask */
    mov %rcx, 24(%rsp)            /* getcpu destination */
    fxsave64 64(%rsp)

    lea 32(%rsp), %rsi
    arch_prctl 0x1003             /* ARCH_GET_FS */
    test %rax, %rax
    jne .Ldone
    lea 40(%rsp), %rsi
    arch_prctl 0x1004             /* ARCH_GET_GS */
    test %rax, %rax
    jne .Ldone

    mov (%rsp), %rdx
    mov 72(%rdx), %rsi
    arch_prctl 0x1002             /* ARCH_SET_FS */
    test %rax, %rax
    jne .Lrestore
    mov 80(%rdx), %rsi
    arch_prctl 0x1001             /* ARCH_SET_GS */
    test %rax, %rax
    jne .Lrestore

    fninit
    fldcw 116(%rdx)
    fldl 104(%rdx)
    ldmxcsr 112(%rdx)
    transfer_gprs load_gpr
    .irp register,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    movdqu (128 + 16 * \register)(%rdx), %xmm\register
    .endr

    xor %edi, %edi
    mov $8, %esi
    mov 16(%rsp), %rdx
    mov $203, %eax                /* sched_setaffinity(0, 8, mask) */
    syscall
    test %rax, %rax
    jne .Lrestore
    mov $24, %eax                 /* sched_yield */
    syscall
    test %rax, %rax
    jne .Lrestore
    mov 24(%rsp), %rdi
    xor %esi, %esi
    xor %edx, %edx
    mov $309, %eax                /* getcpu */
    syscall
    test %rax, %rax
    jne .Lrestore

    mov $0x180000, %eax
.Lspin:
    dec %eax
    jnz .Lspin
    mov 8(%rsp), %rdx
    transfer_gprs save_gpr
    .irp register,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15
    movdqu %xmm\register, (128 + 16 * \register)(%rdx)
    .endr
    stmxcsr 112(%rdx)
    fnstcw 116(%rdx)
    fstpl 104(%rdx)
    mov %fs:0, %rax               /* Check accesses through the actual bases. */
    mov %rax, 88(%rdx)
    mov %gs:0, %rax
    mov %rax, 96(%rdx)
    lea 72(%rdx), %rsi
    arch_prctl 0x1003
    test %rax, %rax
    jne .Lrestore
    lea 80(%rdx), %rsi
    arch_prctl 0x1004

.Lrestore:
    mov %rax, 48(%rsp)
    mov 32(%rsp), %rsi
    arch_prctl 0x1002
    mov 40(%rsp), %rsi
    arch_prctl 0x1001
    mov 48(%rsp), %rax
.Ldone:
    fxrstor64 64(%rsp)
    add $584, %rsp
    pop %r15
    pop %r14
    pop %r13
    pop %r12
    pop %rbp
    pop %rbx
    ret
.size move_registers, .-move_registers
.section .note.GNU-stack,"",@progbits
