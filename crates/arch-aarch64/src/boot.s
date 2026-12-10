/*
 * Keruba M1 boot entry — AArch64, EL1, single core, QEMU `virt-10.0`.
 *
 * Reset state guaranteed by the boot contract (docs/boot-contract.md):
 *   - execution starts here at physical 0x4008_0000 with the MMU off,
 *   - the stack pointer, .bss contents, DAIF and SPSel are NOT defined,
 *   - no other code runs before this point, on any core.
 *
 * Nothing here may use floating point or SIMD (.s files never do).
 */

    .section .text.boot, "ax", %progbits
    .global  _start
    .type    _start, %function
_start:
    /* 1. Keep every interrupt masked for the whole of M1. */
    msr     daifset, #0xf
    isb

    /* 2. Only affinity 0 continues. `-smp 1` is a precondition of M1; this is
     *    a belt-and-braces park so a mislaunched image cannot run two CPUs
     *    through code that assumes otherwise. */
    mrs     x0, mpidr_el1
    and     x0, x0, #0xff
    cbnz    x0, .Lpark

    /* 3. Select SP_EL1 explicitly and install the boot stack. SPSel is
     *    undefined at reset, and M1 must never run on an undefined SP_EL0; the
     *    linker places __stack_top at the top of the 64 KiB stack inside the
     *    image, so this is a static, documented address. */
    msr     spsel, #1
    ldr     x1, =__stack_top
    mov     sp, x1

    /* 4. Zero .bss. RAM contents are not guaranteed and the linker script
     *    aligns both bounds to 8 bytes, so 8-byte stores cover it exactly. */
    ldr     x1, =__bss_start
    ldr     x2, =__bss_end
.Lbss:
    cmp     x1, x2
    b.hs    .Lbss_done
    str     xzr, [x1], #8
    b       .Lbss
.Lbss_done:
    dsb     sy
    isb

    /* 5. Enter the arch bootstrap step, which claims the console and calls the
     *    composition entry point. It diverges; falling through would be a bug,
     *    so the trap falls into the park loop. */
    bl      keruba_arch_entry

.Lpark:
    wfe
    b       .Lpark

    .size    _start, . - _start