/* The raw Image starts at byte zero of .text. The ELF remains available for
   debugging. Header image_size includes all NOBITS pages, including the stack. */
ENTRY(linux_start)
PHDRS {
    rx PT_LOAD FLAGS(5);
    ro PT_LOAD FLAGS(4);
    rw PT_LOAD FLAGS(6);
}
SECTIONS {
    . = 0x40080000;
    __image_start = .;
    .text : {
        KEEP(*(.linux.head))
        KEEP(*(.linux.vectors))
        *(.text .text.*)
        . = ALIGN(4096);
    } :rx
    __ro_start = .;
    .rodata : { *(.rodata .rodata.*) . = ALIGN(4096); } :ro
    __rw_start = .;
    .data : { *(.data .data.*) *(.got .got.*) } :rw
    .bss (NOLOAD) : {
        . = ALIGN(4096);
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(4096);
        __bss_end = .;
    } :rw
    .stack (NOLOAD) : {
        . += 4096;
        __stack_bottom = .;
        . += 0x800000;
        __stack_top = .;
        /* Guard plus 128 KiB per secondary. No secondary uses the boot stack. */
        __secondary_stacks = .;
        . += 3 * 0x21000;
        /* A guard and a private 32 KiB fatal entry stack on each CPU. */
        __emergency_stacks = .;
        . += 4 * 0x9000;
        __image_end = .;
    } :rw
    __image_size = __image_end - __image_start;
    /DISCARD/ : { *(.comment .note* .eh_frame* .ARM.exidx* .ARM.extab* .llvm_addrsig) }
    ASSERT(linux_start == 0x40080000, "bad arm64 Image entry")
    ASSERT(__image_end <= 0x44000000, "kernel collides with user frame bank")
    ASSERT((linux_vectors & 2047) == 0, "VBAR alignment")
}
