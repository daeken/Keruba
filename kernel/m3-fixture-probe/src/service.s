/*
 * Keruba M3 fixture probe: the EL0 return leaf of the `service` slice.
 *
 * The capture body is unchanged in every build: it saves the 0x120-byte frame
 * on SP_EL1 and calls `m3f_lower_a64_stop`. In the stop builds that handler
 * never returns. In the service build it serves the fixture's `write`, writes
 * the return value into the frame's x0 slot and calls this leaf with the frame
 * address in x0; the instruction after the capture body's `bl` (the stackless
 * park) is therefore never reached, which is why the capture body itself needs
 * no service variant.
 *
 * extern "C" fn m3f_service_return(frame: *mut u64) -> !  (x0 = frame)
 *
 * What makes the return sound, stated as the contract this file implements:
 * the three special registers are written from the frame's own slots and read
 * back before the `eret` (the same self-check shape as `m3f_entry_self_check`);
 * every general register is restored from the frame, x9 last, so no live value
 * leaks into EL0; SP_EL1 is put back to the value it held before the exception
 * (`frame + 0x120`) so a second trap allocates its own frame at the same place;
 * and nothing else in the image writes ELR_EL1, SPSR_EL1, SP_EL0 or DAIF and
 * DAIF stays masked across the whole route, so no interrupt can interleave a
 * second frame. `scripts/m3_fixture_smoke.py` pins those properties.
 *
 * The refusal stubs are outside the leaf symbol, exactly like the transition
 * leaf's, so the leaf itself holds no branch into its own body.
 */

    .section .text, "ax", %progbits
    .balign 4
    .global m3f_service_return
    .type   m3f_service_return, %function
m3f_service_return:
    mov     x9, x0                   /* frame base */
    add     x12, x9, #0x120
    mov     sp, x12                  /* SP_EL1 back to its pre-exception value */
    ldr     x10, [x9, #0x100]
    msr     elr_el1, x10
    ldr     x10, [x9, #0x108]
    msr     spsr_el1, x10
    ldr     x10, [x9, #0xf8]
    msr     sp_el0, x10
    isb
    mrs     x11, elr_el1
    ldr     x12, [x9, #0x100]
    cmp     x11, x12
    b.ne    .Lm3fp_service_refused_elr
    mrs     x11, spsr_el1
    ldr     x12, [x9, #0x108]
    cmp     x11, x12
    b.ne    .Lm3fp_service_refused_spsr
    mrs     x11, sp_el0
    ldr     x12, [x9, #0xf8]
    cmp     x11, x12
    b.ne    .Lm3fp_service_refused_sp
    ldr     x0,  [x9, #0x00]
    ldr     x1,  [x9, #0x08]
    ldr     x2,  [x9, #0x10]
    ldr     x3,  [x9, #0x18]
    ldr     x4,  [x9, #0x20]
    ldr     x5,  [x9, #0x28]
    ldr     x6,  [x9, #0x30]
    ldr     x7,  [x9, #0x38]
    ldr     x8,  [x9, #0x40]
    ldr     x10, [x9, #0x50]
    ldr     x11, [x9, #0x58]
    ldr     x12, [x9, #0x60]
    ldr     x13, [x9, #0x68]
    ldr     x14, [x9, #0x70]
    ldr     x15, [x9, #0x78]
    ldr     x16, [x9, #0x80]
    ldr     x17, [x9, #0x88]
    ldr     x18, [x9, #0x90]
    ldr     x19, [x9, #0x98]
    ldr     x20, [x9, #0xa0]
    ldr     x21, [x9, #0xa8]
    ldr     x22, [x9, #0xb0]
    ldr     x23, [x9, #0xb8]
    ldr     x24, [x9, #0xc0]
    ldr     x25, [x9, #0xc8]
    ldr     x26, [x9, #0xd0]
    ldr     x27, [x9, #0xd8]
    ldr     x28, [x9, #0xe0]
    ldr     x29, [x9, #0xe8]
    ldr     x30, [x9, #0xf0]
    /* x9 last: SP_EL1 is already restored, so the frame is read through it. */
    ldr     x9,  [sp, #-0xd8]
    isb
    eret
    .size   m3f_service_return, . - m3f_service_return

.Lm3fp_service_refused_elr:
    mov     x0, #1
    b       m3f_service_refused
.Lm3fp_service_refused_spsr:
    mov     x0, #2
    b       m3f_service_refused
.Lm3fp_service_refused_sp:
    mov     x0, #3
    b       m3f_service_refused
