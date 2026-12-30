/* SPDX-License-Identifier: MIT */
.text
.global _start
_start:
    mov x29, xzr
    mov x30, xzr
    bl init_main
    brk #0
