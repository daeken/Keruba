/* SPDX-License-Identifier: MIT */
.text
.global signal_self
.type signal_self, @function
signal_self:
    push %rbx
    mov $0x234, %ebx
    movdqu sentinel(%rip), %xmm0
    mov $39, %eax                /* getpid */
    syscall
    mov %eax, %edi
    mov $10, %esi
    mov $62, %eax                /* kill(pid, SIGUSR1) */
    syscall
    test %rax, %rax
    jne 1f
    cmpl $1, seen(%rip)
    jne 1f
    cmp $0x234, %rbx
    jne 1f
    pcmpeqb sentinel(%rip), %xmm0
    pmovmskb %xmm0, %eax
    cmp $0xffff, %eax
    jne 1f
    xor %eax, %eax
    pop %rbx
    ret
1:  mov $1, %eax
    pop %rbx
    ret
.size signal_self, . - signal_self

.global smoke_signal_handler
.type smoke_signal_handler, @function
smoke_signal_handler:
    movl $1, seen(%rip)
    xor %ebx, %ebx
    pxor %xmm0, %xmm0
    ret
.size smoke_signal_handler, . - smoke_signal_handler

.section .rodata
.p2align 4
sentinel:
    .fill 16, 1, 0x5a
.bss
.p2align 2
seen:
    .long 0
.section .note.GNU-stack,"",@progbits
