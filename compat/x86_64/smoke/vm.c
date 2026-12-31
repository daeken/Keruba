/* SPDX-License-Identifier: MIT */
/* Anonymous mappings, permissions, withdrawal and zeroed reuse. */
#include "raw-call.h"

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    const long page = 4096;
    long addr = raw_call(SYS_mmap, 0, 2 * page, 3, 0x22, -1, 0);
    if (addr < 0)
        return 1;
    volatile long *first = (long *)addr;
    volatile long *second = (long *)(addr + page);
    if (*first)
        return 2;
    *first = 0x55;
    *second = 0x77;
    if (CALL3(mprotect, second, page, 0) || CALL3(write, 1, second, 1) != -14)
        return 3;
    if (CALL3(mprotect, second, page, 3) || *second != 0x77 || *first != 0x55)
        return 4;
    if (CALL2(munmap, first, 2 * page) || CALL3(write, 1, first, 1) != -14)
        return 5;
    if (raw_call(SYS_mmap, addr, 2 * page, 3, 0x32, -1, 0) != addr || *first || *second)
        return 6;
    if (CALL2(munmap, first, 2 * page))
        return 7;
    return SAY("vm-ok\n") != 6;
}
