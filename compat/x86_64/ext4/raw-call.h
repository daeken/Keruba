/* SPDX-License-Identifier: MIT */
#ifndef KERUBA_X86_64_EXT4_RAW_CALL_H
#define KERUBA_X86_64_EXT4_RAW_CALL_H

typedef unsigned long usize;

static long call(long nr, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    __asm__ volatile("syscall"
                     : "+a"(nr)
                     : "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "memory", "cc");
    return nr;
}

#endif
