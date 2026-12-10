/*
 * Keruba M2b activation-only entry (private; nothing here is shared with M1,
 * the M2 entry probe or the authority/planner crates).
 *
 * Execution order, all fixed and auditable:
 *   1. mask DAIF, then cold entry checks (EL1h, full affinity 0, exact A72
 *      MIDR/MMFR0 fields, SCTLR M/C/I/EE clear, masked DAIF, no stack yet)
 *   2. install and read back VBAR_EL1
 *   3. the one permitted pre-M GIC access: GICR_CTLR.EnableLPIs == 0
 *   4. fixed stack, explicit BSS initialization
 *   5. Rust preflight: linked bounds, the linked descriptor, the fixed table
 *      description, arena write and full 16-page readback
 *   6. cache maintenance, MAIR/TCR/TTBR programming and readback at M=0
 *   7. TLBI VMALLE1, then one SCTLR_EL1 MSR immediately followed by ISB
 *   8. post-M MRS, RO/stack/data/BSS observations and the 7-page table scan
 *   9. private PL011 programming, the exact 21-byte marker, DSB, zeroed x1-x3
 *      and the fixed PSCI SYSTEM_OFF `HVC`
 *  10. any failure, return or unexpected vector parks forever, stackless.
 */

    .section .m2b.boot, "ax", %progbits
    .balign 4
    .global _start
    .type   _start, %function
_start:
    /* 1. First safe privileged instruction: mask every interrupt source. */
    msr     daifset, #0xf
    isb

    /* Cold-entry checks. No stack or data stores have happened yet. */
    mrs     x0, currentel
    cmp     x0, #4                  /* CurrentEL == EL1 */
    b.ne    __m2b_park
    mrs     x0, spsel
    cmp     x0, #1                  /* already EL1h; never repair */
    b.ne    __m2b_park
    mrs     x0, mpidr_el1           /* Aff3:0 of the boot PE must be zero */
    ldr     x1, =0x000000ff00ffffff
    and     x0, x0, x1
    cbnz    x0, __m2b_park
    mrs     x0, daif                /* mask actually took */
    and     x0, x0, #0x3c0
    cmp     x0, #0x3c0
    b.ne    __m2b_park
    mrs     x0, midr_el1            /* reviewed Cortex-A72 MIDR */
    ldr     x1, =0x00000000410fd083
    cmp     x0, x1
    b.ne    __m2b_park
    mrs     x0, id_aa64mmfr0_el1    /* PARange == 4, TGran4 == 0 */
    ldr     x1, =0x00000000f000000f
    and     x0, x0, x1
    cmp     x0, #4
    b.ne    __m2b_park
    mrs     x0, sctlr_el1           /* MMU and caches really are off */
    ldr     x1, =0x0000000002001005 /* EE | I | C | M */
    tst     x0, x1
    b.ne    __m2b_park

    /* 2. Install the non-returning vector table and prove the write. */
    ldr     x0, =__m2b_vectors
    msr     vbar_el1, x0
    isb
    mrs     x1, vbar_el1
    cmp     x1, x0
    b.ne    __m2b_park

    /* 3. The sole GIC access in this image: one aligned 32-bit GICR_CTLR
     *    read at the fixed redistributor base. EnableLPIs (bit 0) must be
     *    clear. The read alone is not the LPI-exclusion argument. */
    ldr     x0, =0x00000000080a0000
    ldr     w1, [x0]
    tbnz    w1, #0, __m2b_park

    /* 4. Fixed 64 KiB stack; top is a link-time constant and one-past-end is
     *    never accessed. */
    ldr     x0, =__stack_top
    ldr     x1, =0x0000000040096000
    cmp     x0, x1
    b.ne    __m2b_park
    mov     sp, x0

    /* Explicit BSS initialization: RAM contents are not assumed. */
    ldr     x1, =__bss_start
    ldr     x2, =__bss_end
    tst     x1, #7
    b.ne    __m2b_park
    tst     x2, #7
    b.ne    __m2b_park
    cmp     x1, x2
    b.hi    __m2b_park
    /* Exact pre-store bound, before the first BSS write: the zero range must
     * lie inside the writable image page below the stack. The linker ASSERTS
     * and the static check already fix these addresses; this makes the
     * runtime claim true in the order it is made. */
    ldr     x3, =0x0000000040085008
    cmp     x1, x3
    b.lo    __m2b_park
    ldr     x3, =0x0000000040086000
    cmp     x2, x3
    b.hi    __m2b_park
.Lbss_loop:
    cmp     x1, x2
    b.hs    .Lbss_done
    str     xzr, [x1], #8
    b       .Lbss_loop
