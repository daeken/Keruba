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
    mov %rax, %rdi
    mov $60, %eax                 /* exit(guest_main(argc, argv)) */
    syscall
    ud2
.size _start, .-_start
.section .note.GNU-stack,"",@progbits
