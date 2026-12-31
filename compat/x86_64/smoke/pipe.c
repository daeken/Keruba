/* SPDX-License-Identifier: MIT */
/* Fork, shared pipe, EOF after the final writer and wait status. */
#include "raw-call.h"

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    int pipe[2];
    if (CALL2(pipe2, pipe, 0))
        return 1;
    long child = CALL0(fork);
    if (child < 0)
        return 2;
    if (child == 0) {
        return CALL1(close, pipe[0]) || CALL3(write, pipe[1], "P", 1) != 1 ||
               CALL1(close, pipe[1]);
    }
    char byte;
    int status;
    if (CALL1(close, pipe[1]) || CALL3(read, pipe[0], &byte, 1) != 1 || byte != 'P' ||
        CALL3(read, pipe[0], &byte, 1) != 0 || CALL1(close, pipe[0]) ||
        wait_status(child, &status) != child || status)
        return 3;
    return SAY("pipe-ok\n") != 8;
}
