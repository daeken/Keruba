/* SPDX-License-Identifier: MIT */
/* Observe independent GPR, TLS, SIMD, MXCSR and x87 state after preemption. */
.text
.global run_child
.type run_child, @function
run_child:
    lea profile_one(%rip), %r14
    test %edi, %edi
    je 1f
    lea profile_two(%rip), %r14
1:  lea 48(%r14), %rsi           /* child-specific %fs:0 cookie */
    mov $0x1002, %edi            /* ARCH_SET_FS */
    mov $158, %eax               /* arch_prctl */
    syscall
    test %rax, %rax
    jne fail

    mov 0(%r14), %rbx
    mov 8(%r14), %rbp
    mov 16(%r14), %r8
    mov 24(%r14), %r9
    mov 32(%r14), %r12
    mov 40(%r14), %r13
    ldmxcsr 56(%r14)
    fninit
    fldcw 60(%r14)
    fld1
    cmpw $0x3000, 62(%r14)
    jne 2f
    fld1
2:  movdqa 64(%r14), %xmm0
    movdqa 80(%r14), %xmm15
    xor %r15d, %r15d
spin:
    inc %r15
    jmp spin                     /* syscall-free until the signal edits RIP */

after_spin:
    test %r15, %r15
    je fail
    cmpl $1, seen(%rip)
    jne fail
    cmp 0(%r14), %rbx
    jne fail
    cmp 8(%r14), %rbp
    jne fail
    cmp 16(%r14), %r8
    jne fail
    cmp 24(%r14), %r9
    jne fail
    cmp 32(%r14), %r12
    jne fail
    cmp 40(%r14), %r13
    jne fail
    mov %fs:0, %rax
    cmp 48(%r14), %rax
    jne fail
    stmxcsr -4(%rsp)
    mov -4(%rsp), %eax
    cmp 56(%r14), %eax
    jne fail
    fnstcw -4(%rsp)
    mov -4(%rsp), %ax
    cmp 60(%r14), %ax
    jne fail
    fnstsw %ax
    and $0x3800, %ax             /* x87 top-of-stack field */
    cmp 62(%r14), %ax
    jne fail
    pcmpeqb 64(%r14), %xmm0
    pcmpeqb 80(%r14), %xmm15
    pmovmskb %xmm0, %eax
    pmovmskb %xmm15, %edx
    and %edx, %eax
    cmp $0xffff, %eax
    jne fail
    xor %edi, %edi
    jmp exit_child
fail:
    mov $1, %edi
exit_child:
    mov $60, %eax                /* exit */
    syscall
    ud2
.size run_child, . - run_child

.global preempt_handler
.type preempt_handler, @function
preempt_handler:
    /* Linux x86-64 ucontext mcontext.gregs[REG_RIP] at offset 168. */
    lea after_spin(%rip), %rax
    mov %rax, 168(%rdx)
    incl seen(%rip)
    xor %ebx, %ebx
    xor %ebp, %ebp
    xor %r8d, %r8d
    xor %r9d, %r9d
    xor %r12d, %r12d
    xor %r13d, %r13d
    xor %r14d, %r14d
    xor %r15d, %r15d
    fninit
    ldmxcsr default_mxcsr(%rip)
    pxor %xmm0, %xmm0
    pxor %xmm15, %xmm15
    ret
.size preempt_handler, . - preempt_handler

.section .rodata
.p2align 4
profile_one:
    .quad 0x111, 0x222, 0x333, 0x444, 0x555, 0x666
    .quad 0x11778811
    .long 0x3f81
    .short 0x077f, 0x3800
    .fill 16, 1, 0x11
    .fill 16, 1, 0x33
profile_two:
    .quad 0x777, 0x888, 0x999, 0xaaa, 0xbbb, 0xccc
    .quad 0x22889922
    .long 0x5f82
    .short 0x0b7f, 0x3000
    .fill 16, 1, 0x22
    .fill 16, 1, 0x44
default_mxcsr:
    .long 0x1f80
.bss
.p2align 2
seen:
    .long 0
.section .note.GNU-stack,"",@progbits
