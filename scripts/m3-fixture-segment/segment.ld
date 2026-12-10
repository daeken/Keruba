/*
 * Linker script for the offline M3 fixture packaging image.
 *
 * This is not kernel/linker.ld and is never used to link a bootable image. It
 * describes one non-executable PT_LOAD whose entire file extent is the frozen
 * M3 fixture, at a fixed destination far away from the kernel base 0x40080000,
 * so that the destination cannot be confused with any kernel mapping.
 *
 *   ENTRY(0)          there is no entry point; the image is never started.
 *   FLAGS(4)          PF_R only. Without an explicit FLAGS the linker would add
 *                     PF_R|PF_X, so PF_R is pinned here rather than inherited.
 *   /DISCARD/         no .comment, note, code or data is allowed to appear next
 *                     to the fixture; anything unexpected fails the link loudly
 *                     instead of quietly enlarging the image.
 *
 * `.m3_fixture_page` is SHT_NOBITS and carries no file bytes. It only advances
 * the destination to a whole page, so the load's memory extent is one page and
 * the segment ends on a page boundary. The byte binding itself needs nothing
 * from it.
 */
ENTRY(0)
PHDRS
{
    fixture PT_LOAD FLAGS(4);
}
SECTIONS
{
    . = 0x410000;
    .m3_fixture : { KEEP(*(.m3_fixture)) } :fixture
    .m3_fixture_page (NOLOAD) : { . = ALIGN(4096); } :fixture
    /DISCARD/ : { *(.comment) *(.note .note.*) *(.text .text.*) *(.data .data.*) *(.bss .bss.*) }
}