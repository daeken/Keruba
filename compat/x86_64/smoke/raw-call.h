/* SPDX-License-Identifier: MIT */
#ifndef KERUBA_X86_SMOKE_RAW_CALL_H
#define KERUBA_X86_SMOKE_RAW_CALL_H

typedef unsigned long usize;

enum {
    SYS_read = 0,
    SYS_write = 1,
    SYS_close = 3,
    SYS_poll = 7,
    SYS_mmap = 9,
    SYS_mprotect = 10,
    SYS_munmap = 11,
    SYS_rt_sigaction = 13,
    SYS_rt_sigprocmask = 14,
    SYS_ioctl = 16,
    SYS_nanosleep = 35,
    SYS_getitimer = 36,
    SYS_setitimer = 38,
    SYS_fork = 57,
    SYS_vfork = 58,
    SYS_execve = 59,
    SYS_exit = 60,
    SYS_wait4 = 61,
    SYS_kill = 62,
    SYS_fcntl = 72,
    SYS_sysinfo = 99,
    SYS_arch_prctl = 158,
    SYS_clock_gettime = 228,
    SYS_clock_getres = 229,
    SYS_ppoll = 271,
    SYS_dup3 = 292,
    SYS_pipe2 = 293,
    SYS_prlimit64 = 302,
};

static inline long raw_call(long nr, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    __asm__ volatile("syscall"
                     : "+a"(nr)
                     : "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
                     : "rcx", "r11", "cc", "memory");
    return nr;
}

#define CALL0(n) raw_call(SYS_##n, 0, 0, 0, 0, 0, 0)
#define CALL1(n, a) raw_call(SYS_##n, (long)(a), 0, 0, 0, 0, 0)
#define CALL2(n, a, b) raw_call(SYS_##n, (long)(a), (long)(b), 0, 0, 0, 0)
#define CALL3(n, a, b, c) raw_call(SYS_##n, (long)(a), (long)(b), (long)(c), 0, 0, 0)
#define CALL4(n, a, b, c, d) raw_call(SYS_##n, (long)(a), (long)(b), (long)(c), (long)(d), 0, 0)
#define SAY(s) CALL3(write, 1, s, sizeof(s) - 1)

enum { SA_SIGINFO = 4, SA_RESTORER = 0x04000000, SA_RESTART = 0x10000000 };

struct kernel_sigaction {
    usize handler, flags, restorer, mask;
};

void smoke_sigreturn(void);

static inline long install_action(int sig, usize handler, usize flags) {
    struct kernel_sigaction action = {handler, flags | SA_RESTORER, (usize)smoke_sigreturn, 0};
    return CALL4(rt_sigaction, sig, &action, 0, 8);
}

static inline long wait_status(long pid, int *status) {
    long result;
    do {
        result = CALL4(wait4, pid, status, 0, 0);
    } while (result == -4);
    return result;
}

#endif
