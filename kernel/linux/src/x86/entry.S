/* System V call from Rust, with IRQs masked. The only live continuation
 * held on the kernel stack is the caller's. GS selects the local CPU.
 * All user returns use IRETQ, including those from SYSCALL. */
.section .text,"ax"
.code64
.global enter_user
.type enter_user,@function
enter_user:
    pushq %rbp
    pushq %rbx
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    movq %rsp,%gs:0
    movq %rdi,%gs:8
    fxrstor64 320(%rdi)
    pushq $0x2b
    pushq 248(%rdi)
    pushq 264(%rdi)
    pushq $0x33
    pushq 256(%rdi)
    movq   0(%rdi),%rax
    movq  16(%rdi),%rsi
    movq  24(%rdi),%rdx
    movq  32(%rdi),%r10
    movq  40(%rdi),%r8
    movq  48(%rdi),%r9
    movq  56(%rdi),%rbx
    movq  64(%rdi),%rcx
    movq  72(%rdi),%r11
    movq  80(%rdi),%rbp
    movq  88(%rdi),%r12
    movq  96(%rdi),%r13
    movq 104(%rdi),%r14
    movq 112(%rdi),%r15
    movq   8(%rdi),%rdi
    swapgs
    iretq

/* SYSCALL leaves RSP unchanged, saves the next RIP in RCX and the
 * original RFLAGS in R11. FMASK has already disabled interrupts. */
.global syscall_entry
syscall_entry:
    swapgs
    movq %rsp,%gs:24
    movq %gs:16,%rsp
    pushq $0x2b
    pushq %gs:24
    pushq %r11
    pushq $0x33
    pushq %rcx
    pushq $0
    pushq $256
    jmp save_context

/* Each gate occupies exactly 16 bytes. Normalize the hardware error
 * code before distinguishing a user trap from a kernel interrupt. */
.balign 16
.global exception_gates
exception_gates:
    .set vec,0
    .rept 256
    .if vec != 8 && vec != 10 && vec != 11 && vec != 12 && vec != 13 && vec != 14 && vec != 17 && vec != 21 && vec != 29 && vec != 30
        pushq $0
    .endif
    pushq $vec
    jmp caught
    .balign 16,0x90
    .set vec,vec+1
    .endr

caught:
    testb $3,24(%rsp)
    jz in_kernel
    swapgs
save_context:
    cld
    pushq %rax
    movq %gs:8,%rax
    movq %rdi,  8(%rax)
    movq %rsi, 16(%rax)
    movq %rdx, 24(%rax)
    movq %r10, 32(%rax)
    movq %r8,  40(%rax)
    movq %r9,  48(%rax)
    movq %rbx, 56(%rax)
    movq %rcx, 64(%rax)
    movq %r11, 72(%rax)
    movq %rbp, 80(%rax)
    movq %r12, 88(%rax)
    movq %r13, 96(%rax)
    movq %r14,104(%rax)
    movq %r15,112(%rax)
    fxsave64 320(%rax)
    popq (%rax)
    popq 296(%rax)
    popq 128(%rax)
    popq 256(%rax)
    addq $8,%rsp
    popq 264(%rax)
    popq 248(%rax)
    movq %cr2,%rdx
    movq %rdx,304(%rax)
    movq %gs:0,%rsp
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbx
    popq %rbp
    retq

in_kernel:
    cmpq $255,(%rsp)
    je kernel_return
    cmpq $32,(%rsp)                /* local timer */
    je idle_ack
    cmpq $33,(%rsp)                /* worker wakeup */
    jne fatal_trap
idle_ack:
    pushq %rax
    movl $0xfee000b0,%eax
    movl $0,(%rax)
    popq %rax
kernel_return:
    addq $16,%rsp
    iretq
fatal_trap:
    cld
    movq 0(%rsp),%rdi
    movq 8(%rsp),%rsi
    movq 16(%rsp),%rdx
    movq %cr2,%rcx
    andq $-16,%rsp
    call kernel_trap
    ud2
