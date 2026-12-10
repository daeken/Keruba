/* SPDX-License-Identifier: MIT */
/*
 * Keruba Linux reference fixture: m3-write-exit (positive case).
 *
 * Project-owned, freestanding AArch64 ELF. Raw Linux syscalls only:
 *   write(1, "KERUBA M3" NUL LF, 11); exit(42) if the write returned 11,
 *   else exit(40).
 *
 * No libc, TLS, relocations, PT_INTERP or vDSO dependency. The trusted
 * initramfs collector runs this as an ordinary child with a pipe on fd 1 and
 * checks the captured bytes and the wait status; see compat/fixtures/README.md.
 */
        .text
        .global _start
_start:
        mov     x0, #1
        adr     x1, payload
        mov     x2, #11
        mov     x8, #64                 /* __NR_write */
        svc     #0
        cmp     x0, #11
        b.ne    bad
        mov     x0, #42
        mov     x8, #93                 /* __NR_exit */
        svc     #0
bad:
        mov     x0, #40
        mov     x8, #93
        svc     #0
        .balign 8
payload:
        .byte   0x4b, 0x45, 0x52, 0x55, 0x42, 0x41, 0x20, 0x4d, 0x33, 0x00, 0x0a
