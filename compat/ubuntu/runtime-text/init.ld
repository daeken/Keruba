/* SPDX-License-Identifier: MIT */
ENTRY(_start)
PHDRS { body PT_LOAD FILEHDR PHDRS FLAGS(5); }
SECTIONS {
    . = 0x400000 + SIZEOF_HEADERS;
    .text : { *(.text*) *(.rodata*) } :body
    /DISCARD/ : { *(.eh_frame*) *(.comment*) }
}
