/* SPDX-License-Identifier: MIT */
.text
.global _start
.type _start, @function
_start:
    xor %ebp, %ebp
    and $-16, %rsp
    call collector_main
    ud2
.size _start, . - _start
.section .note.GNU-stack,"",@progbits
