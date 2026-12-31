/* SPDX-License-Identifier: MIT */
/* Adapter for the shared C fixtures. Their arm64 syscall numbers are
   converted to native x86-64 operations at each call. */
#define KERUBA_SMOKE_RAW_CALL_H
#include "raw-call.h"

static long call(long nr, long a, long b, long c, long d, long e, long f) {
    switch (nr) {
    case 24: nr = SYS_dup3; break;
    case 25: nr = SYS_fcntl; break;
    case 29: nr = SYS_ioctl; break;
    case 34: nr = 258; break;     /* mkdirat */
    case 35: nr = 263; break;     /* unlinkat */
    case 36: nr = 266; break;     /* symlinkat */
    case 37: nr = 265; break;     /* linkat */
    case 38: nr = 264; break;     /* renameat */
    case 40: nr = 165; break;     /* mount */
    case 56: nr = 257; break;     /* openat */
    case 57: nr = SYS_close; break;
    case 59: nr = SYS_pipe2; break;
    case 62: nr = 8; break;       /* lseek */
    case 63: nr = SYS_read; break;
    case 64: nr = SYS_write; break;
    case 67: nr = 17; break;      /* pread64 */
    case 71: nr = 40; break;      /* sendfile */
    case 73: nr = SYS_ppoll; break;
    case 78: nr = 267; break;     /* readlinkat */
    case 81: nr = 162; break;     /* sync */
    case 82: nr = 74; break;      /* fsync */
    case 83: nr = 75; break;      /* fdatasync */
    case 101: nr = SYS_nanosleep; break;
    case 134: {                  /* rt_sigaction */
        if (b == 0)
            return raw_call(SYS_rt_sigaction, a, b, c, d, e, f);
        struct kernel_sigaction action;
        __builtin_memcpy(&action, (const void *)b, sizeof(action));
        action.flags |= SA_RESTORER;
        action.restorer = (usize)smoke_sigreturn;
        return raw_call(SYS_rt_sigaction, a, (long)&action, c, d, e, f);
    }
    case 157: nr = 112; break;    /* setsid */
    case 158: nr = 115; break;    /* getgroups */
    case 159: nr = 116; break;    /* setgroups */
    case 167: nr = 157; break;    /* prctl */
    case 172: nr = 39; break;     /* getpid */
    case 220:                   /* clone: swap tls and child_tidptr */
        return raw_call(56, a, b, c, e, d, f);
    case 221: nr = SYS_execve; break;
    case 260: nr = SYS_wait4; break;
    case 267: nr = 306; break;    /* syncfs */
    case 281: nr = 322; break;    /* execveat */
    default: __builtin_trap();   /* Fixture source changed without updating this list. */
    }
    return raw_call(nr, a, b, c, d, e, f);
}
