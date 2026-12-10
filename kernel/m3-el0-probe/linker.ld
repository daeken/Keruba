/*
 * Keruba M3 EL0 probe image layout - AArch64, QEMU `virt-10.0`.
 *
 * Three static LOADs, identity PA = VA, page aligned:
 *
 *   R-X [0x4008_0000, 0x4008_8000)  8 pages: startup, vectors @0x4008_1000,
 *                                   text, literal pools
 *   R-- [0x4008_8000, 0x4008_c000)  4 pages: EL0 code page @0x4008_8000,
 *                                   EL0 read-only page @0x4008_9000,
 *                                   kernel .rodata @0x4008_a000
 *   RW- [0x4008_c000, 0x4009_4000)  8 pages: .data + .bss + the five page
 *                                   tables and the EL0 stack page
 *        [0x4009_4000, 0x400a_4000) 64 KiB boot stack (NOLOAD)
 *
 * The EL0 code and read-only pages are file-backed bytes in the R-only LOAD;
 * the runtime maps those physical pages at 0x2000_0000 and 0x2000_1000 with
 * the EL0 permissions `docs/m3-el0-probe.md` specifies, and at their identity
 * addresses as EL1 read-only/no-execute. Nothing writes them after link.
 *
 * The script asserts every fixed address and the exact LOAD sizes, so the
 * guest's checks and `scripts/m3_el0_smoke.py` re-verify a link-time fact rather
 * than a convention. `_start` is the first byte of the image (the reviewed M1
 * startup assembly); the M3 vector table is a separate 2 KiB aligned section at
 * the contract address; the M2b/M1 linker scripts are not reused.
 */

ENTRY(_start)

PHDRS
{
    m3_rx PT_LOAD FLAGS(5);   /* R+X */
    m3_ro PT_LOAD FLAGS(4);   /* R   */
    m3_rw PT_LOAD FLAGS(6);   /* R+W */
}

SECTIONS
{
    . = 0x0000000040080000;
    __image_start = .;

    .m3_rx : {
        /* Entry assembly first: e_entry == __image_start == _start. */
        KEEP(*(.text.boot))
        /* The M3 vector table is the second page. */
        . = ALIGN(0x1000);
        KEEP(*(.m3.vectors))
        *(.text .text.*)
        . = ALIGN(8);
        __m3_rx_used_end = .;
        /* Pad the file-backed RX LOAD to exactly eight pages. */
        . = 0x0000000040088000;
    } :m3_rx

    .m3_ro : {
        /* The EL0 code page starts exactly at the RO page start. */
        . = ALIGN(0x1000);
        KEEP(*(.m3.el0.code))
        . = ALIGN(0x1000);
        __m3_el0_rodata = .;
        KEEP(*(.m3.el0.rodata))
        . = ALIGN(0x1000);
        __m3_ro_used_start = .;
        *(.rodata .rodata.*)
        /* No `.got*` glob on purpose: the static relocation model needs no GOT,
         * and a real GOT here would live in an R-only LOAD. */
        . = ALIGN(8);
        __m3_ro_used_end = .;
        . = 0x000000004008c000;
    } :m3_ro

    .m3_data : {
        *(.data .data.*)
        . = ALIGN(8);
        __m3_data_end = .;
    } :m3_rw

    .m3_bss (NOLOAD) : {
        /* The five page tables are 4 KiB aligned statics; start the BSS on a
         * page so their placement is easy to reason about. */
        . = ALIGN(0x1000);
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
        /* Pad so the boot stack starts at its contract address. */
        . = 0x0000000040094000;
    } :m3_rw

    .m3_stack (NOLOAD) : {
        /* Fixed 64 KiB descending boot stack, top == image end. */
        __stack_bottom = .;
        . = 0x00000000400a4000;
        __stack_top = .;
        __image_end = .;
    } :m3_rw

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

    ASSERT(_start == 0x0000000040080000, "M3 EL0: _start must equal e_entry")
    ASSERT(__image_start == 0x0000000040080000, "M3 EL0: image start")
    ASSERT(__m3_vectors == 0x0000000040081000, "M3 EL0: vector table at 0x40081000")
    ASSERT(SIZEOF(.m3_rx) == 0x8000, "M3 EL0: RX LOAD must be 0x8000 bytes")
    ASSERT(__m3_rx_used_end <= 0x0000000040088000, "M3 EL0: RX overflow")
    ASSERT(__m3_el0_code == 0x0000000040088000, "M3 EL0: EL0 code page")
    ASSERT(__m3_el0_rodata == 0x0000000040089000, "M3 EL0: EL0 read-only page")
    ASSERT(SIZEOF(.m3_ro) == 0x4000, "M3 EL0: RO LOAD must be 0x4000 bytes")
    ASSERT(__m3_ro_used_end <= 0x000000004008c000, "M3 EL0: RO overflow")
    ASSERT(__m3_data_end <= 0x0000000040094000, "M3 EL0: data overflow")
    ASSERT(__bss_start >= 0x000000004008c000, "M3 EL0: BSS outside the RW LOAD")
    ASSERT(__bss_end <= 0x0000000040094000, "M3 EL0: BSS overflow")
    ASSERT(__stack_bottom == 0x0000000040094000, "M3 EL0: stack bottom")
    ASSERT(__stack_top == 0x00000000400a4000, "M3 EL0: stack top")
    ASSERT(__image_end == 0x00000000400a4000, "M3 EL0: image end")
    ASSERT(SIZEOF(.m3_stack) == 0x10000, "M3 EL0: stack must be 64 KiB")
}
