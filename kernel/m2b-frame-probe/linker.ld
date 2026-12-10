/*
 * Keruba M2b frame-pool probe image layout - AArch64, QEMU `virt-10.0`.
 *
 * Four static LOADs, identity PA = VA, page aligned:
 *
 *   R-X [0x4008_0000, 0x4008_8000)  8 pages: startup, vectors @0x4008_1000,
 *                                   text, literal pools
 *   R-- [0x4008_8000, 0x4008_c000)  4 pages: .rodata (the build marker)
 *   RW- [0x4008_c000, 0x4009_4000)  8 pages: .data + .bss
 *        [0x4009_4000, 0x400a_4000) 64 KiB boot stack (NOLOAD)
 *   RW- [0x4020_0000, 0x4020_5000)  5 pages: the fixed translation tables
 *        (NOLOAD) at the contract's `[0x4020_0000, 0x4021_0000)` arena
 *
 * `docs/m2b-platform.md` section 2 fixes the tables arena and the image
 * envelope; section 3 fixes `TTBR0_EL1` at the arena base. The two pool pages
 * are *not* part of this image: nothing here maps `[0x4400_0000, 0x4400_2000)`,
 * and the only way the probe reaches them is the one scratch leaf at
 * `0x5000_0000`, which starts invalid.
 *
 * The M1, M2b activation and M3 EL0 linker scripts are not reused. `_start` is
 * the first byte of the image (the reviewed M1 startup assembly). The script
 * asserts every fixed address, the exact LOAD sizes and the image end, so the
 * guest's checks and `crates/frame-pool/frame_smoke.py` re-verify link-time
 * facts rather than conventions.
 */

ENTRY(_start)

PHDRS
{
    m2bf_rx PT_LOAD FLAGS(5);      /* R+X */
    m2bf_ro PT_LOAD FLAGS(4);      /* R   */
    m2bf_rw PT_LOAD FLAGS(6);      /* R+W */
    m2bf_tables PT_LOAD FLAGS(6);  /* R+W, no file content */
}

SECTIONS
{
    . = 0x0000000040080000;
    __image_start = .;

    .m2bf_rx : {
        /* Entry assembly first: e_entry == __image_start == _start. */
        KEEP(*(.text.boot))
        /* The vector table is the second page (VBAR_EL1 at 0x4008_1000). */
        . = ALIGN(0x1000);
        KEEP(*(.m2bf.vectors))
        *(.text .text.*)
        . = ALIGN(8);
        __m2bf_rx_used_end = .;
        /* Pad the file-backed RX LOAD to exactly eight pages. */
        . = 0x0000000040088000;
    } :m2bf_rx

    .m2bf_ro : {
        . = ALIGN(0x1000);
        __m2bf_ro = .;
        *(.rodata .rodata.*)
        /* No `.got*` glob on purpose: the static relocation model needs no GOT,
         * and a real GOT here would live in an R-only LOAD. */
        . = ALIGN(8);
        __m2bf_ro_used_end = .;
        . = 0x000000004008c000;
    } :m2bf_ro

    .m2bf_data : {
        *(.data .data.*)
        . = ALIGN(8);
        __m2bf_data_end = .;
    } :m2bf_rw

    .m2bf_bss (NOLOAD) : {
        . = ALIGN(0x1000);
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
    } :m2bf_rw

    /*
     * The pinned exception record. One 0x120-byte NOBITS object at a fixed
     * address below the stack; the recoverable current-EL synchronous handler
     * reaches it with adrp/add, and the scenario reads the captured specials
     * back from it after the eret. It is placed by moving the location counter
     * before the output section for the same reason the tables are, and the
     * size assert keeps it from growing into the stack.
     */
    . = 0x0000000040093000;
    .m2bf_record (NOLOAD) : {
        __m2bf_record = .;
        KEEP(*(.m2bf.record))
        __m2bf_record_end = .;
    } :m2bf_rw
    . = 0x0000000040094000;

    .m2bf_stack (NOLOAD) : {
        /* Fixed 64 KiB descending boot stack, top == image end. */
        __stack_bottom = .;
        . = 0x00000000400a4000;
        __stack_top = .;
        __image_end = .;
    } :m2bf_rw

    /*
     * The translation tables. They are held in a NOBITS section of their own so
     * the RW LOAD stays small: the loader has nothing to copy, the startup code
     * does not zero them (`__bss_*` stops before them) and `image.rs` clears and
     * reads back every entry before the regime is enabled.
     */
    /* The output section's address is the location counter at its start; an
     * assignment inside the body would only grow the section from wherever the
     * previous section ended (which is what a first attempt did: it produced a
     * 0x160000-byte section at the stack's end). So the counter is moved to the
     * arena base here, before the section. */
    . = 0x0000000040200000;
    .m2bf_tables (NOLOAD) : {
        __m2bf_tables = .;
        KEEP(*(.m2bf.tables))
        __m2bf_tables_end = .;
        . = 0x0000000040205000;
    } :m2bf_tables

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

    ASSERT(_start == 0x0000000040080000, "M2b frame: _start must equal e_entry")
    ASSERT(__image_start == 0x0000000040080000, "M2b frame: image start")
    ASSERT(__m2bf_vectors == 0x0000000040081000, "M2b frame: vector table at 0x40081000")
    ASSERT(SIZEOF(.m2bf_rx) == 0x8000, "M2b frame: RX LOAD must be 0x8000 bytes")
    ASSERT(__m2bf_rx_used_end <= 0x0000000040088000, "M2b frame: RX overflow")
    ASSERT(SIZEOF(.m2bf_ro) == 0x4000, "M2b frame: RO LOAD must be 0x4000 bytes")
    ASSERT(__m2bf_ro_used_end <= 0x000000004008c000, "M2b frame: RO overflow")
    ASSERT(__m2bf_data_end <= 0x0000000040094000, "M2b frame: data overflow")
    ASSERT(__bss_start >= 0x000000004008c000, "M2b frame: BSS outside the RW LOAD")
    ASSERT(__bss_end <= 0x0000000040093000, "M2b frame: BSS overlaps the exception record")
    ASSERT(__m2bf_record == 0x0000000040093000, "M2b frame: record at 0x40093000")
    ASSERT(SIZEOF(.m2bf_record) == 0x120, "M2b frame: record must be 0x120 bytes")
    ASSERT(__m2bf_record_end <= 0x0000000040094000, "M2b frame: record overlaps the stack")
    ASSERT(__stack_bottom == 0x0000000040094000, "M2b frame: stack bottom")
    ASSERT(__stack_top == 0x00000000400a4000, "M2b frame: stack top")
    ASSERT(__image_end == 0x00000000400a4000, "M2b frame: image end")
    ASSERT(SIZEOF(.m2bf_stack) == 0x10000, "M2b frame: stack must be 64 KiB")
    ASSERT(__m2bf_tables == 0x0000000040200000, "M2b frame: tables at 0x40200000")
    ASSERT(SIZEOF(.m2bf_tables) == 0x5000, "M2b frame: five table pages")
}
