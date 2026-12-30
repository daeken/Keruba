/* SPDX-License-Identifier: MIT */
/* PR_GET_NAME/PR_SET_NAME and task-name inheritance in the /init process. */
#include "raw-call.h"

#define PR_SET_NAME 15
#define PR_GET_NAME 16
#define EFAULT 14
static const char long_name[] = "abcdefghijklmnopqrs";
/* No terminator is present in this 15-byte input. */
static const char exact_name[15] = {'0', '1', '2', '3', '4', '5', '6', '7',
                                    '8', '9', 'a', 'b', 'c', 'd', 'e'};
static const char short_name[] = {'Q', 0, 'X', 'Y', 0};
static const char child_name[] = "child";
static char actual[18];
static int child_status;

static long fail(int stage) {
    char number[] = {(char)('0' + stage / 10), (char)('0' + stage % 10), '\n'};
    call(64, 1, (long)"task-name-fail-", 15, 0, 0, 0);
    call(64, 1, (long)number, 3, 0, 0, 0);
    return stage;
}
#define CHECK(x, n) do { if (!(x)) return fail(n); } while (0)

static long set_name(const char *name) {
    return call(167, PR_SET_NAME, (long)name, 0, 0, 0, 0);
}
static long get_matches(const char *name, int length) {
    for (int i = 0; i < 18; ++i)
        actual[i] = (char)0x7f;
    if (call(167, PR_GET_NAME, (long)actual, 0, 0, 0, 0) != 0)
        return 0;
    for (int i = 0; i < 16; ++i)
        if (actual[i] != (i < length ? name[i] : 0))
            return 0;
    return actual[16] == 0x7f && actual[17] == 0x7f;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    CHECK(get_matches("init", 4), 1);
    CHECK(set_name(long_name) == 0, 2);
    CHECK(get_matches("abcdefghijklmno", 15), 3);
    CHECK(set_name(exact_name) == 0, 4);
    CHECK(get_matches("0123456789abcde", 15), 5);
    CHECK(set_name(short_name) == 0, 6);
    CHECK(get_matches("Q", 1), 7);
    CHECK(set_name((const char *)0x40000000) == -EFAULT, 8);
    CHECK(get_matches("Q", 1), 9);
    CHECK(call(167, PR_GET_NAME, 0x40000000, 0, 0, 0, 0) == -EFAULT, 10);
    CHECK(get_matches("Q", 1), 11);
    long child = call(220, 17, 0, 0, 0, 0, 0); /* clone(SIGCHLD) */
    CHECK(child >= 0, 12);
    if (child == 0) {
        CHECK(get_matches("Q", 1), 21);
        CHECK(set_name(child_name) == 0, 22);
        CHECK(get_matches("child", 5), 23);
        return 0;
    }
    CHECK(call(260, child, (long)&child_status, 0, 0, 0, 0) == child, 13);
    CHECK(child_status == 0, 14);
    CHECK(get_matches("Q", 1), 15);
    CHECK(call(64, 1, (long)"task-name-ok\n", 13, 0, 0, 0) == 13, 16);
    return 0;
}
