/*
 * Keruba M3 fixture segment: the only content of the offline packaging image.
 *
 * This file is NOT kernel source and is NOT part of any boot image. No Rust
 * crate references it, `kernel/linker.ld` does not read it, and nothing here is
 * linked into the M1/M2 entry images or their digests. It exists for exactly
 * one purpose: to place the frozen M3 decision-case fixture into one read-only
 * PT_LOAD so that a third party can re-check the byte binding offline.
 *
 * The image this produces therefore has no code, no entry path, no callers and
 * no runtime behaviour. `scripts/m3_fixture_segment_check.py` is the only
 * reader that is expected to open it.
 *
 * The `.incbin` operand is a bare file name on purpose. The assembler resolves
 * it against its own working directory, and
 * `scripts/m3_fixture_segment_build.sh` assembles from a private scratch
 * directory that holds exactly the bytes it read back from the frozen input.
 * There is no path here that could silently pick up a different file, and this
 * tree deliberately contains no committed copy of the fixture bytes.
 */
    .section .m3_fixture,"a",%progbits
    .balign 8
    .globl keruba_m3_fixture_segment
keruba_m3_fixture_segment:
    .incbin "keruba-m3-fixture.bin"
    .size keruba_m3_fixture_segment, . - keruba_m3_fixture_segment