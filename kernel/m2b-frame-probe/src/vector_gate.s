/*
 * The gate's register read, on the terminal path of the current-EL IRQ/FIQ rows.
 *
 * extern "C" fn __m2bv_gate_capture(group0: u64, out: *mut u64)
 *   x0 = 1 for a Group 0 (FIQ) row, 0 for a Group 1 (IRQ) row
 *   x1 = address of a three-word out buffer
 *
 * It captures the two PSTATE/return registers the exception entry froze and
 * then acknowledges the pending interrupt through the CPU interface, into
 * `out[0..3]` = (SPSR_EL1, ELR_EL1, INTID). The order matters: the two `mrs`
 * reads happen before the acknowledge, and nothing here reads or writes
 * ESR_EL1 or FAR_EL1: the architecture leaves ESR_EL1 UNKNOWN for IRQ and FIQ,
 * so no syndrome is defined for them. The
 * acknowledge is deliberate: the gate never returns to the interrupted
 * context, so leaving the INTID active would only hide a wrong acknowledge
 * behind a power-off. There is exactly one IAR read on any path.
 *
 * The whole function is pinned instruction for instruction by
 * `vector_gate_smoke.py`, which is the only way this block can change without
 * the gate failing.
 */

    .section .text, "ax", %progbits
    .balign 4
    .global __m2bv_gate_capture
    .type   __m2bv_gate_capture, %function
__m2bv_gate_capture:
    mrs     x2, spsr_el1
    str     x2, [x1]
    mrs     x2, elr_el1
    str     x2, [x1, #8]
    cbnz    x0, .Lm2bv_gate_group0
    mrs     x0, S3_0_C12_C12_0       /* ICC_IAR1_EL1: Group 1 acknowledge */
    b       .Lm2bv_gate_captured
.Lm2bv_gate_group0:
    mrs     x0, S3_0_C12_C8_0        /* ICC_IAR0_EL1: Group 0 acknowledge */
.Lm2bv_gate_captured:
    str     x0, [x1, #16]
    ret
    .size   __m2bv_gate_capture, . - __m2bv_gate_capture
