/* SPDX-License-Identifier: MIT */
.text
.globl _start
.type _start, @function
_start:
    movq (%rsp), %rdi
    leaq 8(%rsp), %rsi
    andq $-16, %rsp
    xorl %ebp, %ebp
    call guest_main
    movl %eax, %edi
    movl $60, %eax
    syscall
    ud2
.size _start, . - _start

.section .note.GNU-stack,"",@progbits
