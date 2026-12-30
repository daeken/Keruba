/* SPDX-License-Identifier: MIT */
/* Stop, migrate and resume a normal CPU-bound child across QEMU CPUs. */
#include "raw-call.h"

enum {
    FCNTL = 25, CLOSE = 57, PIPE2 = 59, READ = 63, WRITE = 64, EXIT = 93,
    SETAFFINITY = 122, GETAFFINITY = 123, YIELD = 124, KILL = 129,
    GETCPU = 168, CLONE = 220, WAIT4 = 260,
    SIGCHLD = 17, SIGCONT = 18, SIGSTOP = 19,
    WNOHANG = 1, WUNTRACED = 2, WCONTINUED = 8,
    F_SETFL = 4, NONBLOCK = 0x800, EAGAIN = 11,
    MAX_CPUS = 4, LIMIT = 500000, CHUNKS = 8, SPINS = 1000000,
};
static int notice[2], release[2], status;

static long fail(int stage) {
    static const char prefix[] = "smp-job-control-fail-";
    char n[] = {(char)('0' + stage / 10), (char)('0' + stage % 10), '\n'};
    call(WRITE, 1, (long)prefix, sizeof(prefix) - 1, 0, 0, 0);
    call(WRITE, 1, (long)n, sizeof(n), 0, 0, 0);
    return 1;
}
static long set_mask(long pid, usize mask) {
    return call(SETAFFINITY, pid, sizeof(mask), (long)&mask, 0, 0, 0);
}
static long get_mask(long pid, usize *mask) {
    *mask = 0;
    return call(GETAFFINITY, pid, sizeof(*mask), (long)mask, 0, 0, 0);
}
static int on_cpu(unsigned expected) {
    unsigned cpu = ~0U, node = ~0U;
    return call(GETCPU, (long)&cpu, (long)&node, 0, 0, 0, 0) == 0 &&
           cpu == expected && node == 0;
}
static void close_fd(int fd) { (void)call(CLOSE, fd, 0, 0, 0, 0, 0); }
static long send_byte(int fd, char byte) { return call(WRITE, fd, (long)&byte, 1, 0, 0, 0); }
static long read_byte(int fd, char *byte) { return call(READ, fd, (long)byte, 1, 0, 0, 0); }
static int receive_bounded(int fd, char expected) {
    char byte = 0;
    for (unsigned i = 0; i < LIMIT; ++i) {
        long result = read_byte(fd, &byte);
        if (result == 1) return byte == expected;
        if (result != -EAGAIN) return 0;
        if (call(YIELD, 0, 0, 0, 0, 0, 0) != 0) return 0;
    }
    return 0;
}
static int wait_bounded(long pid, int flags, int expected) {
    for (unsigned i = 0; i < LIMIT; ++i) {
        status = -1;
        long result = call(WAIT4, pid, (long)&status, flags | WNOHANG, 0, 0, 0);
        if (result == pid) return status == expected;
        if (result != 0) return 0;
        if (call(YIELD, 0, 0, 0, 0, 0, 0) != 0) return 0;
    }
    return 0;
}
static int compute(unsigned seed) {
    volatile usize sum = 0;
    for (usize i = 0; i < SPINS; ++i) sum += i + seed;
    return sum == (usize)SPINS * (SPINS - 1) / 2 + (usize)SPINS * seed;
}
static int child(unsigned first, unsigned second) {
    char byte = 0;
    usize mask;
    close_fd(notice[0]);
    close_fd(release[1]);
    if (set_mask(0, 1UL << first) != 0 || !on_cpu(first)) return 21;
    if (!compute(first) || !on_cpu(first)) return 23;
    if (send_byte(notice[1], 'R') != 1) return 22;
    /* Work between bounded nonblocking polls. If the parent is delayed, wait
     * for its release without turning host scheduling latency into failure. */
    long result = -EAGAIN;
    for (unsigned chunk = 0; chunk < CHUNKS && result == -EAGAIN; ++chunk) {
        if (!compute(first + chunk)) return 23;
        result = read_byte(release[0], &byte);
    }
    if (result == -EAGAIN) {
        if (call(FCNTL, release[0], F_SETFL, 0, 0, 0, 0) != 0) return 24;
        result = read_byte(release[0], &byte);
    }
    if (result != 1 || byte != 'G') return 25;
    if (get_mask(0, &mask) != sizeof(mask) || mask != (1UL << second)) return 26;
    if (!on_cpu(second)) return 27;
    if (!compute(second + 1) || !on_cpu(second)) return 28;
    if (send_byte(notice[1], 'D') != 1) return 29;
    close_fd(notice[1]);
    close_fd(release[0]);
    return 0;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    usize initial, mask;
    if (get_mask(0, &initial) != sizeof(initial) || !(initial & 1) ||
        (initial & ~((1UL << MAX_CPUS) - 1))) return fail(1);
    unsigned count = 0;
    for (unsigned cpu = 0; cpu < MAX_CPUS; ++cpu) if (initial & (1UL << cpu)) ++count;
    if (count < 2) return fail(2);
    if (set_mask(0, 1) != 0 || !on_cpu(0)) return fail(3);
    for (unsigned first = 1; first < MAX_CPUS; ++first) {
        if (!(initial & (1UL << first))) continue;
        /* Rotate to a different allowed CPU; CPU 0 is always available. */
        unsigned second = 0;
        for (unsigned next = first + 1; next < MAX_CPUS; ++next)
            if (initial & (1UL << next)) { second = next; break; }
        if (call(PIPE2, (long)notice, NONBLOCK, 0, 0, 0, 0) != 0) return fail(4);
        if (call(PIPE2, (long)release, NONBLOCK, 0, 0, 0, 0) != 0) return fail(5);
        long pid = call(CLONE, SIGCHLD, 0, 0, 0, 0, 0);
        if (pid < 0) return fail(6);
        if (pid == 0) {
            int result = child(first, second);
            call(EXIT, result, 0, 0, 0, 0, 0);
            for (;;) { }
        }
        close_fd(notice[1]);
        close_fd(release[0]);
        if (!receive_bounded(notice[0], 'R') || !on_cpu(0)) return fail(7);
        if (call(KILL, pid, SIGSTOP, 0, 0, 0, 0) != 0) return fail(8);
        if (!wait_bounded(pid, WUNTRACED, (SIGSTOP << 8) | 0x7f)) return fail(9);
        if (set_mask(pid, 1UL << second) != 0) return fail(10);
        if (get_mask(pid, &mask) != sizeof(mask) || mask != (1UL << second)) return fail(11);
        if (call(KILL, pid, SIGCONT, 0, 0, 0, 0) != 0) return fail(12);
        if (!wait_bounded(pid, WCONTINUED, 0xffff)) return fail(13);
        if (send_byte(release[1], 'G') != 1) return fail(14);
        if (!receive_bounded(notice[0], 'D')) return fail(15);
        if (!wait_bounded(pid, 0, 0)) return fail(16);
        if (!on_cpu(0)) return fail(17);
        close_fd(notice[0]);
        close_fd(release[1]);
    }
    if (set_mask(0, initial) != 0 || get_mask(0, &mask) != sizeof(mask) || mask != initial)
        return fail(18);
    if (call(WRITE, 1, (long)"smp-job-control-ok\n", 19, 0, 0, 0) != 19) return 19;
    return 0;
}
