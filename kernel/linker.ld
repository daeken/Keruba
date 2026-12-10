/*
 * Keruba M1 image layout — AArch64, QEMU `virt`, single core.
 *
 * Everything here is a static, documented address. The image is linked at
 * 0x4008_0000 = QEMU virt RAM base (0x4000_0000) + 512 KiB, the same bias the
 * arm64 Linux Image uses, and well clear of the DTB and ACPI blobs QEMU places
 * near the base or top of RAM. See docs/boot-contract.md.
 *
 * ENTRY(_start) matches `.text.boot` below: the very first byte of the image is
 * the boot code, so `e_entry` equals the link base and `scripts/smoke.py` can
 * assert both.
 */

ENTRY(_start)

SECTIONS
{
    . = 0x0000000040080000;
    __image_start = .;

    .text : {
        /* Boot code first: e_entry == __image_start requires it. */
        KEEP(*(.text.boot))
        *(.text .text.*)
    }

    . = ALIGN(8);
    .rodata : {
        *(.rodata .rodata.*)
        *(.got .got.plt .got.*)
    }

    . = ALIGN(8);
    .data : {
        *(.data .data.*)
    }

    . = ALIGN(8);
    __bss_start = .;
    .bss (NOLOAD) : {
        *(.bss .bss.*)
        *(COMMON)
        /* Both bounds are 8-byte aligned for the boot-time zeroing loop. */
        . = ALIGN(8);
    }
    __bss_end = .;

    /* 64 KiB boot stack, reserved but not stored in the file (NOLOAD). */
    .stack (NOLOAD) : {
        . = ALIGN(16);
        __stack_bottom = .;
        . += 0x10000;
        __stack_top = .;
    }

    __image_end = .;

    /DISCARD/ : {
        *(.comment)
        *(.note .note.*)
        *(.eh_frame .eh_frame_hdr)
    }
}