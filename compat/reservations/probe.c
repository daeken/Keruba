/* SPDX-License-Identifier: MIT */
/* Freestanding PID 1 for anonymous private mapping compatibility. */
#ifdef __x86_64__
#include "../x86_64/smoke/raw-call.h"
#define NATIVE(arm, x86) x86
#define raw raw_call
#else
#include "../smoke/raw-call.h"
#define NATIVE(arm, x86) arm
#define raw call
#endif

#define SYSCALL(arm, x86, a, b, c, d, e, f) \
    raw(NATIVE(arm, x86), (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f))
#define REQUIRE(condition) do { if (!(condition)) fail(__LINE__); } while (0)

enum {
    PAGE = 4096, MIB = 1 << 20, REGION = 2 * MIB, RESERVATIONS = 33,
    PROT_NONE = 0, PROT_RW = 3,
    MAP_PRIVATE_ANONYMOUS = 0x22, MAP_FIXED = 0x10, MAP_FIXED_NOREPLACE = 0x100000,
    EEXIST_NUM = 17, EINTR_NUM = 4,
};

static const char *current;
static int child;

static _Noreturn void exit_child(unsigned status)
{
    SYSCALL(93, 60, status, 0, 0, 0, 0, 0);
    for (;;) {}
}

static _Noreturn void power_down(void)
{
    SYSCALL(142, 169, 0xfee1deadU, 672274793, 0x4321fedc, 0, 0, 0);
    exit_child(99);
}

static void frame(const char *kind, const char *id, unsigned value)
{
    const char *prefix = "RESERVATIONS v1 ";
    char line[96];
    unsigned n = 0;
    while (*prefix) line[n++] = *prefix++;
    while (*kind) line[n++] = *kind++;
    if (id) {
        line[n++] = ' ';
        while (*id) line[n++] = *id++;
        line[n++] = ' ';
        char digits[12];
        unsigned used = 0;
        do {
            digits[used++] = (char)('0' + value % 10);
        } while ((value /= 10) != 0);
        while (used) line[n++] = digits[--used];
    }
    line[n++] = '\n';
    if (SYSCALL(64, 1, 1, line, n, 0, 0, 0) != n) exit_child(98);
}

static _Noreturn void fail(unsigned line)
{
    if (child) exit_child(1 + line % 126);
    frame("FAIL", current, line);
    power_down();
}

static long map(unsigned long start, unsigned long length, int prot, int fixed)
{
    return SYSCALL(222, 9, start, length, prot, MAP_PRIVATE_ANONYMOUS | fixed, -1, 0);
}

static void reserve(unsigned long start, unsigned long length)
{
    REQUIRE(map(start, length, PROT_NONE, MAP_FIXED_NOREPLACE) == (long)start);
}

static void occupied(unsigned long start, unsigned long length)
{
    REQUIRE(map(start, length, PROT_NONE, MAP_FIXED_NOREPLACE) == -EEXIST_NUM);
}

static void protect(unsigned long start, unsigned long length, int prot)
{
    REQUIRE(SYSCALL(226, 10, start, length, prot, 0, 0, 0) == 0);
}

static void release(unsigned long start, unsigned long length)
{
    REQUIRE(SYSCALL(215, 11, start, length, 0, 0, 0, 0) == 0);
}

static void mark(unsigned long page, unsigned char value)
{
    volatile unsigned char *bytes = (volatile unsigned char *)page;
    bytes[0] = value;
    bytes[PAGE / 2] = value;
    bytes[PAGE - 1] = value;
}

static void contents(unsigned long page, unsigned char mark_value)
{
    const volatile unsigned char *bytes = (const volatile unsigned char *)page;
    for (unsigned i = 0; i < PAGE; ++i) {
        unsigned char expected = i == 0 || i == PAGE / 2 || i == PAGE - 1 ? mark_value : 0;
        REQUIRE(bytes[i] == expected);
    }
}

static void large_reservation(void)
{
    current = "reserve_96_mib";
    long mapping = map(0, 96 * MIB, PROT_NONE, 0);
    REQUIRE(mapping > 0 && mapping % PAGE == 0);
    unsigned long start = (unsigned long)mapping;
    unsigned long end = start + 96 * MIB;
    occupied(start, PAGE);
    occupied(end - PAGE, PAGE);
    release(start, 96 * MIB);
    reserve(start, PAGE);
    reserve(end - PAGE, PAGE);
    release(start, PAGE);
    release(end - PAGE, PAGE);
    frame("CASE", current, 96);
}

static void many_reservations(const char *id, unsigned long stride)
{
    current = id;
    const unsigned long start = 0x18000000;
    for (unsigned i = 0; i < RESERVATIONS; ++i) reserve(start + i * stride, PAGE);
    for (unsigned i = 0; i < RESERVATIONS; ++i) occupied(start + i * stride, PAGE);
    for (unsigned i = 0; i < RESERVATIONS; ++i) release(start + i * stride, PAGE);
    frame("CASE", current, RESERVATIONS);
}

