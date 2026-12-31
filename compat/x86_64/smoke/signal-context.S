/* SPDX-License-Identifier: MIT */
/* Native SIGUSR1 on an alternate stack, with and without SS_AUTODISARM. */

.equ GETPID, 39
.equ GETUID, 102
.equ KILL, 62
.equ SIGACTION, 13
.equ SIGPROCMASK, 14
.equ SIGRETURN, 15
.equ SIGALTSTACK, 131
.equ WRITE, 1
.equ EXIT, 60
.equ SIGUSR1, 10
.equ ORIGINAL_MASK, (1 << (12 - 1)) /* SIGUSR2 */
.equ ACTION_MASK, (1 << (14 - 1))   /* SIGALRM */
.equ HANDLER_MASK, ORIGINAL_MASK | ACTION_MASK | (1 << (SIGUSR1 - 1))
.equ SS_ONSTACK, 1
.equ SS_DISABLE, 2
.equ SS_AUTODISARM, 0x80000000
.equ ALT_SIZE, 65536
.equ X87_CONTROL, 0x077f
.equ MXCSR, 0x5f84

.text
.global _start
.type _start, @function
_start:
    mov $GETPID, %eax
    syscall
    test %rax, %rax
    jle .Lfail_setup
    mov %eax, .Lpid(%rip)
    mov $GETUID, %eax
    syscall
    test %rax, %rax
    js .Lfail_setup
    mov %eax, .Luid(%rip)

    mov $2, %edi                 /* SIG_SETMASK */
    lea .Loriginal_mask(%rip), %rsi
    xor %edx, %edx
    mov $8, %r10d
    mov $SIGPROCMASK, %eax
    syscall
    test %rax, %rax
    jne .Lfail_setup

    mov $SIGUSR1, %edi
    lea .Laction(%rip), %rsi
    xor %edx, %edx
    mov $8, %r10d
    mov $SIGACTION, %eax
    syscall
    test %rax, %rax
    jne .Lfail_setup

    call .Lrun_phase
    movl $SS_AUTODISARM, .Lstack+8(%rip)
    call .Lrun_phase

    mov $1, %edi
    lea .Lok(%rip), %rsi
    mov $.Lok_end-.Lok, %edx
    mov $WRITE, %eax
    syscall
    cmp $.Lok_end-.Lok, %rax
    jne .Lfail_output
    xor %edi, %edi
    jmp .Lexit
.size _start, .-_start

.macro query_altstack
    xor %edi, %edi
    lea .Lobserved_stack(%rip), %rsi
    mov $SIGALTSTACK, %eax
    syscall
    test %rax, %rax
    jne .Lfail_stack
.endm

.macro query_mask expected
    mov $2, %edi
    xor %esi, %esi
    lea .Lobserved_mask(%rip), %rdx
    mov $8, %r10d
    mov $SIGPROCMASK, %eax
    syscall
    test %rax, %rax
    jne .Lfail_mask
    cmpq $\expected, .Lobserved_mask(%rip)
    jne .Lfail_mask
.endm

.Lrun_phase:
    lea .Lstack(%rip), %rdi
    xor %esi, %esi
    mov $SIGALTSTACK, %eax
    syscall
    test %rax, %rax
    jne .Lfail_setup
    movl $0, .Lseen(%rip)

    fninit
    fldcw .Lx87_control(%rip)
    fldl .Lfp_values(%rip)
    fldl .Lfp_values+8(%rip)
    ldmxcsr .Lmxcsr(%rip)
    movdqa .Lxmm0(%rip), %xmm0
    movdqa .Lxmm15(%rip), %xmm15
    mov $0x12345678, %ebx
    mov $0x23456789, %r12d
    mov $0x3456789a, %r15d
    mov %rsp, .Linterrupted_sp(%rip)
    movq $0x456789ab, -8(%rsp)

    mov .Lpid(%rip), %edi
    mov $SIGUSR1, %esi
    mov $KILL, %eax
    syscall
