/* SPDX-License-Identifier: MIT */
/* Freestanding Linux ABI fixture. Map a function returning 41, then
   check snapshot lifetime across fork and replacement. The syscall
   identifiers below use x86-64 numbering and are translated on Arm. */
typedef unsigned long Word;

enum {
    SYS_WRITE = 1,
    SYS_CLOSE = 3,
    SYS_MMAP = 9,
    SYS_MPROTECT = 10,
    SYS_MUNMAP = 11,
    SYS_PWRITE = 18,
    SYS_CLONE = 56,
    SYS_EXECVE = 59,
    SYS_EXIT = 60,
    SYS_WAIT4 = 61,
    SYS_SYSINFO = 99,
    SYS_OPENAT = 257,
};

static long syscall6(long nr, Word a, Word b, Word c, Word d, Word e, Word f) {
#if defined(__aarch64__)
    long arm;
    switch (nr) {
    case SYS_WRITE: arm = 64; break;
    case SYS_CLOSE: arm = 57; break;
    case SYS_MMAP: arm = 222; break;
    case SYS_MPROTECT: arm = 226; break;
    case SYS_MUNMAP: arm = 215; break;
    case SYS_PWRITE: arm = 68; break;
    case SYS_CLONE: arm = 220; break;
    case SYS_EXECVE: arm = 221; break;
    case SYS_EXIT: arm = 93; break;
    case SYS_WAIT4: arm = 260; break;
    case SYS_SYSINFO: arm = 179; break;
    case SYS_OPENAT: arm = 56; break;
    default: return -38;
    }
    register long x0 __asm__("x0") = (long)a;
    register Word x1 __asm__("x1") = b;
    register Word x2 __asm__("x2") = c;
    register Word x3 __asm__("x3") = d;
    register Word x4 __asm__("x4") = e;
    register Word x5 __asm__("x5") = f;
    register long x8 __asm__("x8") = arm;
    __asm__ volatile ("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x4), "r"(x5), "r"(x8) : "memory");
    return x0;
#else
    register Word x4 __asm__("r10") = d;
    register Word x5 __asm__("r8") = e;
    register Word x6 __asm__("r9") = f;
    long result;
    __asm__ volatile ("syscall" : "=a"(result) : "a"(nr), "D"(a), "S"(b), "d"(c), "r"(x4), "r"(x5), "r"(x6) : "rcx", "r11", "memory");
    return result;
#endif
}
#define CALL6(n, a, b, c, d, e, f) syscall6(n, (Word)(a), (Word)(b), (Word)(c), (Word)(d), (Word)(e), (Word)(f))
#define CALL3(n, a, b, c) CALL6(n, a, b, c, 0, 0, 0)
#define OPEN(name, flags) CALL6(SYS_OPENAT, -100, name, flags, 0600, 0, 0)
#define MAP(hint, len, perm, flags, fd, off) CALL6(SYS_MMAP, hint, len, perm, flags, fd, off)
#define PAGE 4096
#define PAGES 128
#define LEN (PAGE * PAGES)

static __attribute__((noreturn)) void quit(int code) {
    CALL3(SYS_EXIT, code, 0, 0);
    for (;;) {}
}
static __attribute__((noreturn)) void fail(unsigned line) {
    char code[] = "TEXT FAIL 000\n";
    code[10] = '0' + line / 100;
    code[11] = '0' + line / 10 % 10;
    code[12] = '0' + line % 10;
    CALL3(SYS_WRITE, 1, code, sizeof code - 1);
    quit(1);
}
#define CHECK(c) do { if (!(c)) fail(__LINE__); } while (0)

static Word free_ram(void) {
    Word sys[14];
    CHECK(CALL3(SYS_SYSINFO, sys, 0, 0) == 0);
    return sys[5];
}
static int run(void *page) {
    int (*fn)(void) = page;
    return fn();
}

__attribute__((noreturn, used, noinline)) static void entry(const Word *initial) {
    if (initial[0] == 2) {
        CALL3(SYS_WRITE, 1, "TEXT-EXEC-OK\n", 13);
        quit(37);
    }

    long fd = OPEN("/payload", 2);
    CHECK(fd >= 0);
    Word before = free_ram();
    long one = MAP(0, LEN, 5, 2, fd, 0);
    CHECK(one > 0);
    Word after_one = free_ram();
    CHECK(after_one + LEN / 2 < before);
    long two = MAP(one + 4 * 1024 * 1024, LEN, 5, 2, fd, 0);
    CHECK(two > 0 && one != two);
    Word after_two = free_ram();
    /* A fresh copy would consume another 512 KiB. New page tables and
       transient allocator metadata can account for a smaller difference. */
    CHECK(after_two + LEN / 4 >= after_one);
    CHECK(run((void *)one) == 41 && run((void *)two) == 41);
    volatile unsigned char *first = (volatile unsigned char *)one;
    volatile unsigned char *second = (volatile unsigned char *)two;
    CHECK(first[PAGE - 1] == 0 && second[PAGE - 1] == 0);
    CHECK(CALL6(SYS_PWRITE, fd, "Y", 1, PAGE - 1, 0, 0) == 1);
    CHECK(first[PAGE - 1] == 0 && second[PAGE - 1] == 0);
    long changing = MAP(0, PAGE, 5, 2, fd, 0);
    CHECK(changing > 0 && ((volatile char *)changing)[PAGE - 1] == 'Y');
    CHECK(run((void *)changing) == 41);
    CHECK(MAP(one, PAGE, 5, 18, fd, 0) == one);
    CHECK(first[PAGE - 1] == 'Y' && second[PAGE - 1] == 0);
    CHECK(CALL3(SYS_MPROTECT, two, PAGE, 3) == -13);
    CHECK(CALL3(SYS_MPROTECT, two, PAGE, 0) == 0);
    CHECK(CALL3(SYS_MPROTECT, two, PAGE, 1) == 0);
    CHECK(second[PAGE - 1] == 0);
    CHECK(CALL3(SYS_MPROTECT, two, PAGE, 5) == 0);

    long child = CALL6(SYS_CLONE, 17, 0, 0, 0, 0, 0);
    CHECK(child >= 0);
    if (!child) {
        CHECK(run((void *)two) == 41 && second[PAGE - 1] == 0);
        CHECK(CALL3(SYS_MPROTECT, changing, PAGE, 3) == -13);
        char *args[] = {"/sbin/init", "child", 0};
        CALL3(SYS_EXECVE, args[0], args, 0);
        fail(__LINE__);
    }
    int status = 0;
    CHECK(CALL6(SYS_WAIT4, child, &status, 0, 0, 0, 0) == child && status == (37 << 8));
    Word held = free_ram();
    CHECK(CALL3(SYS_MUNMAP, one, LEN, 0) == 0);
    CHECK(CALL3(SYS_MUNMAP, two, LEN, 0) == 0);
    CHECK(CALL3(SYS_MUNMAP, changing, PAGE, 0) == 0);
    CHECK(free_ram() >= held + LEN);
    CHECK(CALL3(SYS_CLOSE, fd, 0, 0) == 0);
    CALL3(SYS_WRITE, 1, "TEXT-SHARING-OK\n", 16);

    fd = OPEN("/resident", 66);
    CHECK(fd >= 0);
#if defined(__aarch64__)
    const unsigned insn[] = {0x52800520, 0xd65f03c0};
#else
    const unsigned char insn[] = {0xb8, 41, 0, 0, 0, 0xc3};
#endif
    CHECK(CALL3(SYS_WRITE, fd, insn, sizeof insn) == sizeof insn);
    long resident = MAP(0, PAGE, 5, 2, fd, 0);
    CHECK(resident > 0 && run((void *)resident) == 41);
    CHECK(((volatile char *)resident)[PAGE - 1] == 0);
    CHECK(CALL3(SYS_MPROTECT, resident, PAGE, 3) == -13);
    CHECK(CALL3(SYS_MUNMAP, resident, PAGE, 0) == 0);
    CHECK(CALL3(SYS_CLOSE, fd, 0, 0) == 0);
    CALL3(SYS_WRITE, 1, "TEXT-RESIDENT-OK\n", 17);
    quit(0);
}

__attribute__((naked)) void _start(void) {
#if defined(__aarch64__)
    __asm__ volatile ("mov x0, sp\nb entry");
#else
    __asm__ volatile ("mov %rsp, %rdi\nandq $-16, %rsp\ncall entry");
#endif
}
