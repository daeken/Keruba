/* SPDX-License-Identifier: MIT */
/* Clock, sleep, interval timer, interruption and resource queries. */
#include "raw-call.h"

struct timespec { long sec, nsec; };
struct timeval { long sec, usec; };
struct timer { struct timeval interval, current; };
struct sysinfo {
    long uptime;
    usize loads[3], totalram, freeram, sharedram, bufferram, totalswap, freeswap;
    unsigned short procs, pad;
    usize totalhigh, freehigh;
    unsigned int mem_unit;
};
_Static_assert(sizeof(struct sysinfo) == 112, "native sysinfo size");

static volatile int signaled;

static void on_alarm(int signal) {
    if (signal == 14)
        signaled = 1;
}

static long fail(char stage) {
    char message[] = "CLOCK-PROBE ERROR 0\n";
    message[18] = stage;
    SAY(message);
    return 1;
}

#define CHECK(test, stage) do { if (!(test)) return fail(stage); } while (0)

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    struct timespec before, after;
    CHECK(CALL2(clock_gettime, 1, &before) == 0, '1');
    CHECK(CALL2(clock_getres, 1, &after) == 0 && after.sec == 0 && after.nsec != 0, '2');
    const struct timespec delay = {0, 2000000};
    CHECK(CALL2(nanosleep, &delay, 0) == 0, '3');
    CHECK(CALL2(clock_gettime, 1, &after) == 0, '3');
    CHECK((after.sec - before.sec) * 1000000000 + after.nsec - before.nsec >= delay.nsec, '3');

    CHECK(install_action(14, (usize)on_alarm, 0) == 0, '4');
    const struct timer start = {{0, 0}, {0, 20000}};
    struct timer previous;
    CHECK(CALL3(setitimer, 0, &start, &previous) == 0, '5');
    const struct timespec longer = {1, 0};
    struct timespec remaining;
    CHECK(CALL2(nanosleep, &longer, &remaining) == -4, '6');
    CHECK(signaled == 1 && remaining.sec == 0 && remaining.nsec > 0 &&
          remaining.nsec < 1000000000, '6');
    CHECK(CALL2(getitimer, 0, &previous) == 0 && previous.current.sec == 0 &&
          previous.current.usec == 0, '7');

    struct sysinfo sysinfo;
    CHECK(CALL1(sysinfo, &sysinfo) == 0 && sysinfo.procs && sysinfo.mem_unit &&
          sysinfo.freeram && sysinfo.freeram <= sysinfo.totalram, '8');
    usize limit[2];
    CHECK(CALL4(prlimit64, 0, 7, 0, limit) == 0 && limit[0] > 2 && limit[0] <= limit[1], '9');
    return SAY("CLOCK-PROBE OK\n") != 15;
}
