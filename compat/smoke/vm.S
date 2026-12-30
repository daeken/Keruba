/* SPDX-License-Identifier: MIT */
/* Anonymous mappings, permission changes, withdrawal, and zeroed reuse. */
.text
.global _start
_start:
    mov x0, #0
    mov x1, #8192
    mov x2, #3
    mov x3, #0x22              /* MAP_PRIVATE|MAP_ANONYMOUS */
    mov x4, #-1
    mov x5, #0
    mov x8, #222
    svc #0
    tbnz x0, #63, fail
    mov x19, x0
    ldr x1, [x19]
    cbnz x1, fail
    mov x1, #0x55
    str x1, [x19]
    add x20, x19, #4096
    mov x1, #0x77
    str x1, [x20]
    mov x0, x20
    mov x1, #4096
    mov x2, #0
    mov x8, #226              /* mprotect(PROT_NONE) */
    svc #0
    cbnz x0, fail
    mov x0, #1
    mov x1, x20
    mov x2, #1
    mov x8, #64
    svc #0
    cmn x0, #14
    b.ne fail
    mov x0, x20
    mov x1, #4096
    mov x2, #3
    mov x8, #226
    svc #0
    cbnz x0, fail
    ldr x1, [x20]
    cmp x1, #0x77
    b.ne fail
    ldr x1, [x19]
    cmp x1, #0x55
    b.ne fail
    mov x0, x19
    mov x1, #8192
    mov x8, #215              /* munmap */
    svc #0
    cbnz x0, fail
    mov x0, #1
    mov x1, x19
    mov x2, #1
    mov x8, #64
    svc #0
    cmn x0, #14
    b.ne fail
    mov x0, x19
    mov x1, #8192
    mov x2, #3
    mov x3, #0x32             /* fixed, private, anonymous */
    mov x4, #-1
    mov x5, #0
    mov x8, #222
    svc #0
    cmp x0, x19
    b.ne fail
    ldr x1, [x19]
    cbnz x1, fail
    ldr x1, [x20]
    cbnz x1, fail
    mov x0, x19
    mov x1, #8192
    mov x8, #215
    svc #0
    cbnz x0, fail
    mov x0, #1
    adr x1, ok
    mov x2, #6
    mov x8, #64
    svc #0
    cmp x0, #6
    b.ne fail
    mov x0, #0
    b exit_now
fail:
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
1:  b 1b
ok: .ascii "vm-ok\n"
