/*
 * Keruba M3 fixture probe image layout - AArch64, QEMU `virt-10.0`.
 *
 * Three static LOADs, identity PA = VA, page aligned:
 *
 *   R-X [0x4008_0000, 0x4008_8000)  8 pages: startup, vectors @0x4008_1000,
 *                                   text, literal pools
 *   R-- [0x4008_8000, 0x4008_d000)  5 pages: the 72-byte gate vector
 *                                   @0x4008_8000, the generated code page
 *                                   @0x4008_9000, the generated stack page
 *                                   @0x4008_a000, kernel .rodata (two pages:
 *                                   the whole boot path is live code, so its
 *                                   panic and evidence strings all link)
 *   RW- [0x4008_d000, 0x4009_9000)  .data + .bss: the five page tables, the
 *                                   two copy-destination frames, scratch
 *        [0x4009_9000, 0x400a_9000) 64 KiB boot stack (NOLOAD)
 *
 * The two generated pages are file-backed bytes in the R-only LOAD and are only
 * ever read: the copy loop streams them into the two `.bss` frames before the
 * MMU is enabled, and the runtime maps those frames at the user virtual
 * addresses 0x40_0000 and 0x42_0000. Nothing writes the source pages after
 * link, and the frames have no file bytes at all, so a digest of a section can
 * never stand in for the symbol binding.
 *
 * The script asserts every fixed address and the exact LOAD sizes, so the
 * guest's checks and `scripts/m3_fixture_smoke.py` re-verify a link-time fact
 * rather than a convention. `_start` is the first byte of the image (the
 * reviewed M1 startup assembly); the probe's vector table is a separate 2 KiB
 * aligned section at the contract address; the M3 EL0, M2b and M1 linker
 * scripts are not reused.
 */

ENTRY(_start)

PHDRS
{
    m3fp_rx PT_LOAD FLAGS(5);   /* R+X */
    m3fp_ro PT_LOAD FLAGS(4);   /* R   */
    m3fp_rw PT_LOAD FLAGS(6);   /* R+W */
}

SECTIONS
{
    . = 0x0000000040080000;
    __image_start = .;

    .m3fp_rx : {
        /* Entry assembly first: e_entry == __image_start == _start. */
        KEEP(*(.text.boot))
        /* The probe's vector table is the second page. */
        . = ALIGN(0x1000);
        KEEP(*(.m3fp.vectors))
        *(.text .text.*)
        . = ALIGN(8);
        __m3fp_rx_used_end = .;
        /* Pad the file-backed RX LOAD to exactly eight pages. */
        . = 0x0000000040088000;
    } :m3fp_rx

    /*
     * The three generated objects keep their own output sections, each exactly
     * one page long, so the linked image can be checked for the property the
     * design states: the symbol is *alone* in its named section and the section
     * is that whole page. One merged `.m3fp_ro` would hide both.
     */
    .m3fp_gate : {
        /* The gate vector starts exactly at the RO LOAD start. */
        . = ALIGN(0x1000);
        KEEP(*(.m3fp_gate))
        /* A service build adds its fourteen-word vector in the same page, at a
         * fixed offset no gate word reaches: the first 0x48 bytes hold the gate
         * vector and the next 0x38 are the service words, so neither the page
         * nor any address after it moves. A build without the section emits no
         * bytes here and keeps the page exactly as published. `M3FP_SERVICE`
         * does not exist in those builds, so the address is pinned by
         * `scripts/m3_fixture_smoke.py` rather than asserted here. */
        . = 0x0000000040088080;
        KEEP(*(.m3fp_service))
        . = ALIGN(0x1000);
    } :m3fp_ro

    .m3fp_code : {
        KEEP(*(.m3fp_code))
        . = ALIGN(0x1000);
    } :m3fp_ro

    .m3fp_stack : {
        KEEP(*(.m3fp_stack))
        . = ALIGN(0x1000);
    } :m3fp_ro

    .m3fp_ro : {
        __m3fp_ro_used_start = .;
        *(.rodata .rodata.*)
        /* No `.got*` glob on purpose: the static relocation model needs no GOT,
         * and a real GOT here would live in an R-only LOAD. */
        . = ALIGN(8);
        __m3fp_ro_used_end = .;
        . = 0x000000004008d000;
    } :m3fp_ro

    .m3fp_data : {
        *(.data .data.*)
        . = ALIGN(8);
        __m3fp_data_end = .;
    } :m3fp_rw

    .m3fp_bss (NOLOAD) : {
        /* The five page tables and the two frames are 4 KiB aligned statics;
         * start the BSS on a page so their placement is easy to reason about. */
        . = ALIGN(0x1000);
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
        /* Pad so the boot stack starts at its contract address. */
        . = 0x0000000040099000;
    } :m3fp_rw

    .m3fp_boot_stack (NOLOAD) : {
        /* Fixed 64 KiB descending boot stack, top == image end. Deliberately
         * not named `.m3fp_stack`: that name belongs to the generated stack
         * page above, and the runner checks aloneness in it. */
        __stack_bottom = .;
        . = 0x00000000400a9000;
        __stack_top = .;
        __image_end = .;
    } :m3fp_rw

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

    ASSERT(_start == 0x0000000040080000, "M3 fixture probe: _start must equal e_entry")
    ASSERT(__image_start == 0x0000000040080000, "M3 fixture probe: image start")
    ASSERT(__m3fp_vectors == 0x0000000040081000, "M3 fixture probe: vector table at 0x40081000")
    ASSERT(SIZEOF(.m3fp_rx) == 0x8000, "M3 fixture probe: RX LOAD must be 0x8000 bytes")
    ASSERT(__m3fp_rx_used_end <= 0x0000000040088000, "M3 fixture probe: RX overflow")
    ASSERT(M3FP_GATE == 0x0000000040088000, "M3 fixture probe: gate vector at 0x40088000")
    ASSERT(M3FP_GATE + 72 <= 0x0000000040089000, "M3 fixture probe: gate vector overlaps the code page")
    ASSERT(M3FP_CODE_PAGE == 0x0000000040089000, "M3 fixture probe: code page at 0x40089000")
    ASSERT(M3FP_STACK_PAGE == 0x000000004008a000, "M3 fixture probe: stack page at 0x4008a000")
    ASSERT(SIZEOF(.m3fp_gate) == 0x1000, "M3 fixture probe: gate section must be one page")
    ASSERT(SIZEOF(.m3fp_code) == 0x1000, "M3 fixture probe: code page section must be one page")
    ASSERT(SIZEOF(.m3fp_stack) == 0x1000, "M3 fixture probe: stack page section must be one page")
    ASSERT(SIZEOF(.m3fp_ro) == 0x2000, "M3 fixture probe: RO tail must be two pages")
    ASSERT(__m3fp_ro_used_end <= 0x000000004008d000, "M3 fixture probe: RO overflow")
    ASSERT(__m3fp_data_end <= 0x0000000040099000, "M3 fixture probe: data overflow")
    ASSERT(__bss_start >= 0x000000004008d000, "M3 fixture probe: BSS outside the RW LOAD")
    ASSERT(__bss_end <= 0x0000000040099000, "M3 fixture probe: BSS overflow")
    ASSERT(__stack_bottom == 0x0000000040099000, "M3 fixture probe: stack bottom")
    ASSERT(__stack_top == 0x00000000400a9000, "M3 fixture probe: stack top")
    ASSERT(__image_end == 0x00000000400a9000, "M3 fixture probe: image end")
    ASSERT(SIZEOF(.m3fp_boot_stack) == 0x10000, "M3 fixture probe: stack must be 64 KiB")
}
