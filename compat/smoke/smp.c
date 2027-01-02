/* SPDX-License-Identifier: MIT */
/* Forked address spaces, affinity, migration, and timer preemption on SMP. */
#include "raw-call.h"

enum {
    WRITE = 64, EXIT = 93, SETAFFINITY = 122, GETAFFINITY = 123,
    YIELD = 124, GETCPU = 168, CLONE = 220, WAIT4 = 260, SIGCHLD = 17, EINVAL = 22,
    ESRCH = 3,
    MAX_CPUS = 8, WORKERS_PER_CPU = 2, SPINS = 4000000,
};

/* Every process sees this same virtual address but owns its own value. */
static volatile usize private_value = 0x13579bdf;
static long children[MAX_CPUS];
static int status;

static long fail(int stage) {
    char n[] = {(char)('0' + stage / 10), (char)('0' + stage % 10), '\n'};
    static const char prefix[] = "smp-fail-";
    call(WRITE, 1, (long)prefix, sizeof(prefix) - 1, 0, 0, 0);
    call(WRITE, 1, (long)n, sizeof(n), 0, 0, 0);
    return 1;
}

static long get_mask(usize *mask) {
    *mask = 0;
    return call(GETAFFINITY, 0, sizeof(*mask), (long)mask, 0, 0, 0);
}
static long set_mask(usize mask) {
    return call(SETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0);
}
static int on_cpu(unsigned expected) {
    unsigned cpu = ~0U, node = ~0U;
    return call(GETCPU, (long)&cpu, (long)&node, 0, 0, 0, 0) == 0 &&
           cpu == expected && node == 0;
}

/* Volatile traffic keeps this CPU-bound interval present under optimization.
 * The sum has a closed-form answer, independent of scheduling or timing. */
static int spin(unsigned worker) {
    volatile usize sum = 0;
    for (usize i = 0; i < SPINS; ++i)
        sum += i + worker;
    return sum == ((usize)SPINS * (SPINS - 1) / 2 + (usize)SPINS * worker);
}

static int worker_main(unsigned worker, unsigned first, unsigned second, usize inherited) {
    usize mask;
    if (get_mask(&mask) != sizeof(mask) || mask != inherited) return 21;
    if (private_value != 0x13579bdf) return 22;
    private_value = 0x20000000UL + worker;
    if (set_mask(1UL << first) != 0) return 23;
    if (get_mask(&mask) != sizeof(mask) || mask != (1UL << first)) return 24;
    if (!on_cpu(first)) return 25;
    if (set_mask(0) != -EINVAL) return 26;
    if (get_mask(&mask) != sizeof(mask) || mask != (1UL << first)) return 27;
    if (!on_cpu(first)) return 28;
    if (!spin(worker)) return 29;
    if (!on_cpu(first) || private_value != 0x20000000UL + worker) return 30;
    if (set_mask(1UL << second) != 0) return 31;
    if (get_mask(&mask) != sizeof(mask) || mask != (1UL << second)) return 32;
    if (!on_cpu(second)) return 33;
    if (!spin(worker + 1)) return 34;
    if (!on_cpu(second) || private_value != 0x20000000UL + worker) return 35;
    return 0;
}

long guest_main(long argc, char **argv) {
    unsigned cpus[MAX_CPUS], count = 0;
    usize original, mask;
    (void)argc;
    (void)argv;
    if (get_mask(&original) != sizeof(original)) return fail(1);
    for (unsigned cpu = 0; cpu < 8 * sizeof(original); ++cpu) {
        if (original & (1UL << cpu)) {
            if (count == MAX_CPUS) return fail(2);
            cpus[count++] = cpu;
        }
    }
    if (count < 2) return fail(3);
    /* The raw ABI returns a whole kernel word on a get. A short set can
     * supply the low bits, and unavailable CPUs are silently intersected. */
    mask = ~0UL;
    if (call(GETAFFINITY, 0, 1, (long)&mask, 0, 0, 0) != -EINVAL || mask != ~0UL) return fail(10);
    if (call(GETAFFINITY, 0, 9, (long)&mask, 0, 0, 0) != -EINVAL || mask != ~0UL) return fail(11);
    if (call(SETAFFINITY, 0, 1, (long)&mask, 0, 0, 0) != 0) return fail(12);
    if (get_mask(&mask) != sizeof(mask) || mask != original) return fail(13);
    if (set_mask(1UL << 63) != -EINVAL) return fail(14);
    if (call(GETAFFINITY, 0x7ffffffe, sizeof(mask), (long)&mask, 0, 0, 0) != -ESRCH) return fail(15);
    if (call(GETCPU, 0, 0, 0, 0, 0, 0) || call(YIELD, 0, 0, 0, 0, 0, 0)) return fail(16);
    /* Keep two children per CPU across the run. Limit each batch to eight
     * children to leave room for init and this process in the small task table. */
    unsigned workers = count * WORKERS_PER_CPU;
    unsigned batch = workers > MAX_CPUS ? count : workers;
    for (unsigned first = 0; first < workers; first += batch) {
        for (unsigned i = 0; i < batch; ++i) {
            unsigned worker = first + i;
            long pid = call(CLONE, SIGCHLD, 0, 0, 0, 0, 0);
            if (pid < 0) return fail(4);
            if (pid == 0) {
                int result = worker_main(worker, cpus[worker % count],
                                         cpus[(worker + 1) % count], original);
                call(EXIT, result, 0, 0, 0, 0, 0);
                for (;;) { }
            }
            children[i] = pid;
        }
        for (unsigned i = 0; i < batch; ++i) {
            if (call(WAIT4, children[i], (long)&status, 0, 0, 0, 0) != children[i]) return fail(5);
            if (status != 0) {
                if ((status & 0xff) == 0 && (status >> 8) >= 21 && (status >> 8) <= 35)
                    return fail(status >> 8);
                return fail(6);
            }
            if (private_value != 0x13579bdf) return fail(7);
        }
    }
    if (get_mask(&mask) != sizeof(mask) || mask != original) return fail(8);
    if (call(WRITE, 1, (long)"smp-ok\n", 7, 0, 0, 0) != 7) return 9;
    return 0;
}
