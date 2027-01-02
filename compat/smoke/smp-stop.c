/* SPDX-License-Identifier: MIT */
/* Start CPU-bound children on the other CPUs, then request guest poweroff
 * while the children are still live. Each pipe byte reports a checked CPU. */
#include "raw-call.h"

enum {
    CLOSE = 57, PIPE2 = 59, READ = 63, WRITE = 64, SETAFFINITY = 122,
    GETAFFINITY = 123, REBOOT = 142, GETCPU = 168, CLONE = 220, SIGCHLD = 17,
};

static int ready[2];

static int pin(unsigned cpu) {
    usize bit = 1UL << cpu;
    unsigned observed = ~0U;
    return call(SETAFFINITY, 0, sizeof(bit), (long)&bit, 0, 0, 0) == 0 &&
           call(GETCPU, (long)&observed, 0, 0, 0, 0, 0) == 0 && observed == cpu;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    usize mask = 0;
    if (call(GETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0) != sizeof(mask) ||
        (mask != 3 && mask != 7 && mask != 15 && mask != 255) || !pin(0)) return 1;
    if (call(PIPE2, (long)ready, 0, 0, 0, 0, 0) != 0) return 2;
    for (unsigned cpu = 1; (1UL << cpu) <= mask; ++cpu) {
        long pid = call(CLONE, SIGCHLD, 0, 0, 0, 0, 0);
        if (pid < 0) return 3;
        if (pid == 0) {
            if (!pin(cpu)) return 4;
            unsigned char bit = 1U << cpu;
            if (call(WRITE, ready[1], (long)&bit, 1, 0, 0, 0) != 1) return 5;
            /* Keep exercising the child's own writable page until the
             * kernel stops this process. Only the physical timer preempts it. */
            volatile usize count = 0;
            for (;;) ++count;
        }
    }
    call(CLOSE, ready[1], 0, 0, 0, 0, 0);
    usize online = 1;
    while (online != mask) {
        unsigned char bit = 0;
        if (call(READ, ready[0], (long)&bit, 1, 0, 0, 0) != 1 ||
            (online & bit) || !(mask & bit) || (bit & (bit - 1))) return 6;
        online |= bit;
    }
    static const char msg[] = "smp-stop-ready\n";
    if (call(WRITE, 1, (long)msg, sizeof(msg) - 1, 0, 0, 0) != sizeof(msg) - 1) return 7;
    call(REBOOT, 0xfee1dead, 672274793, 0x4321fedc, 0, 0, 0);
    return 8;
}
