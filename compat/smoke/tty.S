/* SPDX-License-Identifier: MIT */
/* Linux AArch64 36-byte termios and winsize round trip. */
.macro addr reg, sym
    adrp \reg, \sym
    add \reg, \reg, :lo12:\sym
.endm
.text
.global _start
_start:
    addr x19, first
    mov x0, #0
    mov x1, #0x5401          /* TCGETS */
    mov x2, x19
    mov x8, #29
    svc #0
    cbnz x0, fail
    ldr w0, [x19, #4]
    mov w1, #5               /* OPOST | ONLCR */
    and w0, w0, w1
    cmp w0, #5
    b.ne fail
    ldr w0, [x19, #12]
    mov w1, #0xb             /* ISIG | ICANON | ECHO */
    and w0, w0, w1
    cmp w0, #0xb
    b.ne fail
    addr x20, modified
    mov x21, #0
copy:
    ldrb w0, [x19, x21]
    strb w0, [x20, x21]
    add x21, x21, #1
    cmp x21, #36
    b.ne copy
    ldr w0, [x20, #12]
    mov w1, #0xb
    bic w0, w0, w1
    str w0, [x20, #12]
    ldr w0, [x20, #4]
    bic w0, w0, #1
    str w0, [x20, #4]
    mov x0, #0
    mov x1, #0x5402          /* TCSETS */
    mov x2, x20
    mov x8, #29
    svc #0
    cbnz x0, fail
    mov x0, #0
    mov x1, #0x5401
    addr x2, observed
    mov x8, #29
    svc #0
    cbnz x0, fail
    addr x21, observed
    mov x22, #0
compare:
    ldrb w0, [x20, x22]
    ldrb w1, [x21, x22]
    cmp w0, w1
    b.ne fail
    add x22, x22, #1
    cmp x22, #36
    b.ne compare
    mov x0, #0
    mov x1, #0x5402
    mov x2, x19
    mov x8, #29
    svc #0
    cbnz x0, fail
    mov x0, #0
    mov x1, #0x5414          /* TIOCSWINSZ */
    addr x2, winsize
    mov x8, #29
    svc #0
    cbnz x0, fail
    mov x0, #0
    mov x1, #0x5413          /* TIOCGWINSZ */
    addr x2, observed
    mov x8, #29
    svc #0
    cbnz x0, fail
    addr x1, observed
    ldrh w2, [x1]
    cmp w2, #24
    b.ne fail
    ldrh w2, [x1, #2]
    cmp w2, #80
    b.ne fail
    mov x0, #1
    adr x1, ok
    mov x2, #7
    mov x8, #64
    svc #0
    cmp x0, #7
    b.ne fail
    mov x0, #0
    b exit_now
fail:
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
1:  b 1b
ok: .ascii "tty-ok\n"
.data
.balign 8
winsize: .hword 24, 80, 0, 0
.bss
.balign 8
first: .skip 40
modified: .skip 40
observed: .skip 40