.Lafter_kill:
    test %rax, %rax
    jne .Lfail_setup
    cmpl $1, .Lseen(%rip)
    jne .Lfail_info
    cmp .Linterrupted_sp(%rip), %rsp
    jne .Lfail_registers
    cmpq $0x456789ab, -8(%rsp)
    jne .Lfail_registers
    cmp $0x12345678, %rbx
    jne .Lfail_registers
    cmp $0x23456789, %r12
    jne .Lfail_registers
    cmp $0x3456789a, %r15
    jne .Lfail_registers

    stmxcsr .Lfp_observed(%rip)
    cmpl $MXCSR, .Lfp_observed(%rip)
    jne .Lfail_fp
    fnstcw .Lfp_observed(%rip)
    cmpw $X87_CONTROL, .Lfp_observed(%rip)
    jne .Lfail_fp
    fstpl .Lfp_observed(%rip)
    mov .Lfp_observed(%rip), %rax
    cmp .Lfp_values+8(%rip), %rax
    jne .Lfail_fp
    fstpl .Lfp_observed(%rip)
    mov .Lfp_observed(%rip), %rax
    cmp .Lfp_values(%rip), %rax
    jne .Lfail_fp
    pcmpeqb .Lxmm0(%rip), %xmm0
    pcmpeqb .Lxmm15(%rip), %xmm15
    pmovmskb %xmm0, %eax
    pmovmskb %xmm15, %edx
    and %edx, %eax
    cmp $0xffff, %eax
    jne .Lfail_fp

    query_mask ORIGINAL_MASK
    query_altstack
    mov .Lstack(%rip), %rax
    cmp %rax, .Lobserved_stack(%rip)
    jne .Lfail_stack
    mov .Lstack+8(%rip), %eax
    cmp %eax, .Lobserved_stack+8(%rip)
    jne .Lfail_stack
    cmpq $ALT_SIZE, .Lobserved_stack+16(%rip)
    jne .Lfail_stack
    ret

.type .Lhandler, @function
.Lhandler:
    cmp $SIGUSR1, %edi
    jne .Lfail_info
    cmpl $SIGUSR1, (%rsi)        /* si_signo */
    jne .Lfail_info
    cmpq $0, 4(%rsi)             /* si_errno and SI_USER */
    jne .Lfail_info
    mov .Lpid(%rip), %eax
    cmp %eax, 16(%rsi)           /* si_pid */
    jne .Lfail_info
    mov .Luid(%rip), %eax
    cmp %eax, 20(%rsi)           /* si_uid */
    jne .Lfail_info

    mov %rsp, %rax
    and $15, %eax
    cmp $8, %eax
    jne .Lfail_stack
    lea .Lalt_storage(%rip), %rax
    cmp %rax, %rsp
    jb .Lfail_stack
    lea .Lalt_end(%rip), %rax
    cmp %rax, %rsp
    jae .Lfail_stack

    mov .Lstack(%rip), %rax
    cmp %rax, 16(%rdx)           /* uc_stack.ss_sp */
    jne .Lfail_frame
    mov .Lstack+8(%rip), %eax
    cmp %eax, 24(%rdx)           /* uc_stack.ss_flags */
    jne .Lfail_frame
    cmpq $ALT_SIZE, 32(%rdx)     /* uc_stack.ss_size */
    jne .Lfail_frame
    cmpq $0x23456789, 72(%rdx)   /* uc_mcontext.gregs[REG_R12] */
    jne .Lfail_frame
    cmpq $0x12345678, 128(%rdx)  /* uc_mcontext.gregs[REG_RBX] */
    jne .Lfail_frame
    mov .Linterrupted_sp(%rip), %rax
    cmp %rax, 160(%rdx)          /* uc_mcontext.gregs[REG_RSP] */
    jne .Lfail_frame
    lea .Lafter_kill(%rip), %rax
    cmp %rax, 168(%rdx)          /* uc_mcontext.gregs[REG_RIP] */
    jne .Lfail_frame
    cmpq $ORIGINAL_MASK, 296(%rdx) /* uc_sigmask */
    jne .Lfail_frame
    mov 224(%rdx), %rax          /* uc_mcontext.fpregs */
    test %rax, %rax
    je .Lfail_frame
    test $15, %al
    jne .Lfail_frame
    cmpw $X87_CONTROL, (%rax)
    jne .Lfail_frame
    cmpl $MXCSR, 24(%rax)
    jne .Lfail_frame
    movdqu 160(%rax), %xmm0
    movdqu 400(%rax), %xmm15
    pcmpeqb .Lxmm0(%rip), %xmm0
    pcmpeqb .Lxmm15(%rip), %xmm15
    pmovmskb %xmm0, %eax
    pmovmskb %xmm15, %r8d
    and %r8d, %eax
    cmp $0xffff, %eax
    jne .Lfail_frame

    query_mask HANDLER_MASK
    query_altstack
    cmpl $SS_AUTODISARM, .Lstack+8(%rip)
    je .Lexpect_disarmed
    cmpl $SS_ONSTACK, .Lobserved_stack+8(%rip)
    jne .Lfail_stack
    mov .Lstack(%rip), %rax
    cmp %rax, .Lobserved_stack(%rip)
    jne .Lfail_stack
    cmpq $ALT_SIZE, .Lobserved_stack+16(%rip)
    jne .Lfail_stack
    jmp .Lclobber
