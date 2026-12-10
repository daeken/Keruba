/*
 * Keruba M2b activation-only image layout - AArch64, QEMU `virt-10.0`.
 *
 * Three static LOADs, identity PA = VA, page aligned:
 *
 *   R-X [0x4008_0000, 0x4008_4000)  entry, vectors, helpers, literal pools
 *   R-- [0x4008_4000, 0x4008_5000)  linked descriptor, constants, marker
 *   RW- [0x4008_5000, 0x4009_6000)  data + BSS + 64 KiB NOLOAD stack
 *
 * The script asserts every fixed address and the exact section sizes, so the
 * static check and the guest's linked-bounds checks are re-verifying a
 * link-time fact rather than a convention. `_start` is the first byte of the
 * image; the vector table is a separate 2 KiB aligned section at the contract
 * address; nothing from the M1 linker script is reused.
 */

ENTRY(_start)

PHDRS
{
    m2b_rx PT_LOAD FLAGS(5);   /* R+X */
    m2b_ro PT_LOAD FLAGS(4);   /* R   */
    m2b_rw PT_LOAD FLAGS(6);   /* R+W */
}

SECTIONS
{
    . = 0x0000000040080000;
    __image_start = .;

    .m2b_rx : {
        /* Entry assembly first: e_entry == __image_start == _start. */
        KEEP(*(.m2b.boot))
        /* The contracts put VBAR_EL1 at 0x4008_1000, i.e. the second page. */
        . = ALIGN(0x1000);
        KEEP(*(.m2b.vectors))
        /* Rust preflight, helpers and their literal pools. */
        *(.text .text.*)
        *(.rodata.m2b.rx)
        . = ALIGN(8);
        __m2b_rx_used_end = .;
        /* Pad the file-backed RX LOAD to exactly one page * 4. */
        . = 0x0000000040084000;
    } :m2b_rx

    .m2b_ro : {
        /* The one linked descriptor starts exactly at the RO page start. */
        KEEP(*(.m2b.descriptor))
        *(.m2b.rodata)
        *(.m2b.ro)
        *(.rodata .rodata.*)
        /* No `.got*` glob on purpose. The static relocation model needs no
         * GOT, and a linked `.got` input (even an empty, garbage-collected
         * one) makes rust-lld mark this output section SHF_WRITE; a real GOT
         * here would live in an R-only LOAD and fault at run time. An orphan
         * GOT must break the link or the size assertions instead. */
        . = ALIGN(8);
        __m2b_ro_used_end = .;
        . = 0x0000000040085000;
    } :m2b_ro

    .m2b_data : {
        *(.data .data.*)
        . = ALIGN(8);
        __m2b_data_end = .;
    } :m2b_rw

    .m2b_bss (NOLOAD) : {
        . = ALIGN(8);
        __bss_start = .;
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
        /* Pad the data/BSS page so the stack section itself is exactly the
         * fixed 64 KiB and begins at 0x4008_6000. */
        . = 0x0000000040086000;
    } :m2b_rw

    .m2b_stack (NOLOAD) : {
        /* Fixed 64 KiB descending stack, top == image end. */
        __stack_bottom = .;
        . = 0x0000000040096000;
        __stack_top = .;
        __image_end = .;
    } :m2b_rw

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

    ASSERT(_start == 0x0000000040080000, "M2b: _start must equal e_entry")
    ASSERT(__image_start == 0x0000000040080000, "M2b: image start")
    ASSERT(__m2b_vectors == 0x0000000040081000, "M2b: vector table at 0x40081000")
    ASSERT(SIZEOF(.m2b_rx) == 0x4000, "M2b: RX LOAD must be 0x4000 bytes")
    ASSERT(M2B_DESCRIPTOR == 0x0000000040084000, "M2b: descriptor at RO page start")
    ASSERT(SIZEOF(.m2b_ro) == 0x1000, "M2b: RO LOAD must be 0x1000 bytes")
    ASSERT(__stack_bottom == 0x0000000040086000, "M2b: stack bottom")
    ASSERT(__stack_top == 0x0000000040096000, "M2b: stack top")
    ASSERT(__image_end == 0x0000000040096000, "M2b: image end")
    ASSERT(SIZEOF(.m2b_stack) == 0x10000, "M2b: stack must be 64 KiB")
    ASSERT(__m2b_rx_used_end <= 0x0000000040084000, "M2b: RX overflow")
    ASSERT(__m2b_ro_used_end <= 0x0000000040085000, "M2b: RO overflow")
    ASSERT(__m2b_data_end <= 0x0000000040086000, "M2b: data overflow")
    ASSERT(__bss_end <= 0x0000000040086000, "M2b: BSS overflow")
}