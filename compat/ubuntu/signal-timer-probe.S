// SPDX-License-Identifier: MIT
// Native AArch64 Linux ABI probe. See events-check.py to run it.
.macro call num
    mov x8, #\num
    svc #0
.endm
.macro check_zero
    cbnz x0, fail
.endm
.macro check_nonnegative
    tbnz x0, #63, fail
.endm
.macro check_equals number
    cmp x0, #\number
    b.ne fail
.endm
.macro interest_set fd, metadata
    mov x0, x21
    mov x1, #1
    mov x2, \fd
    adr x3, \metadata
    call 21
    check_zero
.endm
.macro wait_for_event tag, mask=1
    mov x0, x21
    adr x1, event
    mov x2, #1
    adr x3, timeout
    mov x4, #0
    mov x5, #8
    call 441
    check_equals 1
    adr x9, event
    ldr w10, [x9]
    cmp w10, #\mask
    b.ne fail
    ldr x10, [x9, #8]
    mov x11, #\tag
    cmp x10, x11
    b.ne fail
.endm
.macro wait_pidfd
    mov x0, #3
    mov x1, x26
    adr x2, child_info
    mov x4, #0
    call 95
.endm
.macro check_child_info
    adr x9, child_info
    ldr w10, [x9]
    cmp w10, #17
    b.ne fail
    ldr w10, [x9, #8]
    cmp w10, #1
    b.ne fail
    ldr w10, [x9, #16]
    cmp w10, w22
    b.ne fail
    ldr w10, [x9, #24]
    cmp w10, #37
    b.ne fail
.endm

.section .text
.global _start
_start:
    mov x25, #65
    mov x0, #0
    adr x1, mask
    mov x2, #0
    mov x3, #8
    call 135
    check_zero
    mov x0, #-1
    adr x1, mask
    mov x2, #8
    mov x3, #0
    call 74
    check_nonnegative
    mov x19, x0

    mov x25, #66
    mov x0, #0
    call 20
    check_nonnegative
    mov x21, x0
    interest_set x19, signal_interest

    mov x25, #67
    mov x0, #17
    mov x1, #0
    mov x2, #0
    mov x3, #0
    mov x4, #0
    call 220
    check_nonnegative
    cbz x0, child
    mov x22, x0

    mov x25, #68
    wait_for_event 1717
    mov x0, x19
    adr x1, signal_info
    mov x2, #128
    call 63
    check_equals 128
    adr x9, signal_info
    ldr w10, [x9]
    cmp w10, #17
    b.ne fail
    ldr w10, [x9, #8]
    cmp w10, #1
    b.ne fail
    ldr w10, [x9, #12]
    cmp w10, w22
    b.ne fail
    ldr w10, [x9, #40]
    cmp w10, #37
    b.ne fail

    mov x25, #69
    mov x0, x22
    mov x1, #0x800
    call 434
    check_nonnegative
    mov x26, x0
    mov x1, #0
    mov x2, #0
    mov x3, #0
    call 424
    check_zero
    interest_set x26, pid_interest
    wait_for_event 434, 0x41

    // WEXITED | WNOWAIT reports the child without consuming its exit.
    mov x3, #4
    movk x3, #0x100, lsl #16
    wait_pidfd
    check_zero
    check_child_info
    mov x3, #4
    wait_pidfd
    check_zero
    check_child_info

    // The handle stays pollable after reap; it cannot address a task anymore.
    mov x25, #73
    mov x3, #4
    wait_pidfd
    cmn x0, #10
    b.ne fail
    wait_for_event 434, 0x51
    mov x0, x26
    mov x1, #0
    mov x2, #0
    mov x3, #0
    call 424
    cmn x0, #3
    b.ne fail
    mov x0, x26
    call 57
    check_zero

    mov x25, #70
    mov x0, #1
    mov x1, #0
    call 85
    check_nonnegative
    mov x23, x0
    call 23
    check_nonnegative
    mov x24, x0
    interest_set x23, timer_interest
    mov x0, x24
    mov x1, #0
    adr x2, arm_timer
    adr x3, previous
    call 86
    check_zero
    adr x9, previous
    ldp x10, x11, [x9]
    orr x10, x10, x11
    ldp x11, x12, [x9, #16]
    orr x11, x11, x12
    orr x10, x10, x11
    cbnz x10, fail

    mov x25, #71
    wait_for_event 8585
    mov x0, x24
    adr x1, counter
    mov x2, #8
    call 63
    check_equals 8
    adr x9, counter
    ldr x10, [x9]
    cbz x10, fail

    mov x25, #72
    mov x0, x23
    adr x1, current
    call 87
    check_zero
    adr x9, current
    ldr x10, [x9, #8]
    adr x9, arm_timer
    ldr x11, [x9, #8]
    cmp x10, x11
    b.ne fail

    mov x0, #1
    adr x1, success
    mov x2, #success_size
    call 64
    b stop

child:
    adr x0, child_delay
    mov x1, #0
    call 101
    cbnz x0, child_fail
    mov x0, #37
    call 93
child_fail:
    mov x0, #1
    call 93
    b .

fail:
    adr x1, failure
    adr x9, fail_code
    strb w25, [x9]
    mov x0, #1
    mov x2, #failure_size
    call 64
stop:
    movz x0, #0xdead
    movk x0, #0xfee1, lsl #16
    movz x1, #0x1969
    movk x1, #0x2812, lsl #16
    movz x2, #0xfedc
    movk x2, #0x4321, lsl #16
    mov x3, #0
    call 142
    b .

.section .rodata
.balign 8
mask:
    .quad 65536
signal_interest:
    .quad 0x80000001, 1717
timer_interest:
    .quad 0x80000001, 8585
pid_interest:
    .quad 0x80000041, 434
child_delay:
    .quad 0, 20000000
arm_timer:
    .quad 0, 10000000, 0, 20000000
timeout:
    .quad 2, 0
success:
    .ascii "KERUBA-SIGNAL-TIMER-PASS SIGCHLD epoll timerfd dup pidfd\n"
.equ success_size, . - success

.section .data
.balign 8
event:
    .quad 0, 0
signal_info:
    .zero 128
previous:
    .zero 32
current:
    .zero 32
counter:
    .quad 0
child_info:
    .zero 128
failure:
    .ascii "KERUBA-SIGNAL-TIMER-FAIL "
fail_code:
    .ascii "?\n"
.equ failure_size, . - failure
