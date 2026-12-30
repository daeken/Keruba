/* SPDX-License-Identifier: MIT */
#include "raw-call.h"

static unsigned groups[4];
long guest_main(long argc, char **argv) {
    if (argc != 2)
        return 10;
    long fd = call(25, 3, 1, 0, 0, 0, 0); /* fcntl(F_GETFD) */
    if (argv[1][0] == 'c') {
        if (fd != -9)
            return 11;
    } else if (argv[1][0] == 'o') {
        if (fd != 0)
            return 12;
    } else
        return 13;
    if (call(158, 4, (long)groups, 0, 0, 0, 0) != 2 || groups[0] != 7 || groups[1] != 42)
        return 14;
    return 0;
}
