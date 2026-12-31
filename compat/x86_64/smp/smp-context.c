/* SPDX-License-Identifier: MIT */
/* Move live integer, SSE, x87, FS and GS state between CPUs. */
#include "raw-call.h"

enum {
    WRITE = 64, EXIT = 93, SETAFFINITY = 122, GETAFFINITY = 123,
    GETCPU = 168, CLONE = 220, WAIT4 = 260, SIGCHLD = 17, MAX_CPUS = 4,
};

/* The syscall instruction clobbers RAX, RCX and R11. The calls also use
 * RDI, RSI and RDX for their arguments. Sample all remaining GPRs. */
struct image {
    usize gpr[9];                     /* rbx, rbp, r8-r10, r12-r15 */
    usize fs, gs, fs_value, gs_value;
    usize st0;                        /* IEEE binary64 bits for x87 ST(0) */
    unsigned mxcsr;
    unsigned short cwd, reserved;
    usize padding;
    usize xmm[16][2];
} __attribute__((aligned(16)));
_Static_assert(__builtin_offsetof(struct image, fs) == 72, "TLS offset");
_Static_assert(__builtin_offsetof(struct image, st0) == 104, "x87 data offset");
_Static_assert(__builtin_offsetof(struct image, mxcsr) == 112, "MXCSR offset");
_Static_assert(__builtin_offsetof(struct image, xmm) == 128, "SSE offset");
_Static_assert(sizeof(struct image) == 384, "register image");

extern long move_registers(const struct image *, struct image *, const usize *, unsigned *);
static struct image expected, observed;
static usize tls[MAX_CPUS][2 * MAX_CPUS][2];
static long children[MAX_CPUS];

static int run(unsigned child, unsigned count) {
    usize mask = 1UL << child;
    if (call(SETAFFINITY, 0, sizeof(mask), (long)&mask, 0, 0, 0)) return 11;
    unsigned cpu = ~0U;
    if (call(GETCPU, (long)&cpu, 0, 0, 0, 0, 0) || cpu != child) return 12;

    for (unsigned round = 0; round < 2 * count; ++round) {
        const usize tag = ((usize)(child + 1) << 48) | ((usize)(round + 1) << 32);
        for (unsigned j = 0; j < 9; ++j) expected.gpr[j] = tag | (19 + j);
        expected.fs = (usize)&tls[child][round][0];
        expected.gs = (usize)&tls[child][round][1];
        tls[child][round][0] = expected.fs_value = tag | 0x701;
        tls[child][round][1] = expected.gs_value = tag | 0x702;
        expected.st0 = 0x3ff0000000000000UL | tag;
        expected.mxcsr = 0x1f80 | (((round + child) & 3) << 13) | (1U << ((round + child) % 6));
        expected.cwd = 0x037f | (((round + child) & 3) << 10);
        for (unsigned j = 0; j < 16; ++j) {
            expected.xmm[j][0] = tag | (0x100 + j);
            expected.xmm[j][1] = ~(tag | (0x200 + j));
        }

        const unsigned next = (cpu + 1) % count;
        mask = 1UL << next;
        cpu = ~0U;
        if (move_registers(&expected, &observed, &mask, &cpu)) return 13;
        if (cpu != next) return 14;
        const unsigned char *a = (const unsigned char *)&expected;
        const unsigned char *b = (const unsigned char *)&observed;
        for (usize j = 0; j < sizeof(expected); ++j)
            if (a[j] != b[j]) return j < 72 ? 15 : (j < 128 ? 16 : 17);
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
