// SPDX-License-Identifier: MIT
.text
.global _start
.type _start,%function
_start:
    mov x0, sp
    bl probe_start
    brk #0