.Lbss_done:
    dsb     sy
    isb

    /* 5. Rust preflight: linked bounds, linked descriptor and table
     *    description, table write, full 16-page arena readback. */
    bl      m2b_preflight
    cbnz    x0, __m2b_park

    /* 6. Premises for this maintenance: cold entry, non-cacheable pre-M
     *    stores and no stale valid data-cache lines for image or arena. */
    dsb     sy
    ic      iallu
    dsb     sy
    isb

    /* Program the one fixed stage-1 regime while M=0. */
    ldr     x0, =0x00000000000000ff
    msr     mair_el1, x0
    ldr     x0, =0x00000000b5993519
    msr     tcr_el1, x0
    ldr     x0, =0x0000000040200000
    msr     ttbr0_el1, x0
    msr     ttbr1_el1, xzr
    isb

    /* Read the actual settings back while translation is still off. */
    mrs     x1, mair_el1
    ldr     x0, =0x00000000000000ff
    cmp     x1, x0
    b.ne    __m2b_park
    mrs     x1, tcr_el1
    ldr     x0, =0x00000000b5993519
    cmp     x1, x0
    b.ne    __m2b_park
    mrs     x1, ttbr0_el1
    ldr     x0, =0x0000000040200000
    cmp     x1, x0
    b.ne    __m2b_park
    mrs     x1, ttbr1_el1
    cbnz    x1, __m2b_park

    /* 7. Discard every local EL1 translation and walk state. */
    dsb     sy
    tlbi    vmalle1
    dsb     sy
    isb

    /* Exactly one MSR enables the regime; the next instruction is ISB. */
    ldr     x0, =0x0000000030d8180d
    msr     sctlr_el1, x0
    isb

    /* 8. Actual post-M observations (MRS and real loads only). */
    mrs     x0, sctlr_el1
    ldr     x1, =0x0000000030d8180d
    cmp     x0, x1
    b.ne    __m2b_park
    mrs     x0, tcr_el1
    ldr     x1, =0x00000000b5993519
    cmp     x0, x1
    b.ne    __m2b_park
    mrs     x0, mair_el1
    ldr     x1, =0x00000000000000ff
    cmp     x0, x1
    b.ne    __m2b_park
    mrs     x0, ttbr0_el1
    ldr     x1, =0x0000000040200000
    cmp     x0, x1
    b.ne    __m2b_park
    mrs     x0, ttbr1_el1
    cbnz    x0, __m2b_park
    mrs     x0, vbar_el1
    ldr     x1, =0x0000000040081000
    cmp     x0, x1
    b.ne    __m2b_park
    mrs     x0, currentel
    cmp     x0, #4
    b.ne    __m2b_park
    mrs     x0, spsel
    cmp     x0, #1
    b.ne    __m2b_park
    mrs     x0, daif
    and     x0, x0, #0x3c0
    cmp     x0, #0x3c0
    b.ne    __m2b_park

    /* RO observation: the descriptor magic through the RO mapping. */
    ldr     x0, =0x0000000040084000
    ldr     x1, [x0]
    ldr     x2, =0x534442324d42524b   /* "KRBM2BDS" little-endian */
    cmp     x1, x2
    b.ne    __m2b_park

    /* Stack observation: push, load back, compare, pop. */
    ldr     x0, =0xa5a5a5a5a5a5a5a5
    str     x0, [sp, #-16]!
    ldr     x1, [sp]
    cmp     x0, x1
    b.ne    __m2b_park
    add     sp, sp, #16

    /* Table observation: scan only the seven active pages, through their RW
     * mapping, against the fixed linked description. */
    ldr     x0, =0x0000000040200000
    ldr     x1, =0x0000000000007000
    ldr     x2, =M2B_TABLE_ENTRIES
    mov     x3, #36
    bl      m2b_scan
    cbnz    x0, __m2b_park

    /* RW data and BSS observations. */
    ldr     x0, =M2B_DATA_WORD
    ldr     x1, [x0]
    ldr     x2, =0x415441445f42324d   /* "M2B_DATA" little-endian */
    cmp     x1, x2
    b.ne    __m2b_park
    ldr     x0, =M2B_BSS_WORDS
    mov     x1, #8
.Lbss_check:
    ldr     x2, [x0], #8
    cbnz    x2, __m2b_park
    subs    x1, x1, #1
    b.ne    .Lbss_check

    /* 9. Only after every post-M check: program the private PL011 with all
     *    interrupt sources masked. No DMA, no IRQ enable. */
    ldr     x0, =0x0000000009000000
    str     wzr, [x0, #0x30]        /* CR = 0 */
    mov     w1, #0x7ff
    str     w1, [x0, #0x44]         /* ICR: clear all */
    str     wzr, [x0, #0x38]        /* IMSC = 0 */
    mov     w1, #13
    str     w1, [x0, #0x24]         /* IBRD 24 MHz / 115200 */
    mov     w1, #1
    str     w1, [x0, #0x28]         /* FBRD */
    mov     w1, #0x70
    str     w1, [x0, #0x2c]         /* LCR_H: 8N1, FIFOs */
    mov     w1, #0x301
    str     w1, [x0, #0x30]         /* CR: UARTEN | TXE | RXE */

    /* Emit exactly the 21-byte marker with a bounded TXFF wait. */
    ldr     x4, =0x0000000009000000
    ldr     x5, =__m2b_marker
    mov     x6, #21
    ldr     x10, =0x00000000000f4240 /* 1,000,000 spin bound */
.Lemit_loop:
    cbz     x6, .Lemit_done
    ldrb    w7, [x5], #1
    mov     x8, #0
.Lemit_wait:
    ldr     w9, [x4, #0x18]         /* FR */
    tbnz    w9, #5, .Lemit_full    /* TXFF */
    str     w7, [x4]                /* DR */
    sub     x6, x6, #1
    b       .Lemit_loop
.Lemit_full:
    add     x8, x8, #1
    cmp     x8, x10
    b.hs    __m2b_park              /* explicit failure, never a silent drop */
    b       .Lemit_wait
.Lemit_done:
    /* Clear the unused PSCI argument registers: x1 still holds the UART CR
     * value (0x301) and x3 the scan entry count. SYSTEM_OFF ignores them on
     * this pin, but the conduit contract gets a defined argument set, not
     * whatever the reviewed path happened to leave there. */
    mov     x1, #0
    mov     x2, #0
    mov     x3, #0
    dsb     sy
    /* Fixed PSCI SYSTEM_OFF over the HVC conduit; a return parks. */
    ldr     x0, =0x0000000084000008
    hvc     #0
    b       __m2b_park

    .size   _start, . - _start

/* Terminal park: stackless, MMIO-free, silent. */
    .global __m2b_park
    .type   __m2b_park, %function
__m2b_park:
    wfe
    b       __m2b_park
    .size   __m2b_park, . - __m2b_park

/* 16 AArch64 vector entries, 0x80 bytes apart, each a direct branch to the
 * terminal park. No state is saved and no entry can return. */
    .section .m2b.vectors, "ax", %progbits
    .balign 0x800
    .global __m2b_vectors
    .type   __m2b_vectors, %object
__m2b_vectors:
    .rept 16
    b       __m2b_park
    .space  0x7c, 0
    .endr
    .if (. - __m2b_vectors) != 0x800
    .error  "M2b: vector table must be exactly 16 * 0x80 bytes"
    .endif
    .size   __m2b_vectors, . - __m2b_vectors

/* Pre-M table writer: zero all 8192 arena words, then apply the fixed
 * description. x0 = entries, x1 = count. Preserves nothing beyond AAPCS. */
    .section .text.m2b, "ax", %progbits
    .balign 4
    .global m2b_write_tables
    .type   m2b_write_tables, %function
m2b_write_tables:
    ldr     x9, =0x0000000040200000
    mov     x2, #8192
.Lwt_zero:
    str     xzr, [x9], #8
    subs    x2, x2, #1
    b.ne    .Lwt_zero

    ldr     x9, =0x0000000040200000
    mov     x2, #0
.Lwt_entries:
    cmp     x2, x1
    b.hs    .Lwt_done
    add     x3, x0, x2, lsl #4
    ldr     w4, [x3]
    ldr     x5, [x3, #8]
    add     x6, x9, x4
    str     x5, [x6]
    add     x2, x2, #1
    b       .Lwt_entries
.Lwt_done:
    ret
    .size   m2b_write_tables, . - m2b_write_tables

/* Fixed-description arena scanner. x0 = base, x1 = byte length,
 * x2 = entries, x3 = count. Returns 0 or 1. Contains loads only: it can run
 * both before and after translation is enabled and can never write the arena. */
    .global m2b_scan
    .type   m2b_scan, %function
m2b_scan:
    mov     x4, #0
    mov     x5, #0
.Lscan_loop:
    ldr     x6, [x0, x5]
    cmp     x4, x3
    b.hs    .Lscan_zero
    add     x7, x2, x4, lsl #4
    ldr     w8, [x7]
    cmp     x8, x5
    b.eq    .Lscan_take
    b.lo    .Lscan_fail
.Lscan_zero:
    cbnz    x6, .Lscan_fail
    b       .Lscan_next
.Lscan_take:
    ldr     x8, [x7, #8]
    cmp     x6, x8
    b.ne    .Lscan_fail
    add     x4, x4, #1
.Lscan_next:
    add     x5, x5, #8
    cmp     x5, x1
    b.lo    .Lscan_loop
    cmp     x4, x3
    b.ne    .Lscan_fail
    mov     x0, #0
    ret
.Lscan_fail:
    mov     x0, #1
    ret
    .size   m2b_scan, . - m2b_scan

/* The fixed marker: exactly 21 bytes, in the RO LOAD. */
    .section .m2b.ro, "a", %progbits
    .balign 8
    .global __m2b_marker
    .type   __m2b_marker, %object
__m2b_marker:
    .ascii  "M2B-ACTIVATE-ONLY OK\n"
    .if (. - __m2b_marker) != 21
    .error  "M2b: marker must be exactly 21 bytes"
    .endif
    .size   __m2b_marker, . - __m2b_marker