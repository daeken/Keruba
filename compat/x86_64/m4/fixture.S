/* SPDX-License-Identifier: MIT */
/* Native x86-64 counterpart of the project's frozen M3 write/exit probe. */
.text
.global _start
.type _start, @function
_start:
    mov $1, %edi
    lea payload(%rip), %rsi
    mov $11, %edx
    mov $1, %eax                 /* write */
    syscall
    mov $40, %edi
    cmp $11, %rax
    jne 1f
    mov $42, %edi
1:  mov $60, %eax                /* exit */
    syscall
    ud2
.size _start, . - _start

.section .rodata
payload:
    .ascii "KERUBA M3\000\n"
.section .note.GNU-stack,"",@progbits
