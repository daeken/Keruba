/* SPDX-License-Identifier: MIT */
/* Cross-process migration and private-page lifetime under process turnover. */
#include "raw-call.h"

enum {
    FCNTL = 25, CLOSE = 57, PIPE2 = 59, READ = 63, WRITE = 64, EXIT = 93,
    SETAFFINITY = 122, GETAFFINITY = 123, GETCPU = 168,
    MUNMAP = 215, CLONE = 220, MMAP = 222, MPROTECT = 226, WAIT4 = 260,
    SIGCHLD = 17, PAGE = 4096, MAX_CPUS = 8, ROUNDS = 16, SPINS = 4000000, CHUNKS = 4,
    F_SETFL = 4, NONBLOCK = 0x800, EAGAIN = 11,
    PROT_READ = 1, PROT_RW = 3, PRIVATE_ANON = 0x22, FIXED_PRIVATE_ANON = 0x32,
};

static int ready_pipe[2], release_pipe[2], status;
static volatile usize *parent_page;

static long fail(int stage) {
    static const char prefix[] = "smp-lifetime-fail-";
    char number[] = {(char)('0' + stage / 10), (char)('0' + stage % 10), '\n'};
    call(WRITE, 1, (long)prefix, sizeof(prefix) - 1, 0, 0, 0);
    call(WRITE, 1, (long)number, sizeof(number), 0, 0, 0);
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
static long send_byte(int fd, char byte) {
    return call(WRITE, fd, (long)&byte, 1, 0, 0, 0);
}
static long receive_byte(int fd, char *byte) {
    return call(READ, fd, (long)byte, 1, 0, 0, 0);
}
static void close_fd(int fd) { (void)call(CLOSE, fd, 0, 0, 0, 0, 0); }

static int child(unsigned round, unsigned first, unsigned second) {
    usize mask;
    char byte = 0;
    close_fd(ready_pipe[0]);
    close_fd(release_pipe[1]);
    if (*parent_page != 0x12345678UL) return 21;
    *parent_page = 0x20000000UL + round;
    if (set_mask(0, 1UL << first) != 0 || !on_cpu(first)) return 22;
    long mapping = call(MMAP, 0, PAGE, PROT_RW, PRIVATE_ANON, -1, 0);
    if (mapping < 0) return 23;
    volatile usize *page = (volatile usize *)mapping;
    if (page[0] != 0 || page[PAGE / sizeof(usize) - 1] != 0) return 24;
    page[0] = 0xabc00000UL + round;
    page[PAGE / sizeof(usize) - 1] = 0xdef00000UL + round;
    if (call(MPROTECT, mapping, PAGE, PROT_READ, 0, 0, 0) != 0) return 25;
    if (page[0] != 0xabc00000UL + round ||
        page[PAGE / sizeof(usize) - 1] != 0xdef00000UL + round) return 26;
    if (call(MPROTECT, mapping, PAGE, PROT_RW, 0, 0, 0) != 0) return 27;
    /* Stay runnable and CPU-bound while polling for release, with a bounded
     * amount of work. If the parent is delayed, block instead of treating
     * scheduling latency as a test failure. */
    if (send_byte(ready_pipe[1], 'R') != 1) return 28;
    long received = -EAGAIN;
    for (unsigned chunk = 0; chunk < CHUNKS && received == -EAGAIN; ++chunk) {
        volatile usize sum = 0;
        for (usize i = 0; i < SPINS; ++i) sum += i + round;
        if (sum != ((usize)SPINS * (SPINS - 1) / 2 + (usize)SPINS * round)) return 29;
        received = receive_byte(release_pipe[0], &byte);
    }
    if (received == -EAGAIN) {
        if (call(FCNTL, release_pipe[0], F_SETFL, 0, 0, 0, 0) != 0) return 30;
        received = receive_byte(release_pipe[0], &byte);
    }
    if (received != 1 || byte != 'G') return 30;
    if (get_mask(0, &mask) != sizeof(mask) || mask != (1UL << second)) return 31;
    if (!on_cpu(second)) return 32;
    if (*parent_page != 0x20000000UL + round || page[0] != 0xabc00000UL + round ||
        page[PAGE / sizeof(usize) - 1] != 0xdef00000UL + round) return 33;
    if (call(MUNMAP, mapping, PAGE, 0, 0, 0, 0) != 0) return 34;
    if (call(MMAP, mapping, PAGE, PROT_RW, FIXED_PRIVATE_ANON, -1, 0) != mapping) return 35;
    for (usize i = 0; i < PAGE / sizeof(usize); ++i)
        if (page[i] != 0) return 36;
    page[0] = round + 1;
    if (call(MUNMAP, mapping, PAGE, 0, 0, 0, 0) != 0) return 37;
    close_fd(ready_pipe[1]);
    close_fd(release_pipe[0]);
    return 0;
}

long guest_main(long argc, char **argv) {
    unsigned cpus[MAX_CPUS], count = 0;
    usize original, mask;
    (void)argc;
    (void)argv;
    if (get_mask(0, &original) != sizeof(original)) return fail(1);
    for (unsigned cpu = 0; cpu < 8 * sizeof(original); ++cpu) {
        if (original & (1UL << cpu)) {
            if (count == MAX_CPUS) return fail(2);
            cpus[count++] = cpu;
        }
    }
    if (count < 2) return fail(3);
    long mapping = call(MMAP, 0, PAGE, PROT_RW, PRIVATE_ANON, -1, 0);
    if (mapping < 0) return fail(4);
    parent_page = (volatile usize *)mapping;
    *parent_page = 0x12345678UL;
    for (unsigned round = 0; round < ROUNDS; ++round) {
        char byte = 0;
        unsigned first = cpus[round % count], second = cpus[(round + 1) % count];
        if (call(PIPE2, (long)ready_pipe, 0, 0, 0, 0, 0) != 0) return fail(5);
        if (call(PIPE2, (long)release_pipe, NONBLOCK, 0, 0, 0, 0) != 0) return fail(6);
        long pid = call(CLONE, SIGCHLD, 0, 0, 0, 0, 0);
        if (pid < 0) return fail(7);
        if (pid == 0) {
            int result = child(round, first, second);
            call(EXIT, result, 0, 0, 0, 0, 0);
            for (;;) { }
        }
        close_fd(ready_pipe[1]);
        close_fd(release_pipe[0]);
        if (receive_byte(ready_pipe[0], &byte) != 1 || byte != 'R') return fail(8);
        if (set_mask(pid, 1UL << second) != 0) return fail(9);
        if (get_mask(pid, &mask) != sizeof(mask) || mask != (1UL << second)) return fail(10);
        if (send_byte(release_pipe[1], 'G') != 1) return fail(11);
        close_fd(ready_pipe[0]);
        close_fd(release_pipe[1]);
        if (call(WAIT4, pid, (long)&status, 0, 0, 0, 0) != pid) return fail(12);
        if (status != 0) {
            if ((status & 0xff) == 0 && (status >> 8) >= 21 && (status >> 8) <= 37)
                return fail(status >> 8);
            return fail(13);
        }
        if (*parent_page != 0x12345678UL) return fail(14);
    }
    if (get_mask(0, &mask) != sizeof(mask) || mask != original) return fail(15);
    if (call(MUNMAP, mapping, PAGE, 0, 0, 0, 0) != 0) return fail(16);
    if (call(WRITE, 1, (long)"smp-lifetime-ok\n", 16, 0, 0, 0) != 16) return 17;
    return 0;
}
