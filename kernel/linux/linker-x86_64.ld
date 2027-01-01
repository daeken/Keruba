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
    /* Clear high disk arenas only after PVH RAM admission. These are
       virtual supervisor addresses and do not extend the boot payload. */
    .server 0x4f000000 (NOLOAD) : {
        *(.bss.keruba_server)
    } :NONE
    ASSERT(SIZEOF(.server) <= 0x6c00000, "server workspace exceeds CPU 0 reservation")
    .staging 0x5dc00000 (NOLOAD) : {
        *(.bss.keruba_staging)
    } :NONE
    ASSERT(SIZEOF(.staging) <= 0x1400000, "writeback exceeds CPU 0 reservation")
    .bootstrap_state 0x64000000 (NOLOAD) : AT(ADDR(.bootstrap_state) - OFFSET) {
        __bootstrap_state_start = .;
        *(.bss.keruba_bootstrap)
        . = ALIGN(0x200000);
        __bootstrap_state_end = .;
    } :NONE
    ASSERT(__bootstrap_state_end <= 0x80000000, "bootstrap supervisor workspace exceeds reservation")
    ASSERT((SIZEOF(.bootstrap_state) != 0) == DEFINED(__bootstrap_profile),
           "bootstrap supervisor workspace does not match profile")
    . = 0x100000;
    .bootstrap : AT(ADDR(.bootstrap)) { KEEP(*(.pvh.boot)) } :boot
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
        . += SIZEOF(.server) ? 0x2800000 : 0x800000;
        __stack_top = .;
        __secondary_stacks = .;
        . += 3 * 0x21000;
        __image_end = .;
    } :rw
    /* Only small kernels use the last low block for anonymous aliases. */
    ASSERT(!DEFINED(__anonymous_start) || __image_end <= __anonymous_start,
           "kernel collides with anonymous shared frames")
    ASSERT(__image_end <= OFFSET + 0x4000000, "kernel collides with user frame bank")
    ASSERT(ap_end - ap_start <= 4096, "SIPI entry too large")
    /DISCARD/ : { *(.comment .note* .eh_frame* .llvm_addrsig) }
}
