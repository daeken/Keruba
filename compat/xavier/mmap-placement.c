/* SPDX-License-Identifier: MIT */
/* Compare repeated small allocations beside a large mapping on Linux and Keruba. */
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

#define COUNT 256
#define PAGE_BYTES 4096u
#define PREFIX_BYTES (64u << 20)
#define RW (PROT_READ | PROT_WRITE)
#define PRIVATE (MAP_PRIVATE | MAP_ANONYMOUS)

static void check(int ok, const char *step)
{
    if (!ok) {
        fprintf(stderr, "mmap-placement: %s errno=%d\n", step, errno);
        exit(1);
    }
}

static uint64_t now(void)
{
    struct timespec t;
    check(clock_gettime(CLOCK_MONOTONIC, &t) == 0, "clock");
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + t.tv_nsec;
}

static unsigned char *allocate(void *hint, size_t bytes, int flags, int access)
{
    unsigned char *p = mmap(hint, bytes, access, PRIVATE | flags, -1, 0);
    check(p != MAP_FAILED, "mmap");
    return p;
}

static void release(void *p, size_t bytes)
{
    check(munmap(p, bytes) == 0, "munmap");
}

static void run(const char *name, size_t prefix, int perm)
{
    unsigned char *pages[COUNT];
    uint64_t start = now();
    unsigned char *base = prefix ? allocate(NULL, prefix, 0, perm) : NULL;
    if (base && perm == RW) {
        base[0] = 11;
        base[prefix - 1] = 29;
    }
    uint64_t begin = now();
    for (size_t i = 0; i < COUNT; ++i) {
        pages[i] = allocate(NULL, PAGE_BYTES, 0, RW);
        check(pages[i][0] == 0, "new page");
        pages[i][0] = (unsigned char)i;
        pages[i][PAGE_BYTES - 1] = (unsigned char)~i;
    }
    uint64_t end = now();
    /* Preserve valid explicit hints and track holes after unmap. Leave
       every other page in place, including its two data markers. */
    for (size_t i = 0; i < COUNT; i += 2)
        release(pages[i], PAGE_BYTES);
    for (size_t i = 0; i < COUNT; i += 2) {
        unsigned char *p = allocate(pages[i], PAGE_BYTES, 0, RW);
        check(p == pages[i], "available hint");
        check(p[0] == 0 && p[PAGE_BYTES - 1] == 0, "reused page");
        p[0] = (unsigned char)i;
        p[PAGE_BYTES - 1] = (unsigned char)~i;
    }
    /* A busy hint is a preference. It must leave the original mapping intact. */
    unsigned char *other = allocate(pages[1], 2 * PAGE_BYTES, 0, RW);
    check(other != pages[1], "occupied hint");
    other[0] = 5;
    other[2 * PAGE_BYTES - 1] = 6;
    release(other, 2 * PAGE_BYTES);
    for (size_t i = 0; i < COUNT; ++i) {
        check(pages[i][0] == (unsigned char)i && pages[i][PAGE_BYTES - 1] == (unsigned char)~i,
              "live page");
        release(pages[i], PAGE_BYTES);
    }
    if (base) {
        if (perm == RW)
            check(base[0] == 11 && base[prefix - 1] == 29, "prefix");
        release(base, prefix);
    }
    printf("mmap-placement: %s count=%d prefix=%zu setup_ns=%" PRIu64
           " allocate_ns=%" PRIu64 " reuse_cleanup_ns=%" PRIu64 "\n",
           name, COUNT, prefix, begin - start, end - begin, now() - end);
    fflush(stdout);
}

int main(void)
{
    check(sysconf(_SC_PAGESIZE) == PAGE_BYTES, "expected 4 KiB pages");
    run("empty", 0, PROT_NONE);
    run("reserved", PREFIX_BYTES, PROT_NONE);
    run("resident", PREFIX_BYTES, RW);
    puts("mmap-placement: PASS");
    return 0;
}
