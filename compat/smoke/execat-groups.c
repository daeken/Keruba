/* SPDX-License-Identifier: MIT */
/* Executable fd identity, unlink, CLOEXEC, forked group isolation. */
#include "raw-call.h"

static unsigned wanted[] = {42, 7}, observed[4], invalid[] = {~0u}, child_group[] = {9};
static const char *const argv_closed[] = {"helper", "c", 0};
static const char *const argv_open[] = {"helper", "o", 0};
static const char *const argv_script[] = {"run", "s", 0};
static const char *const env[] = {0};
static int status;
static long fail(int stage) {
    char n[3];
    n[0] = (char)('0' + stage / 10);
    n[1] = (char)('0' + stage % 10);
    n[2] = '\n';
    call(64, 1, (long)"execat-fail-", 12, 0, 0, 0);
    call(64, 1, (long)n, 3, 0, 0, 0);
    return 1;
}
#define CHECK(x, n)                                                                            \
    do {                                                                                       \
        if (!(x))                                                                              \
            return fail(n);                                                                    \
    } while (0)
static long groups_ok(void) {
    return call(158, 4, (long)observed, 0, 0, 0, 0) == 2 && observed[0] == 7 &&
           observed[1] == 42;
}
static long clone_child(void) { return call(220, 17, 0, 0, 0, 0, 0); }
static long wait_child(long pid) {
    status = -1;
    return call(260, pid, (long)&status, 0, 0, 0, 0) == pid && status == 0;
}
long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    CHECK(call(34, -100, (long)"/proc", 0555, 0, 0, 0) == 0, 39); /* mkdirat */
    CHECK(call(40, (long)"proc", (long)"/proc", (long)"proc", 0, 0, 0) == 0, 40);
    CHECK(call(159, 2, (long)wanted, 0, 0, 0, 0) == 0, 1);
    CHECK(groups_ok(), 2);
    CHECK(call(158, 1, (long)observed, 0, 0, 0, 0) == -22, 21);
    CHECK(groups_ok(), 22);
    CHECK(call(159, 1, 0x40000000, 0, 0, 0, 0) == -14, 3);
    CHECK(groups_ok(), 4);
    CHECK(call(159, 1, (long)invalid, 0, 0, 0, 0) == -22, 5);
    CHECK(groups_ok(), 6);
    long pid = clone_child();
    CHECK(pid >= 0, 7);
    if (pid == 0) {
        if (!groups_ok())
            return 31;
        if (call(159, 1, (long)child_group, 0, 0, 0, 0) != 0)
            return 32;
        return 0;
    }
    CHECK(wait_child(pid), 8);
    CHECK(groups_ok(), 9);
    /* Resolve a symlink to the second hard link. Keep the descriptor while
     * renaming and unlinking that entry, then reuse its directory slot. */
    CHECK(call(37, -100, (long)"/helper", -100, (long)"/alias", 0, 0) == 0, 23);
    CHECK(call(36, (long)"alias", -100, (long)"/via", 0, 0, 0) == 0, 24);

    /* An fd script uses the resolved interpreter's entry name. A script
     * descriptor that would close at exec must be refused before entry. */
    long script = call(56, -100, (long)"/script", 0xc1, 0755, 0, 0);
    CHECK(script == 3, 30);
    CHECK(call(64, script, (long)"#!/via\n", 7, 0, 0, 0) == 7, 31);
    CHECK(call(57, script, 0, 0, 0, 0, 0) == 0, 32);
    script = call(56, -100, (long)"/script", 0x80000, 0, 0, 0);
    CHECK(script == 3, 33);
    CHECK(call(281, script, (long)"", (long)argv_script, (long)env, 0x1000, 0) == -2, 34);
    CHECK(call(25, script, 2, 0, 0, 0, 0) == 0, 35);
    pid = clone_child();
    CHECK(pid >= 0, 36);
    if (pid == 0) {
        call(281, script, (long)"", (long)argv_script, (long)env, 0x1000, 0);
        return 41;
    }
    CHECK(wait_child(pid), 37);
    CHECK(call(57, script, 0, 0, 0, 0, 0) == 0, 38);

    long fd = call(56, -100, (long)"/via", 0x80000, 0, 0, 0);
    CHECK(fd == 3, 10);
    CHECK(call(38, -100, (long)"/alias", -100, (long)"/renamed", 0, 0) == 0, 25);
    CHECK(call(35, -100, (long)"/renamed", 0, 0, 0, 0) == 0, 26);
    CHECK(call(37, -100, (long)"/helper", -100, (long)"/alias", 0, 0) == 0, 27);
    CHECK(call(38, -100, (long)"/alias", -100, (long)"/other", 0, 0) == 0, 28);
    CHECK(call(35, -100, (long)"/other", 0, 0, 0, 0) == 0, 29);
    CHECK(call(35, -100, (long)"/helper", 0, 0, 0, 0) == 0, 11); /* unlinkat */
    CHECK(call(281, fd, (long)"", (long)argv_closed, (long)env, 0, 0) == -2, 12);
    CHECK(call(25, fd, 1, 0, 0, 0, 0) == 1, 13);
    for (int i = 0; i < 2; i++) {
        if (i == 1)
            CHECK(call(25, fd, 2, 0, 0, 0, 0) == 0, 14); /* F_SETFD */
        pid = clone_child();
        CHECK(pid >= 0, 15);
        if (pid == 0) {
            const char *const *av = i ? argv_open : argv_closed;
            call(281, fd, (long)"", (long)av, (long)env, 0x1000, 0);
            return 40;
        }
        CHECK(wait_child(pid), 16 + i);
        CHECK(groups_ok(), 18 + i);
    }
    CHECK(call(64, 1, (long)"execat-groups-ok\n", 17, 0, 0, 0) == 17, 20);
    return 0;
}
