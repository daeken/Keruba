/* SPDX-License-Identifier: MIT */
.text
.global _start
.type _start, @function
_start:
    xor %ebp, %ebp
    mov (%rsp), %rdi
    lea 8(%rsp), %rsi
    and $-16, %rsp
    call guest_main
    mov %eax, %edi
    mov $60, %eax                /* exit */
    syscall
    ud2
.size _start, . - _start

.global smoke_sigreturn
.type smoke_sigreturn, @function
smoke_sigreturn:
    mov $15, %eax                /* rt_sigreturn */
    syscall
    ud2
.size smoke_sigreturn, . - smoke_sigreturn

.section .note.GNU-stack,"",@progbits
