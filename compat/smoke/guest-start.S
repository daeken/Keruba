/* SPDX-License-Identifier: MIT */
.text
.global _start
_start:
    ldr x0, [sp]
    add x1, sp, #8
    bl guest_main
    mov x8, #93
    svc #0
1:  b 1b
