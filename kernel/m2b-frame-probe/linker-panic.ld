/*
 * Keruba M2b terminal-slot panic image layout - AArch64, QEMU `virt-10.0`.
 *
 * Three static LOADs, identity PA = VA, page aligned:
 *
 *   R-X [0x4008_0000, 0x4008_8000)  8 pages: startup, vectors @0x4008_1000,
 *                                   text, literal pools
 *   R-- [0x4008_8000, 0x4008_c000)  4 pages: .rodata (the build marker)
 *   RW- [0x4008_c000, 0x4009_4000)  8 pages: .data + .bss
 *        [0x4009_3000, 0x4009_3120) the pinned exception record (NOLOAD)
 *        [0x4009_4000, 0x400a_4000) 64 KiB boot stack (NOLOAD)
 *
 * There is no tables arena and no fourth LOAD: this image never enables the
 * MMU. It exists to take one exception - an `svc #0` from EL1 with `SP_EL0`
 * selected - through the current-EL SP_EL0 synchronous slot at
 * `VBAR_EL1 + 0x000`, and to observe the terminal path from there.
 *
 * The RX window, the vector page, the record address and the stack geometry are
 * the same numbers as `linker.ld`, so the same 0x120-byte record section of
 * `vectors.s` lands where the clean image puts it, but this script is separate
 * and is not shared with the clean image: a change here cannot move that image.
 *
 * `_start` is the reviewed M1 startup assembly (`.text.boot`) and must be the
 * first byte of the image. Every fixed address below is asserted, so the
 * guest's checks and `crates/frame-pool/terminal_smoke.py` re-verify link-time
 * facts rather than conventions.
 */

ENTRY(_start)

PHDRS
{
    m2bfp_rx PT_LOAD FLAGS(5);     /* R+X */
    m2bfp_ro PT_LOAD FLAGS(4);     /* R   */
    m2bfp_rw PT_LOAD FLAGS(6);     /* R+W */
}

SECTIONS
{
    . = 0x0000000040080000;
    __image_start = .;

    .m2bfp_rx : {
        KEEP(*(.text.boot))
        . = ALIGN(0x1000);
        KEEP(*(.m2bf.vectors))
        *(.text .text.*)
        . = ALIGN(8);
        __m2bfp_rx_used_end = .;
        . = 0x0000000040088000;
    } :m2bfp_rx

    .m2bfp_ro : {
        . = ALIGN(0x1000);
        *(.rodata .rodata.*)
        . = ALIGN(8);
        __m2bfp_ro_used_end = .;
        . = 0x000000004008c000;
    } :m2bfp_ro

    .m2bfp_data : {
        *(.data .data.*)
        . = ALIGN(8);
        __m2bfp_data_end = .;
    } :m2bfp_rw

    .m2bfp_bss (NOLOAD) : {
        . = ALIGN(0x1000);
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
    } :m2bfp_rw

    /* The same pinned record as the clean image: `vectors.s` defines it, this
     * image never writes it (the terminal slot captures nothing), and the
     * runner pins its section type, address and size. Placing it keeps the two
     * images' envelopes comparable instead of letting it drift into .bss. */
    . = 0x0000000040093000;
    .m2bf_record (NOLOAD) : {
        __m2bf_record = .;
        KEEP(*(.m2bf.record))
        __m2bf_record_end = .;
    } :m2bfp_rw
    . = 0x0000000040094000;

    .m2bfp_stack (NOLOAD) : {
        __stack_bottom = .;
        . = 0x00000000400a4000;
        __stack_top = .;
        __image_end = .;
    } :m2bfp_rw

    /DISCARD/ : {
        *(.comment)
        *(.note .note.*)
        *(.eh_frame .eh_frame_hdr)
        *(.debug*)
        *(.llvm_addrsig)
        *(.ARM.exidx* .ARM.extab*)
        *(.dynamic .dynsym .dynstr .hash .gnu.hash .rela* .rel*)
        *(.interp)
    }

    ASSERT(_start == 0x0000000040080000, "M2b frame panic: _start must equal e_entry")
    ASSERT(__image_start == 0x0000000040080000, "M2b frame panic: image start")
    ASSERT(__m2bf_vectors == 0x0000000040081000, "M2b frame panic: vector table at 0x40081000")
    ASSERT(SIZEOF(.m2bfp_rx) == 0x8000, "M2b frame panic: RX LOAD must be 0x8000 bytes")
    ASSERT(__m2bfp_rx_used_end <= 0x0000000040088000, "M2b frame panic: RX overflow")
    ASSERT(SIZEOF(.m2bfp_ro) == 0x4000, "M2b frame panic: RO LOAD must be 0x4000 bytes")
    ASSERT(__m2bfp_ro_used_end <= 0x000000004008c000, "M2b frame panic: RO overflow")
    ASSERT(__m2bfp_data_end <= 0x0000000040094000, "M2b frame panic: data overflow")
    ASSERT(__bss_start >= 0x000000004008c000, "M2b frame panic: BSS outside the RW LOAD")
    ASSERT(__bss_end <= 0x0000000040093000, "M2b frame panic: BSS overlaps the exception record")
    ASSERT(__m2bf_record == 0x0000000040093000, "M2b frame panic: record at 0x40093000")
    ASSERT(SIZEOF(.m2bf_record) == 0x120, "M2b frame panic: record must be 0x120 bytes")
    ASSERT(__m2bf_record_end <= 0x0000000040094000, "M2b frame panic: record overlaps the stack")
    ASSERT(__stack_bottom == 0x0000000040094000, "M2b frame panic: stack bottom")
    ASSERT(__stack_top == 0x00000000400a4000, "M2b frame panic: stack top")
    ASSERT(__image_end == 0x00000000400a4000, "M2b frame panic: image end")
    ASSERT(SIZEOF(.m2bfp_stack) == 0x10000, "M2b frame panic: stack must be 64 KiB")
}
