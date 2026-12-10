/*
 * Keruba x86-64 boot-probe image layout - QEMU `pc-q35-10.0`, single core.
 *
 * The image is linked at physical 0x0010_0000, so `e_entry` = `_start` = the
 * image base and the PVH note's 32-bit entry address are the same value.
 * `boot.s` identity maps exactly the first 2 MiB with one 2 MiB large page, so
 * the whole image, its 64 KiB boot stack and COM1 (I/O port 0x03f8) are inside
 * the one mapped page and nothing else is mapped. The ASSERT at the end makes
 * that a link-time requirement instead of a hope.
 *
 * `.note.pvh` is the PVH note QEMU's `-kernel` loader requires for a 64-bit
 * ELF. It must be reachable through a PT_NOTE program header (QEMU scans those,
 * not sections), which is why the script declares the segment layout below
 * instead of leaving the note as an orphan.
 */

ENTRY(_start)

PHDRS
{
    text   PT_LOAD FLAGS(5);   /* R+X */
    rodata PT_LOAD FLAGS(4);   /* R   */
    note   PT_NOTE FLAGS(4);   /* PVH boot note */
    data   PT_LOAD FLAGS(6);   /* R+W */
}

SECTIONS
{
    . = 0x0000000000100000;
    __image_start = .;

    .text : {
        /* Boot code first so e_entry == __image_start == _start. */
        KEEP(*(.text.boot))
        *(.text .text.*)
    } :text

    . = ALIGN(8);
    .note.pvh : { KEEP(*(.note.pvh)) } :note

    . = ALIGN(8);
    .rodata : {
        *(.rodata .rodata.*)
        *(.got .got.plt .got.*)
    } :rodata

    . = ALIGN(8);
    .data : {
        /* GDT and the static page tables for the boot identity map. */
        KEEP(*(.data.boot))
        *(.data .data.*)
    } :data

    . = ALIGN(8);
    __bss_start = .;
    .bss (NOLOAD) : {
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
    } :data
    __bss_end = .;

    /* 64 KiB boot stack, reserved but not stored in the file (NOLOAD). */
    .stack (NOLOAD) : {
        . = ALIGN(16);
        __stack_bottom = .;
        . += 0x10000;
        __stack_top = .;
    } :data

    __image_end = .;

    /* The boot page tables map 0..2 MiB as one 2 MiB large page. Anything
       beyond that would be unmapped when Rust starts, so the layout stops here. */
    ASSERT(__image_end <= 0x00200000,
           "image, .bss and stack must fit the single 2 MiB identity-mapped page")

    /DISCARD/ : {
        *(.comment)
        /* Everything note-like except the PVH note kept above. */
        *(.note.gnu.property .note.gnu.build-id .note.ABI-tag .note)
        *(.eh_frame .eh_frame_hdr)
    }
}