.Lexpect_disarmed:
    cmpl $SS_DISABLE, .Lobserved_stack+8(%rip)
    jne .Lfail_stack
    cmpq $0, .Lobserved_stack(%rip)
    jne .Lfail_stack
    cmpq $0, .Lobserved_stack+16(%rip)
    jne .Lfail_stack
.Lclobber:
    incl .Lseen(%rip)
    xor %ebx, %ebx
    xor %r12d, %r12d
    xor %r15d, %r15d
    fninit
    ldmxcsr .Ldefault_mxcsr(%rip)
    pxor %xmm0, %xmm0
    pxor %xmm15, %xmm15
    ret
.size .Lhandler, .-.Lhandler

.type .Lrestorer, @function
.Lrestorer:
    mov $SIGRETURN, %eax
    syscall
    jmp .Lfail_frame
.size .Lrestorer, .-.Lrestorer

.Lfail_setup:     mov $1, %edi; jmp .Lexit
.Lfail_info:      mov $2, %edi; jmp .Lexit
.Lfail_stack:     mov $3, %edi; jmp .Lexit
.Lfail_frame:     mov $4, %edi; jmp .Lexit
.Lfail_mask:      mov $5, %edi; jmp .Lexit
.Lfail_registers: mov $6, %edi; jmp .Lexit
.Lfail_fp:        mov $7, %edi; jmp .Lexit
.Lfail_output:    mov $8, %edi
.Lexit:
    mov $EXIT, %eax
    syscall
    jmp .Lexit

.section .rodata
.p2align 4
.Lxmm0:    .quad 0x1122334455667788, 0x99aabbccddeeff00
.Lxmm15:   .quad 0xffeeddccbbaa9988, 0x7766554433221100
.Lfp_values:
    .quad 0x3ff8000000000000    /* 1.5 */
    .quad 0x4006000000000000    /* 2.75 */
.Lx87_control: .short X87_CONTROL
.p2align 2
.Lmxcsr: .long MXCSR
.Ldefault_mxcsr: .long 0x1f80
.p2align 3
.Loriginal_mask: .quad ORIGINAL_MASK
.Laction:
    .quad .Lhandler, 0x0c000004, .Lrestorer, ACTION_MASK /* SA_ONSTACK | SA_RESTORER | SA_SIGINFO */
.Lok: .ascii "signal-context-ok\n"
.Lok_end:

.data
.p2align 3
.Lstack: .quad .Lalt_storage, 0, ALT_SIZE

.bss
.p2align 3
.Linterrupted_sp: .skip 8
.Lobserved_mask:  .skip 8
.Lobserved_stack: .skip 24
.Lfp_observed:    .skip 8
.Lpid:            .skip 4
.Luid:            .skip 4
.Lseen:           .skip 4
.p2align 4
.Lalt_storage:    .skip ALT_SIZE
.Lalt_end:
.section .note.GNU-stack,"",@progbits
