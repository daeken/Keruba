/* SPDX-License-Identifier: MIT */
/* A buffer starting at the last user byte crosses out of the user range. */
#include "raw-call.h"

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    if (CALL3(write, 1, 0x3fffffff, 2) != -14)
        return 1;
    return SAY("range-ok\n") != 9;
}
