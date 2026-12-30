/* SPDX-License-Identifier: MIT */
/* Linux AArch64 raw syscall cases. argv[1] is one ASCII digit. */
.text
.global _start
_start:
    ldr x0, [sp]
    cmp x0, #2
    b.ne failed
    ldr x0, [sp, #16]
    ldrb w0, [x0]
    cmp w0, #'0'
    b.eq static_entry
    cmp w0, #'1'
    b.eq bad_fd
    cmp w0, #'2'
    b.eq bad_range
    cmp w0, #'3'
    b.eq unknown_number
    cmp w0, #'4'
    b.eq deferred_call
    b failed

static_entry:
    mov x0, sp
    tst x0, #15
    b.ne failed
    adr x0, initialized
    ldr x0, [x0]
    cmp x0, #0x42
    b.ne failed
    adr x0, zero_fill
    ldr x0, [x0]
    cbnz x0, failed
    b passed

bad_fd:
    mov x0, #99
    adr x1, initialized
    mov x2, #1
    mov x8, #64 /* write */
    svc #0
    cmn x0, #9 /* EBADF */
    b.ne failed
    b passed

bad_range:
    mov x0, #1
    mov x1, #0
    mov x2, #1
    mov x8, #64 /* write */
    svc #0
    cmn x0, #14 /* EFAULT */
    b.ne failed
    b passed

unknown_number:
    mov x8, #0x3fffffff
    svc #0
    cmn x0, #38 /* ENOSYS */
    b.ne failed
    b passed

deferred_call:
    adr x0, initialized
    mov x1, #0
    mov x2, #0
    mov x8, #168 /* getcpu */
    svc #0
    cbz x0, passed
    cmn x0, #38 /* ENOSYS */
    b.ne failed
    adr x0, initialized
    ldr x0, [x0]
    cmp x0, #0x42
    b.ne failed
    mov x0, #77 /* explicit policy rejection with untouched buffer */
    b exit

failed:
    mov x0, #1
    b exit
passed:
    mov x0, #0
exit:
    mov x8, #93
    svc #0
    brk #0

.data
.balign 8
initialized:
    .quad 0x42
.bss
.balign 8
zero_fill:
    .skip 8