static void conflict_release(void)
{
    current = "noreplace_conflict_release";
    const unsigned long start = 0x18000000;
    reserve(start, 3 * PAGE);
    occupied(start + PAGE, PAGE);
    release(start + PAGE, PAGE);
    occupied(start, PAGE);
    occupied(start + 2 * PAGE, PAGE);
    reserve(start + PAGE, PAGE);
    occupied(start + PAGE, PAGE);
    release(start, 3 * PAGE);
    reserve(start, 3 * PAGE);
    release(start, 3 * PAGE);
    frame("CASE", current, 1);
}

static void activate_subrange(void)
{
    current = "activate_subrange_zeroes";
    const unsigned long start = 0x20000000;
    const unsigned long first = start + REGION - PAGE;
    reserve(start, 3 * REGION);
    protect(first, 3 * PAGE, PROT_RW);
    for (unsigned i = 0; i < 3; ++i) {
        contents(first + i * PAGE, 0);
        mark(first + i * PAGE, (unsigned char)('a' + i));
    }
    occupied(first - PAGE, PAGE);
    occupied(first + 3 * PAGE, PAGE);
    frame("CASE", current, 3);

    current = "hide_restore_preserves";
    protect(first, 3 * PAGE, PROT_NONE);
    occupied(first + PAGE, PAGE);
    protect(first, 3 * PAGE, PROT_RW);
    for (unsigned i = 0; i < 3; ++i) contents(first + i * PAGE, (unsigned char)('a' + i));
    release(start, 3 * REGION);
    frame("CASE", current, 3);
}

static void partial_replacement(void)
{
    current = "partial_unmap_replace";
    const unsigned long start = 0x1dfff000;
    reserve(start, 7 * PAGE);
    protect(start, PAGE, PROT_RW);
    protect(start + 3 * PAGE, PAGE, PROT_RW);
    protect(start + 6 * PAGE, PAGE, PROT_RW);
    mark(start, 'a');
    mark(start + 3 * PAGE, 'b');
    mark(start + 6 * PAGE, 'c');

    release(start + PAGE, 2 * PAGE);
    occupied(start, 7 * PAGE);
    reserve(start + PAGE, PAGE);
    long replacement = map(start + 2 * PAGE, 3 * PAGE, PROT_NONE, MAP_FIXED);
    REQUIRE(replacement == (long)(start + 2 * PAGE));
    occupied(start + 5 * PAGE, PAGE);
    protect(start + PAGE, 4 * PAGE, PROT_RW);
    for (unsigned i = 1; i < 5; ++i) contents(start + i * PAGE, 0);
    contents(start, 'a');
    contents(start + 6 * PAGE, 'c');
    release(start, 7 * PAGE);
    reserve(start, 7 * PAGE);
    release(start, 7 * PAGE);
    frame("CASE", current, 1);
}

static void fork_snapshot(void)
{
    current = "fork_snapshot_independence";
    const unsigned long start = 0x22000000;
    const unsigned long hidden = start + PAGE;
    const unsigned long untouched = start + 8 * MIB;
    reserve(start, 12 * MIB);
    protect(start, 2 * PAGE, PROT_RW);
    mark(start, 'a');
    mark(hidden, 'b');
    protect(hidden, PAGE, PROT_NONE);

    long pid = SYSCALL(220, 56, 17, 0, 0, 0, 0, 0);
    REQUIRE(pid >= 0);
    if (pid == 0) {
        child = 1;
        occupied(hidden, PAGE);
        occupied(untouched, PAGE);
        contents(start, 'a');
        protect(hidden, PAGE, PROT_RW);
        contents(hidden, 'b');
        protect(untouched, PAGE, PROT_RW);
        contents(untouched, 0);
        mark(start, 'x');
        mark(hidden, 'y');
        mark(untouched, 'z');
        release(untouched + PAGE, PAGE);
        reserve(untouched + PAGE, PAGE);
        release(untouched + PAGE, PAGE);
        exit_child(37);
    }
    int status = -1;
    long waited;
    do {
        waited = SYSCALL(260, 61, pid, &status, 0, 0, 0, 0);
    } while (waited == -EINTR_NUM);
    REQUIRE(waited == pid && status == (37 << 8));
    occupied(hidden, PAGE);
    occupied(untouched, PAGE);
    occupied(untouched + PAGE, PAGE);
    contents(start, 'a');
    protect(hidden, PAGE, PROT_RW);
    contents(hidden, 'b');
    protect(untouched, PAGE, PROT_RW);
    contents(untouched, 0);
    release(start, 12 * MIB);
    frame("CASE", current, 1);
}

int guest_main(void)
{
    frame("BEGIN", 0, 0);
    large_reservation();
    many_reservations("adjacent_33", PAGE);
    many_reservations("spaced_33", REGION);
    conflict_release();
    activate_subrange();
    partial_replacement();
    fork_snapshot();
    frame("END", 0, 0);
    power_down();
}
