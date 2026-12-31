/* SPDX-License-Identifier: MIT */
/* Force-included by the x86-64 build to replace the AArch64 raw-call.h. */
#ifndef KERUBA_SMOKE_RAW_CALL_H
#define KERUBA_SMOKE_RAW_CALL_H

typedef unsigned long usize;

static __attribute__((always_inline)) inline long
call(long nr, long a, long b, long c, long d, long e, long f) {
    switch (nr) {
    case 25: nr = 72; break;   /* fcntl */
    case 34: nr = 258; break;  /* mkdirat */
    case 40: nr = 165; break;  /* mount */
    case 56: nr = 257; break;  /* openat */
    case 57: nr = 3; break;    /* close */
    case 59: nr = 293; break;  /* pipe2 */
    case 63: nr = 0; break;    /* read */
    case 64: nr = 1; break;    /* write */
    case 93: nr = 60; break;   /* exit */
    case 101: nr = 35; break;  /* nanosleep */
    case 122: nr = 203; break; /* sched_setaffinity */
    case 123: nr = 204; break; /* sched_getaffinity */
    case 124: nr = 24; break;  /* sched_yield */
    case 129: nr = 62; break;  /* kill */
    case 142: nr = 169; break; /* reboot */
    case 168: nr = 309; break; /* getcpu */
    case 215: nr = 11; break;  /* munmap */
    case 220: {                /* clone puts child_tid before tls. */
        long tls = d;
        d = e;
        e = tls;
        nr = 56;
        break;
    }
    case 222: nr = 9; break;   /* mmap */
    case 226: nr = 10; break;  /* mprotect */
    case 260: nr = 61; break;  /* wait4 */
    default: return -38;      /* ENOSYS */
    }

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
