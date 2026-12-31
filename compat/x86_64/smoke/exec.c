/* SPDX-License-Identifier: MIT */
/* Fork and vfork preserve close-on-exec across failure and apply it on exec. */
#include "raw-call.h"

long vfork_exec(const char *path, const char *const argv[], const char *const env[]);

static const char *const args[] = {"/helper", 0};
static const char *const env[] = {0};

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    int pipe[2];
    if (CALL2(pipe2, pipe, 0x80000) || pipe[0] != 3 || pipe[1] != 4)
        return 1;
    if (CALL3(dup3, pipe[0], 10, 0) != 10 || CALL2(fcntl, pipe[0], 1) != 1 || CALL2(fcntl, 10, 1))
        return 2;
    if (CALL3(execve, "/missing", args, env) != -2 || CALL2(fcntl, pipe[0], 1) != 1)
        return 3;
    char copy;
    if (CALL3(write, pipe[1], "X", 1) != 1 || CALL3(read, pipe[0], &copy, 1) != 1 || copy != 'X')
        return 4;

    int status;
    long child = CALL0(fork);
    if (child < 0)
        return 5;
    if (child == 0) {
        CALL3(execve, args[0], args, env);
        return 5;
    }
    if (wait_status(child, &status) != child || status)
        return 6;
    child = vfork_exec(args[0], args, env);
    if (child <= 0 || wait_status(child, &status) != child || status)
        return 7;
    return SAY("exec-ok\n") != 8;
}
