/* SPDX-License-Identifier: MIT */
/* Per-CPU /proc/stat accounting and the aggregate idle time in /proc/uptime. */
#include "raw-call.h"

enum {
    MKDIRAT = 34, MOUNT = 40, OPENAT = 56, CLOSE = 57, READ = 63, WRITE = 64,
    NANOSLEEP = 101, GETAFFINITY = 123, AT_FDCWD = -100,
    MAX_CPUS = 4, ATTEMPTS = 20, BUFFER_SIZE = 4096,
};
struct timespec { long sec, nsec; };
struct counters { usize user, idle; };
struct snapshot {
    struct counters total, cpu[MAX_CPUS];
    usize uptime, uptime_idle;
    unsigned present;
};
static char buffer[BUFFER_SIZE];
static struct snapshot initial, previous, current;

/* Clang may lower snapshot assignment to memcpy in a freestanding build. */
void *memcpy(void *destination, const void *source, usize length) {
    volatile unsigned char *out = destination;
    const unsigned char *in = source;
    for (usize i = 0; i < length; ++i) out[i] = in[i];
    return destination;
}

static long fail(int stage) {
    static const char prefix[] = "smp-times-fail-";
    char number[] = {(char)('0' + stage / 10), (char)('0' + stage % 10), '\n'};
    call(WRITE, 1, (long)prefix, sizeof(prefix) - 1, 0, 0, 0);
    call(WRITE, 1, (long)number, sizeof(number), 0, 0, 0);
    return 1;
}

static long open_read(const char *path) {
    return call(OPENAT, AT_FDCWD, (long)path, 0, 0, 0, 0);
}
static long read_file(const char *path) {
    long fd = open_read(path);
    if (fd < 0) return -1;
    long length = call(READ, fd, (long)buffer, BUFFER_SIZE - 1, 0, 0, 0);
    long closed = call(CLOSE, fd, 0, 0, 0, 0, 0);
    if (length <= 0 || closed != 0) return -1;
    buffer[length] = 0;
    return length;
}
static int digit(char c) { return c >= '0' && c <= '9'; }
static void spaces(const char **p) {
    while (**p == ' ' || **p == '\t') ++*p;
}
static int number(const char **p, usize *out) {
    usize value = 0;
    if (!digit(**p)) return 0;
    do {
        unsigned d = (unsigned)(*(*p)++ - '0');
        if (value > (~(usize)0 - d) / 10) return 0;
        value = value * 10 + d;
    } while (digit(**p));
    *out = value;
    return 1;
}
static int centiseconds(const char **p, usize *out) {
    usize seconds, fraction = 0;
    if (!number(p, &seconds) || **p != '.') return 0;
    ++*p;
    if (!digit(**p)) return 0;
    fraction = (usize)(*(*p)++ - '0') * 10;
    if (digit(**p)) fraction += (usize)(*(*p)++ - '0');
    while (digit(**p)) ++*p;
    if (seconds > (~(usize)0 - fraction) / 100) return 0;
    *out = seconds * 100 + fraction;
    return 1;
}
static int stat_snapshot(struct snapshot *s, usize expected_mask) {
    if (read_file("/proc/stat") < 0) return 0;
    const char *p = buffer;
    unsigned seen = 0, total = 0;
    while (p[0] == 'c' && p[1] == 'p' && p[2] == 'u') {
        p += 3;
        usize id = 0, fields[4];
        int aggregate = *p == ' ' || *p == '\t';
        if (!aggregate && (!number(&p, &id) || id >= MAX_CPUS)) return 0;
        if (*p != ' ' && *p != '\t') return 0;
        for (unsigned i = 0; i < 4; ++i) {
            spaces(&p);
            if (!number(&p, &fields[i])) return 0;
        }
        struct counters c = {fields[0], fields[3]};
        if (aggregate) {
            if (total) return 0;
            total = 1;
            s->total = c;
        } else {
            if (seen & (1U << id)) return 0;
            seen |= 1U << id;
            s->cpu[id] = c;
        }
        /* Linux can append more CPU fields; only user and idle are needed. */
        while (*p && *p != '\n') ++p;
        if (*p != '\n') return 0;
        ++p;
    }
    s->present = seen;
    return total && seen == expected_mask;
}
static int take_snapshot(struct snapshot *s, usize expected_mask) {
    if (!stat_snapshot(s, expected_mask) || read_file("/proc/uptime") < 0) return 0;
    const char *p = buffer;
    if (!centiseconds(&p, &s->uptime)) return 0;
    spaces(&p);
    if (!centiseconds(&p, &s->uptime_idle)) return 0;
    return 1;
}
static int nondecreasing(const struct counters *a, const struct counters *b) {
    return b->user >= a->user && b->idle >= a->idle;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    usize mask = 0;
    if (call(GETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0) != sizeof(mask) ||
        (mask & ~((1UL << MAX_CPUS) - 1))) return fail(1);
    unsigned count = 0;
    for (unsigned i = 0; i < MAX_CPUS; ++i) if (mask & (1UL << i)) ++count;
    if (count < 2) return fail(2);
    long fd = open_read("/proc/stat");
    if (fd >= 0) {
        if (call(CLOSE, fd, 0, 0, 0, 0, 0) != 0) return fail(3);
    } else {
        /* The archive may or may not contain an empty /proc directory. */
        (void)call(MKDIRAT, AT_FDCWD, (long)"/proc", 0755, 0, 0, 0);
        if (call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", 0, 0, 0) != 0)
            return fail(4);
    }
    if (!take_snapshot(&initial, mask)) return fail(5);
    previous = initial;
    for (unsigned attempt = 0; attempt < ATTEMPTS; ++attempt) {
        const struct timespec duration = {0, 100000000};
        if (call(NANOSLEEP, (long)&duration, 0, 0, 0, 0, 0) != 0) return fail(6);
        if (!take_snapshot(&current, mask)) return fail(7);
        if (!nondecreasing(&previous.total, &current.total) ||
            current.uptime < previous.uptime || current.uptime_idle < previous.uptime_idle)
            return fail(8);
        unsigned advanced = 0;
        for (unsigned i = 0; i < MAX_CPUS; ++i) if (mask & (1UL << i)) {
            if (!nondecreasing(&previous.cpu[i], &current.cpu[i])) return fail(9);
            if (current.cpu[i].idle > initial.cpu[i].idle) ++advanced;
        }
        /* In this quiet guest, idle time summed over multiple CPUs can
         * exceed elapsed uptime; a single CPU's idle time cannot. Compare
         * relative counters, with retries for tick and decimal rounding. */
        if (advanced >= 2 && current.total.idle > initial.total.idle &&
            current.uptime_idle - initial.uptime_idle > current.uptime - initial.uptime) {
            if (call(WRITE, 1, (long)"smp-times-ok\n", 13, 0, 0, 0) != 13) return 10;
            return 0;
        }
        previous = current;
    }
    return fail(11);
}
