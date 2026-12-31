/* SPDX-License-Identifier: MIT */
/* Native Linux x86-64 syscall cases selected by argv[1]. */
.text
.global _start
.type _start, @function
_start:
    cmpq $2, (%rsp)
    jne failed
    mov 16(%rsp), %rax
    movzbl (%rax), %eax
    cmp $'0', %eax
    je static_entry
    cmp $'1', %eax
    je bad_fd
    cmp $'2', %eax
    je bad_range
    cmp $'3', %eax
    je unknown_number
    cmp $'4', %eax
    je deferred_call
    jmp failed

static_entry:
    test $15, %rsp
    jne failed
    cmpq $0x42, initialized(%rip)
    jne failed
    cmpq $0, zero_fill(%rip)
    jne failed
    jmp passed

bad_fd:
    mov $99, %edi
    lea initialized(%rip), %rsi
    mov $1, %edx
    mov $1, %eax                 /* write */
    syscall
    cmp $-9, %rax                /* EBADF */
    jne failed
    jmp passed

bad_range:
    mov $1, %edi
    xor %esi, %esi
    mov $1, %edx
    mov $1, %eax                 /* write */
    syscall
    cmp $-14, %rax               /* EFAULT */
    jne failed
    jmp passed

unknown_number:
    mov $0x3fffffff, %eax
    syscall
    cmp $-38, %rax               /* ENOSYS */
    jne failed
    jmp passed

deferred_call:
    lea initialized(%rip), %rdi
    xor %esi, %esi
    xor %edx, %edx
    mov $309, %eax               /* getcpu */
    syscall
    test %rax, %rax
    je passed
    cmp $-38, %rax               /* ENOSYS */
    jne failed
    cmpq $0x42, initialized(%rip)
    jne failed
    mov $77, %edi                /* explicit rejection with untouched buffer */
    jmp exit

failed:
    mov $1, %edi
    jmp exit
passed:
    xor %edi, %edi
exit:
    mov $60, %eax                /* exit */
    syscall
    ud2
.size _start, . - _start

.data
.p2align 3
initialized:
    .quad 0x42
.bss
.p2align 3
zero_fill:
    .zero 8
.section .note.GNU-stack,"",@progbits
