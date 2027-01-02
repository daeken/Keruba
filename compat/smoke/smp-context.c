/* SPDX-License-Identifier: MIT */
/* Move live integer, SIMD, floating-point and TLS state between CPUs. */
#include "raw-call.h"

enum {
    WRITE = 64, EXIT = 93, SETAFFINITY = 122, GETAFFINITY = 123,
    GETCPU = 168, CLONE = 220, WAIT4 = 260, SIGCHLD = 17, MAX_CPUS = 8,
};

/* Shared layout with smp-registers.S. No padding is part of the comparison. */
struct image {
    usize x[11];                      /* x19 through x29 */
    usize tls, fpcr, fpsr;
    usize q[32][2];                   /* both halves of every SIMD register */
} __attribute__((aligned(16)));
_Static_assert(__builtin_offsetof(struct image, tls) == 88, "TLS offset");
_Static_assert(__builtin_offsetof(struct image, q) == 112, "SIMD offset");
_Static_assert(sizeof(struct image) == 624, "register image");

extern long move_registers(const struct image *, struct image *, const usize *, unsigned *);
static struct image expected, observed;
static long children[MAX_CPUS];

static int run(unsigned child, unsigned count) {
    usize mask = 1UL << child;
    if (call(SETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0)) return 11;
    unsigned cpu = ~0U;
    if (call(GETCPU, (long)&cpu, 0, 0, 0, 0, 0) || cpu != child) return 12;

    for (unsigned round = 0; round < 2 * count; ++round) {
        const usize tag = ((usize)(child + 1) << 48) | ((usize)(round + 1) << 32);
        for (unsigned j = 0; j < 11; ++j) expected.x[j] = tag | (19 + j);
        expected.tls = tag | 0x701;
        expected.fpcr = (usize)((round + child) & 3) << 22;
        expected.fpsr = 1UL << ((round + child) % 5);
        for (unsigned j = 0; j < 32; ++j) {
            expected.q[j][0] = tag | (0x100 + j);
            expected.q[j][1] = ~(tag | (0x200 + j));
        }

        const unsigned next = (cpu + 1) % count;
        mask = 1UL << next;
        cpu = ~0U;
        if (move_registers(&expected, &observed, &mask, &cpu)) return 13;
        if (cpu != next) return 14;
        const unsigned char *a = (const unsigned char *)&expected;
        const unsigned char *b = (const unsigned char *)&observed;
        for (usize j = 0; j < sizeof(expected); ++j)
            if (a[j] != b[j]) return j < 88 ? 15 : (j < 112 ? 16 : 17);
    }
    return 0;
}

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    usize mask = 0;
    if (call(GETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0) != sizeof(mask)) return 1;
    unsigned count = 2;
    while (count <= MAX_CPUS && mask != (1UL << count) - 1) ++count;
    if (count > MAX_CPUS) return 2;
    for (unsigned i = 0; i < count; ++i) {
        long pid = call(CLONE, SIGCHLD, 0, 0, 0, 0, 0);
        if (pid < 0) return 3;
        if (!pid) {
            call(EXIT, run(i, count), 0, 0, 0, 0, 0);
            for (;;) { }
        }
        children[i] = pid;
    }
    for (unsigned i = 0; i < count; ++i) {
        int status = -1;
        if (call(WAIT4, children[i], (long)&status, 0, 0, 0, 0) != children[i]) return 4;
        if (status & 0xff) return 5;
        if (status) return status >> 8;
    }
    static const char ok[] = "smp-context-ok\n";
    return call(WRITE, 1, (long)ok, sizeof(ok) - 1, 0, 0, 0) == sizeof(ok) - 1 ? 0 : 6;
}
