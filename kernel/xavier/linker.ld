/* Link at the CBoot address and, separately, QEMU virt's address. The
 * two flat files must be identical. No loader processes relocations. */
OUTPUT_ARCH(aarch64)
ENTRY(_start)
SECTIONS {
    . = ram_base + 0x80000;
    .text : {
        KEEP(*(.xavier.head))
        *(.text .text.*)
    }
    .rodata : ALIGN(16) {
        *(.rodata .rodata.*)
        . = ALIGN(4096);
    }
    .unwanted : {
        *(.bss .bss.* COMMON)
        *(.data .data.* .got .got.*)
        *(.init_array* .fini_array*)
    }
    ASSERT(SIZEOF(.unwanted) == 0, "unexpected mutable data or relocation")
    .stack (NOLOAD) : ALIGN(4096) {
        . += 0x10000;
        __stack_top = .;
    }
    .dma (NOLOAD) : ALIGN(4096) {
        __dma_start = .;
        . += dma_bytes;
        __dma_end = .;
    }
    __image_size = __dma_end - _start;
    ASSERT(__image_size <= 0x40000, "probe no longer fits its boot window")
    /DISCARD/ : { *(.eh_frame* .comment .note*) }
}
