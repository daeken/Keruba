/* SPDX-License-Identifier: MIT */
#include "raw-call.h"

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    return CALL2(fcntl, 3, 1) != -9 || CALL2(fcntl, 4, 1) != -9 || CALL2(fcntl, 10, 1) != 0;
}
