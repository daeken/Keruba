/* SeaBIOS PVH enters at a 32-bit physical address. After the switch,
 * the kernel lives above the complete Linux user address range. */
ENTRY(pvh_entry)
PHDRS {
    boot PT_LOAD FLAGS(5);
    note PT_NOTE FLAGS(4);
    rx PT_LOAD FLAGS(5);
    ro PT_LOAD FLAGS(4);
    rw PT_LOAD FLAGS(6);
}
OFFSET = 0x40000000;
SECTIONS {
    . = 0x100000;
    .bootstrap : { KEEP(*(.pvh.boot)) } :boot
    . = ALIGN(4);
    .note.pvh : { KEEP(*(.note.pvh)) } :note
    ASSERT(. <= 0x200000, "PVH bootstrap overlaps kernel")
    . = OFFSET + 0x200000;
    __image_start = .;
    .text : AT(ADDR(.text) - OFFSET) {
        *(.text .text.*)
        . = ALIGN(4096);
    } :rx
    __ro_start = .;
    .rodata : AT(ADDR(.rodata) - OFFSET) {
        *(.rodata .rodata.*)
        . = ALIGN(4096);
    } :ro
    __rw_start = .;
    .data : AT(ADDR(.data) - OFFSET) {
        *(.data .data.*) *(.got .got.*)
    } :rw
    .bss (NOLOAD) : AT(ADDR(.bss) - OFFSET) {
        . = ALIGN(4096);
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(4096);
        __bss_end = .;
    } :rw
    .stack (NOLOAD) : AT(ADDR(.stack) - OFFSET) {
        . += 4096;
        __stack_bottom = .;
        . += 0x800000;
        __stack_top = .;
        __secondary_stacks = .;
        . += 3 * 0x21000;
        __image_end = .;
    } :rw
    ASSERT(__image_end <= OFFSET + 0x4000000, "kernel collides with user frame bank")
    ASSERT(ap_end - ap_start <= 4096, "SIPI entry too large")
    /DISCARD/ : { *(.comment .note* .eh_frame* .llvm_addrsig) }
}
