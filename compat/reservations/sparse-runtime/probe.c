/* Freestanding Linux ABI probe, with x86-64 syscall numbers as internal IDs. */
typedef unsigned long Word;

enum {
    SYS_WRITE = 1,
    SYS_MMAP = 9,
    SYS_MPROTECT = 10,
    SYS_MUNMAP = 11,
    SYS_CLONE = 56,
    SYS_EXIT = 60,
    SYS_WAIT4 = 61,
    SYS_SYSINFO = 99,
};


static long syscall6(long nr, Word a, Word b, Word c, Word d, Word e, Word f) {
#if defined(__aarch64__)
    long arm;
    switch (nr) {
    case SYS_WRITE: arm = 64; break;
    case SYS_MMAP: arm = 222; break;
    case SYS_MPROTECT: arm = 226; break;
    case SYS_MUNMAP: arm = 215; break;
    case SYS_CLONE: arm = 220; break;
    case SYS_EXIT: arm = 93; break;
    case SYS_WAIT4: arm = 260; break;
    case SYS_SYSINFO: arm = 179; break;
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
#define MAP(hint, len, perm, flags, fd, off) CALL6(SYS_MMAP, hint, len, perm, flags, fd, off)
#define PAGE 4096

static __attribute__((noreturn)) void quit(int code) {
    CALL3(SYS_EXIT, code, 0, 0);
    for (;;) {}
}
static __attribute__((noreturn)) void fail(unsigned line) {
    char code[] = "GUARD FAIL 000\n";
    code[11] = '0' + line / 100;
    code[12] = '0' + line / 10 % 10;
    code[13] = '0' + line % 10;
    CALL3(SYS_WRITE, 1, code, sizeof code - 1);
    quit(1);
}
#define CHECK(c) do { if (!(c)) fail(__LINE__); } while (0)

static Word free_ram(void) {
    Word sys[14];
    CHECK(CALL3(SYS_SYSINFO, sys, 0, 0) == 0);
    return sys[5];
}

#define START (1UL << 32)
#define END (17UL << 32)
#define CHUNK (128UL << 20)
#define NONE 0
#define READ 1
#define RW 3
#define ANONYMOUS 0x22
#define FIXED 0x10
#define NOREPLACE 0x100000
#define GUARD_FAILED (-12)
#define ACCESS_FAILED (-14)

static long anonymous(Word address, Word len, Word perm, Word flags) {
    return MAP(address, len, perm, ANONYMOUS | flags, -1, 0);
}
static int inaccessible(Word address) {
    return CALL3(SYS_WRITE, 1, address, 1) == ACCESS_FAILED;
}

__attribute__((noreturn, used, noinline)) static void entry(const Word *initial) {
    (void)initial;
    Word before = free_ram();
    Word middle = START + CHUNK;
    Word near = middle - PAGE;
    CHECK(anonymous(near, 2 * PAGE, NONE, NOREPLACE) == (long)near);
    CHECK(free_ram() < before);
    CHECK(anonymous(near, PAGE, NONE, NOREPLACE) == -17);
    CHECK(CALL3(SYS_MPROTECT, near, PAGE, RW) == 0);
    volatile unsigned char *first = (volatile unsigned char *)near;
    volatile unsigned char *second = (volatile unsigned char *)middle;
    CHECK(*first == 0);
    *first = 0x45;
    CHECK(inaccessible(middle));
    CHECK(anonymous(near, 2 * PAGE, NONE, FIXED) == (long)near);
    CHECK(inaccessible(near) && inaccessible(middle));
    Word still_guarded = free_ram();
    CHECK(CALL3(SYS_MPROTECT, near, 3 * PAGE, READ) == GUARD_FAILED);
    CHECK(free_ram() == still_guarded && inaccessible(near) && inaccessible(middle));
    CHECK(CALL3(SYS_MPROTECT, near, 2 * PAGE, RW) == 0);
    CHECK(*first == 0 && *second == 0);
    *second = 0x78;
    CHECK(anonymous(near, PAGE, NONE, FIXED) == (long)near);
    CHECK(inaccessible(near) && *second == 0x78);
    CHECK(CALL3(SYS_MUNMAP, near, 2 * PAGE, 0) == 0);
    CHECK(free_ram() == before);

#if defined(__x86_64__)
    long low = anonymous(0, PAGE, NONE, 0x40);
    CHECK(low > 0 && low < (1L << 31));
    CHECK(inaccessible((Word)low));
    CHECK(CALL3(SYS_MPROTECT, low, PAGE, RW) == 0);
    CHECK(*(volatile unsigned char *)low == 0);
    CHECK(CALL3(SYS_MUNMAP, low, PAGE, 0) == 0);
    CHECK(free_ram() == before);
#endif

    CHECK(anonymous(START, PAGE, NONE, NOREPLACE) == (long)START);
    CHECK(anonymous(END - PAGE, PAGE, NONE, NOREPLACE) == (long)(END - PAGE));
    Word held = free_ram();
    long child = CALL6(SYS_CLONE, 17, 0, 0, 0, 0, 0);
    CHECK(child >= 0);
    if (!child) {
        CHECK(CALL3(SYS_MPROTECT, START, PAGE, RW) == 0);
        *(volatile unsigned char *)START = 0x99;
        CHECK(anonymous(START + 5 * CHUNK, PAGE, NONE, NOREPLACE) == (long)(START + 5 * CHUNK));
        quit(0);
    }
    int status = -1;
    CHECK(CALL6(SYS_WAIT4, child, &status, 0, 0, 0, 0) == child && status == 0);
    CHECK(free_ram() == held);
    CHECK(inaccessible(START) && inaccessible(END - PAGE));
    CHECK(CALL3(SYS_MUNMAP, START, PAGE, 0) == 0);
    CHECK(CALL3(SYS_MUNMAP, END - PAGE, PAGE, 0) == 0);
    CHECK(free_ram() == before);
    CALL3(SYS_WRITE, 1, "GUARD-BOUNDARY-FORK-OK\n", 23);

    CHECK(anonymous(START, END - START, NONE, NOREPLACE) == (long)START);
    Word full = free_ram();
    CHECK(full + 512 * PAGE <= before);
    CHECK(full + 530 * PAGE >= before);
    CHECK(CALL3(SYS_MPROTECT, END - 2 * PAGE, 2 * PAGE, RW) == 0);
    CHECK(*(volatile unsigned char *)(END - PAGE) == 0);
    CHECK(CALL3(SYS_MUNMAP, START, END - START, 0) == 0);
    CHECK(free_ram() == before);
    CALL3(SYS_WRITE, 1, "GUARD-64G-OK\n", 13);

#if defined(PRESSURE)
    CHECK(anonymous(START, PAGE, RW, NOREPLACE) == (long)START);
    *(volatile unsigned char *)START = 0x61;
    Word safe = START + 4 * CHUNK;
    CHECK(anonymous(safe, 4UL << 20, NONE, NOREPLACE) == (long)safe);
    Word bulk_size = (free_ram() - (1536UL << 10)) & ~(PAGE - 1UL);
    Word bulk = START + 8 * CHUNK;
    CHECK(anonymous(bulk, bulk_size, RW, NOREPLACE) == (long)bulk);
    Word pressure = free_ram();
    CHECK(pressure < 512 * PAGE);
    CHECK(anonymous(START, END - START, NONE, FIXED) == GUARD_FAILED);
    CHECK(*(volatile unsigned char *)START == 0x61 && inaccessible(safe));
    CHECK(free_ram() == pressure);
    CHECK(CALL3(SYS_MPROTECT, safe, 4UL << 20, RW) == GUARD_FAILED);
    CHECK(inaccessible(safe) && free_ram() == pressure);
    CHECK(CALL6(SYS_CLONE, 17, 0, 0, 0, 0, 0) == GUARD_FAILED);
    CHECK(inaccessible(safe) && free_ram() == pressure);
    CHECK(CALL3(SYS_MUNMAP, bulk, bulk_size, 0) == 0);
    CHECK(CALL3(SYS_MUNMAP, safe, 4UL << 20, 0) == 0);
    CHECK(CALL3(SYS_MUNMAP, START, PAGE, 0) == 0);
    CHECK(free_ram() == before);
    CALL3(SYS_WRITE, 1, "GUARD-ROLLBACK-OK\n", 18);
#endif
    quit(0);
}

__attribute__((naked)) void _start(void) {
#if defined(__aarch64__)
    __asm__ volatile ("mov x0, sp\nb entry");
#else
    __asm__ volatile ("mov %rsp, %rdi\nandq $-16, %rsp\ncall entry");
#endif
}
