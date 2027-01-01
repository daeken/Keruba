// Linux arm64 Image header consumed by CBoot. We do not use a Linux runtime.
.section .xavier.head, "ax"
.global _start
_start:
    b 1f
    nop
    .quad 0x80000
    .quad __image_size
    .quad 2                         // Little endian, 4 KiB, near the RAM base.
    .quad 0, 0, 0
    .word 0x644d5241
    .word 0
1:
    msr daifset, #15
    mrs x1, CurrentEL
    cmp x1, #8
    b.ne .Lpark
    mrs x1, sctlr_el2
    tst x1, #1
    b.ne .Lpark
    mrs x1, mpidr_el1
    and x2, x1, #0xffffff
    ubfx x1, x1, #32, #8
    orr x1, x1, x2
    cbnz x1, .Lpark
    msr spsel, #1
    adr x1, __stack_top
    mov sp, x1
    adr x1, _start
    // x0 is still the trusted firmware FDT pointer. x1 is our actual base.
    bl xavier_boot

.Lpark:
    wfe
    b .Lpark

.global reset_board
reset_board:
    dsb sy
    movz w0, #0x8400, lsl #16
    movk w0, #9                    // PSCI SYSTEM_RESET.
    mov x1, xzr
    mov x2, xzr
    mov x3, xzr
    smc #0
    b .Lpark
