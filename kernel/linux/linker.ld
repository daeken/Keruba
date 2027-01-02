/* The raw Image starts at byte zero of .text. The ELF remains available for
   debugging. Header image_size includes the low BSS and guarded stacks.
   The optional high workspace is reserved by layout::admit after FDT checks. */
ENTRY(linux_start)
PHDRS {
    rx PT_LOAD FLAGS(5);
    ro PT_LOAD FLAGS(4);
    rw PT_LOAD FLAGS(6);
}
SECTIONS {
    /* Claim these input sections before the ordinary .bss.* wildcard.
       They are cleared by CPU 0 only after checking both loader inputs. */
    .server 0x4f000000 (NOLOAD) : {
        __server_start = .;
        *(.bss.keruba_server)
        __server_end = .;
    } :NONE
    ASSERT(__server_end <= 0x55c00000, "server workspace exceeds CPU 0 reservation")
    .staging 0x5dc00000 (NOLOAD) : {
        __staging_start = .;
        *(.bss.keruba_staging)
        __staging_end = .;
    } :NONE
    ASSERT(__staging_end <= 0x5f000000, "writeback exceeds CPU 0 reservation")
    .bootstrap_state 0x64000000 (NOLOAD) : {
        __bootstrap_state_start = .;
        *(.bss.keruba_bootstrap)
        . = ALIGN(0x200000);
        __bootstrap_state_end = .;
    } :NONE
    ASSERT(__bootstrap_state_end <= 0x80000000, "bootstrap supervisor workspace exceeds reservation")
    ASSERT((SIZEOF(.bootstrap_state) != 0) == DEFINED(__bootstrap_profile),
           "bootstrap supervisor workspace does not match profile")
    __ram_base = DEFINED(__xavier_profile) ? 0x80000000 : 0x40000000;
    . = __ram_base + 0x80000;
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
    __cpu_capacity = DEFINED(__xavier_profile) ? 8 : 4;
    .stack (NOLOAD) : {
        . += 4096;
        __stack_bottom = .;
        /* The 64-task Xavier root with KMS and capture needs over 8 MiB
           for start() alone. Keep room for active syscall frames while
           retaining the guard and both low-image assertions below. */
        . += SIZEOF(.server) ? 0x2800000 : (DEFINED(__xavier_root) ? 0xc00000 : 0x800000);
        __stack_top = .;
        /* Guard plus 128 KiB per secondary. No secondary uses the boot stack. */
        __secondary_stacks = .;
        . += (__cpu_capacity - 1) * 0x21000;
        /* A guard and a private 32 KiB fatal entry stack on each CPU. */
        __emergency_stacks = .;
        . += __cpu_capacity * 0x9000;
        __image_end = .;
    } :rw
    __image_size = __image_end - __image_start;
    /DISCARD/ : { *(.comment .note* .eh_frame* .ARM.exidx* .ARM.extab* .llvm_addrsig) }
    ASSERT(linux_start == __ram_base + 0x80000, "bad arm64 Image entry")
    /* Only small kernels use the last low block for anonymous aliases. */
    ASSERT(!DEFINED(__anonymous_start) || __image_end <= __anonymous_start,
           "kernel collides with anonymous shared frames")
    ASSERT(__image_end <= __ram_base + 0x4000000, "kernel collides with user frame bank")
    ASSERT((linux_vectors & 2047) == 0, "VBAR alignment")
}
