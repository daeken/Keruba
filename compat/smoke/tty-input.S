/* SPDX-License-Identifier: MIT */
/* Canonical erase/CR translation and un-echoed raw VINTR byte. */
.macro addr reg, sym
    adrp \reg, \sym
    add \reg, \reg, :lo12:\sym
.endm
.text
.global _start
_start:
    mov x0, #1
    addr x1, ready
    mov x2, #10
    mov x8, #64
    svc #0
    cmp x0, #10
    b.ne fail
    mov x0, #0
    addr x1, buffer
    mov x2, #8
    mov x8, #63
    svc #0
    cmp x0, #3
    b.ne fail
    addr x1, buffer
    ldrb w2, [x1]
    cmp w2, #'a'
    b.ne fail
    ldrb w2, [x1, #1]
    cmp w2, #'c'
    b.ne fail
    ldrb w2, [x1, #2]
    cmp w2, #10
    b.ne fail
    mov x0, #0
    mov x1, #0x5401
    addr x2, old
    mov x8, #29
    svc #0
    cbnz x0, fail
    addr x19, old
    addr x20, raw
    mov x21, #0
copy:
    ldrb w0, [x19, x21]
    strb w0, [x20, x21]
    add x21, x21, #1
    cmp x21, #36
    b.ne copy
    ldr w0, [x20, #12]
    mov w1, #0xb
    bic w0, w0, w1           /* !ISIG | !ICANON | !ECHO */
    str w0, [x20, #12]
    mov w0, #2
    strb w0, [x20, #23]      /* VMIN */
    mov x0, #0
    mov x1, #0x5402
    mov x2, x20
    mov x8, #29
    svc #0
    cbnz x0, fail
    mov x0, #1
    addr x1, raw_ready
    mov x2, #10
    mov x8, #64
    svc #0
    cmp x0, #10
    b.ne fail
    mov x0, #0
    addr x1, buffer
    mov x2, #2
    mov x8, #63
    svc #0
    cmp x0, #2
    b.ne fail
    addr x1, buffer
    ldrb w2, [x1]
    cmp w2, #'Q'
    b.ne fail
    ldrb w2, [x1, #1]
    cmp w2, #3
    b.ne fail
    mov x0, #0
    mov x1, #0x5402
    mov x2, x19
    mov x8, #29
    svc #0
    cbnz x0, fail
    mov x0, #1
    addr x1, ok
    mov x2, #13
    mov x8, #64
    svc #0
    cmp x0, #13
    b.ne fail
    mov x0, #0
    b exit_now
fail:
    mov x0, #1
exit_now:
    mov x8, #93
    svc #0
1:  b 1b
ready: .ascii "TTY-READY\n"
raw_ready: .ascii "RAW-READY\n"
ok: .ascii "tty-input-ok\n"
.bss
.balign 8
old: .skip 40
raw: .skip 40
buffer: .skip 8
