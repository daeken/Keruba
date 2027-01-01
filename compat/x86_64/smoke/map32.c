/* SPDX-License-Identifier: MIT */
/* Run on Linux x86-64 or Keruba x86-64 with the dynamic-ram feature. */
#include "raw-call.h"

enum {
    PAGE = 4096, GUARD_PAGES = 70,
    READ_WRITE = 3, PRIVATE_ANON = 0x22, MAP_32BIT = 0x40,
    FIXED = 0x10, NOREPLACE = 0x100000,
    EFAULT = 14, EEXIST = 17,
};

#define REQUIRE(expr, stage) do { \
    if (!(expr)) { SAY("map32-fail-" #stage "\n"); return stage; } \
} while (0)

static long map(long address, long pages, long prot, long flags) {
    return raw_call(SYS_mmap, address, pages * PAGE, prot, PRIVATE_ANON | flags, -1, 0);
}

static int low(long address, long pages) {
    return address > 0 && address % PAGE == 0 && address + pages * PAGE <= (1L << 31);
}

static long inaccessible(long address) {
    return CALL3(write, 1, address, 1) == -EFAULT;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    long initial = map(0x100000000L, 2, READ_WRITE, MAP_32BIT);
    REQUIRE(low(initial, 2), 1);
    volatile unsigned long *data = (volatile unsigned long *)initial;
    REQUIRE(*data == 0, 2);
    *data = 0xfeed;

    long guard = map(initial, GUARD_PAGES, 0, MAP_32BIT);
    REQUIRE(low(guard, GUARD_PAGES), 3);
    REQUIRE(guard + GUARD_PAGES * PAGE <= initial || initial + 2 * PAGE <= guard, 4);
    const long tail = guard + (GUARD_PAGES - 1) * PAGE;
    REQUIRE(inaccessible(guard) && inaccessible(tail), 5);
    REQUIRE(CALL3(mprotect, guard + PAGE, PAGE, READ_WRITE) == 0, 6);
    volatile unsigned long *exposed = (volatile unsigned long *)(guard + PAGE);
    REQUIRE(*exposed == 0 && *data == 0xfeed && inaccessible(tail), 7);
    *exposed = 0xface;

    const long high = 0x108000000L;
    REQUIRE(map(high, 1, READ_WRITE, FIXED | MAP_32BIT) == high, 8);
    volatile unsigned long *upper = (volatile unsigned long *)high;
    *upper = 0xcafe;
    REQUIRE(map(guard, 1, READ_WRITE, NOREPLACE | MAP_32BIT) == -EEXIST, 9);
    REQUIRE(inaccessible(guard) && *exposed == 0xface && *upper == 0xcafe, 10);

    REQUIRE(CALL2(munmap, initial + PAGE, PAGE) == 0, 11);
    REQUIRE(map(initial + PAGE, 1, READ_WRITE, NOREPLACE | MAP_32BIT) == initial + PAGE, 12);
    REQUIRE(*(volatile unsigned long *)(initial + PAGE) == 0 && *data == 0xfeed, 13);

    long child = CALL0(fork);
    REQUIRE(child >= 0, 14);
    if (child == 0) {
        REQUIRE(inaccessible(tail), 15);
        REQUIRE(CALL3(mprotect, tail, PAGE, READ_WRITE) == 0, 16);
        volatile unsigned long *child_data = (volatile unsigned long *)tail;
        REQUIRE(*child_data == 0, 17);
        *child_data = 0x1bad;
        return 0;
    }
    int status = -1;
    REQUIRE(wait_status(child, &status) == child && status == 0, 18);
    REQUIRE(inaccessible(tail) && *exposed == 0xface && *data == 0xfeed, 19);

    REQUIRE(CALL2(munmap, guard, GUARD_PAGES * PAGE) == 0, 20);
    REQUIRE(CALL2(munmap, initial, 2 * PAGE) == 0 && CALL2(munmap, high, PAGE) == 0, 21);
    REQUIRE(inaccessible(guard) && inaccessible(initial) && inaccessible(high), 22);
    return SAY("map32-ok\n") != 9;
}
