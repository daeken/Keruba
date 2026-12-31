/* SPDX-License-Identifier: MIT */
/* Freestanding PID 1 with compile-time selection of a diagnostic scenario. */
#ifdef __x86_64__
#include "../x86_64/smoke/raw-call.h"
#define NATIVE(arm, x86) x86
#define native_call raw_call
#else
#include "../smoke/raw-call.h"
#define NATIVE(arm, x86) arm
#define native_call call
#endif

#define SYS(arm, x86, a, b, c, d, e, f) \
    native_call(NATIVE(arm, x86), (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f))
#define CHECK(value) do { if (!(value)) fail(); } while (0)
#define MARK(line) CHECK(SYS(64, 1, 1, line "\n", sizeof(line), 0, 0, 0) == sizeof(line))

static _Noreturn void shutdown(void)
{
    SYS(142, 169, 0xfee1deadU, 672274793, 0x4321fedc, 0, 0, 0);
    SYS(93, 60, 99, 0, 0, 0, 0, 0);
    for (;;) {}
}

static _Noreturn void fail(void)
{
    const char line[] = "DIAG guest failure\n";
    SYS(64, 1, 1, line, sizeof(line) - 1, 0, 0, 0);
    shutdown();
}

#if DIAG_MODE == 1

static long duplicate_stdout(void)
{
    return SYS(23, 32, 1, 0, 0, 0, 0, 0);
}

static void close_fd(long fd)
{
    CHECK(SYS(57, 3, fd, 0, 0, 0, 0, 0) == 0);
}

int guest_main(void)
{
    enum { NOFILE = 7, DESCRIPTOR_CAP = 64, EMFILE_NUM = 24 };
    unsigned long limits[2];
    int held[DESCRIPTOR_CAP];
    unsigned count = 0;
    MARK("DIAG fd-limit begin");
    CHECK(SYS(261, 302, 0, NOFILE, 0, limits, 0, 0) == 0);
    /* Keruba's default table is already bounded. Cap Linux's soft limit to
     * the same number when it would otherwise admit more descriptors. */
    if (limits[0] > DESCRIPTOR_CAP) {
        limits[0] = DESCRIPTOR_CAP;
        CHECK(SYS(261, 302, 0, NOFILE, limits, 0, 0, 0) == 0);
    }
    for (;;) {
        long next = duplicate_stdout();
        if (next == -EMFILE_NUM) break;
        CHECK(count < DESCRIPTOR_CAP && next >= 0 && next < DESCRIPTOR_CAP);
        CHECK(count == 0 || next > held[count - 1]);
        held[count++] = (int)next;
    }
    CHECK(count > 0);
    MARK("DIAG fd-limit emfile");

    long freed = held[--count];
    close_fd(freed);
    CHECK(duplicate_stdout() == freed);
    close_fd(freed);
    long first = held[0];
    while (count > 0) close_fd(held[--count]);
    CHECK(duplicate_stdout() == first);
    close_fd(first);
    MARK("DIAG fd-limit recovered");
    MARK("DIAG fd-limit shutdown");
    shutdown();
}

#elif DIAG_MODE == 2

int guest_main(void)
{
    int pipe_fds[2];
    char byte;
    MARK("DIAG blocked-read begin");
    CHECK(SYS(59, 293, pipe_fds, 0, 0, 0, 0, 0) == 0);
    MARK("DIAG blocked-read ready");
    /* Keep both ends open in PID 1. There is no writer, child or timer. */
    SYS(63, 0, pipe_fds[0], &byte, 1, 0, 0, 0);
    fail();
}

#elif DIAG_MODE == 3

int guest_main(void)
{
    enum { PAGE = 4096 };
    MARK("DIAG shared-write begin");
    long fd = SYS(56, 257, -100, "/diagnostic-shared", 2, 0, 0, 0);
    CHECK(fd >= 0);
    long address = SYS(222, 9, 0, PAGE, 3, 1, fd, 0);
    CHECK(address > 0);
    volatile unsigned char *page = (volatile unsigned char *)address;
    CHECK(page[0] == 'A' && page[PAGE - 1] == 'A');
    /* The mapping is the final owner when it becomes eligible for drain. */
    CHECK(SYS(57, 3, fd, 0, 0, 0, 0, 0) == 0);
    MARK("DIAG shared-write mapped");
    page[0] = 'B';
    page[PAGE - 1] = 'C';
    MARK("DIAG shared-write dirty");
    CHECK(SYS(215, 11, address, PAGE, 0, 0, 0, 0) == 0);
    MARK("DIAG shared-write unmapped");
    MARK("DIAG shared-write shutdown");
    shutdown();
}

#else
#error DIAG_MODE must be 1, 2 or 3
#endif
