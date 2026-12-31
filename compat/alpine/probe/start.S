// SPDX-License-Identifier: MIT
.text
.global _start
#if defined(__x86_64__)
.type _start,@function
_start:
    mov %rsp, %rdi
    and $-16, %rsp
    xor %ebp, %ebp
    call probe_start
    ud2
.size _start, . - _start
.section .note.GNU-stack,"",@progbits
#else
.type _start,%function
_start:
    mov x0, sp
    bl probe_start
    brk #0
#endif
