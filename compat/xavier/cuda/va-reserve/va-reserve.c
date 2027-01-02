// SPDX-License-Identifier: MIT
#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

_Static_assert(sizeof(void *) == 8 && sizeof(long) == 8 && sizeof(size_t) == 8, "Linux LP64");

static const size_t reserve_bytes[] = {96u * 1024 * 1024, UINT64_C(33470926848), 536866816u};
static const uintptr_t requested_hint = UINT64_C(0x200000000);
static const size_t cut_bytes = 167215104u;
static const char *const labels[] = {"initial", "hinted", "split"};

struct reservation {
    uintptr_t address;
    size_t bytes;
    bool live;
};

struct span {
    const char *label;
    uintptr_t begin, end, covered;
    bool overlap, wrong_mode;
};

static struct span span(const char *label, uintptr_t begin, size_t bytes)
{
    return (struct span){.label = label, .begin = begin, .end = begin + bytes, .covered = begin};
}

static bool hex(const char **at, const char *end, uintptr_t *value)
{
    const char *p = *at;
    uintptr_t n = 0;
    while (p != end) {
        unsigned int digit;
        if (*p >= '0' && *p <= '9')
            digit = (unsigned int)(*p - '0');
        else if (*p >= 'a' && *p <= 'f')
            digit = (unsigned int)(*p - 'a') + 10;
        else if (*p >= 'A' && *p <= 'F')
            digit = (unsigned int)(*p - 'A') + 10;
        else
            break;
        if (n > (UINTPTR_MAX - digit) / 16)
            return false;
        n = n * 16 + digit;
        ++p;
    }
    if (p == *at)
        return false;
    *at = p;
    *value = n;
    return true;
}

static bool horizontal(char ch)
{
    return ch == ' ' || ch == '\t';
}

static bool check_line(const char *line, size_t bytes, struct span *spans, size_t count)
{
    const char *end = line + bytes;
    const char *p = line;
    uintptr_t start, stop;
    if (!hex(&p, end, &start) || p == end || *p++ != '-' ||
        !hex(&p, end, &stop) || stop <= start || p == end || !horizontal(*p))
        return false;
    do {
        ++p;
    } while (p != end && horizontal(*p));
    if (end - p < 5 || !horizontal(p[4]))
        return false;
    bool expected_mode = memcmp(p, "---p", 4) == 0;
    for (size_t i = 0; i < count; ++i) {
        struct span *s = &spans[i];
        if (stop <= s->begin || start >= s->end)
            continue;
        s->overlap = true;
        s->wrong_mode |= !expected_mode;
        if (start <= s->covered && stop > s->covered)
            s->covered = stop < s->end ? stop : s->end;
    }
    return true;
}

static bool maps(struct span *spans, size_t count)
{
    int fd = open("/proc/self/maps", O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        perror("open /proc/self/maps");
        return false;
    }
    char block[4096];
    // The two LP64 addresses and permission text fit here. Discard the
    // remainder of each line so pathname lengths cannot affect parsing.
    char prefix[64];
    size_t used = 0;
    bool any = false, ok = true;
    for (;;) {
        ssize_t bytes = read(fd, block, sizeof(block));
        if (bytes < 0 && errno == EINTR)
            continue;
        if (bytes < 0) {
            perror("read /proc/self/maps");
            ok = false;
            break;
        }
        if (bytes == 0) {
            if (used != 0) {
                any = true;
                ok = check_line(prefix, used, spans, count);
            }
            break;
        }
        for (ssize_t i = 0; i < bytes; ++i) {
            if (block[i] == '\n') {
                any = true;
                if (!check_line(prefix, used, spans, count)) {
                    ok = false;
                    break;
                }
                used = 0;
            } else if (used < sizeof(prefix)) {
                prefix[used++] = block[i];
            }
        }
        if (!ok)
            break;
    }
    if (!ok || !any)
        fputs("FAIL could not validate /proc/self/maps records\n", stderr);
    if (close(fd) < 0) {
        perror("close /proc/self/maps");
        ok = false;
    }
    return ok && any;
}

static bool expect(const struct span *s, bool present)
{
    if (present && s->wrong_mode) {
        fprintf(stderr, "FAIL %s has mappings other than ---p\n", s->label);
        return false;
    }
    if ((present && s->covered != s->end) || (!present && s->overlap)) {
        fprintf(stderr, "FAIL %s expected %s\n", s->label, present ? "complete coverage" : "a hole");
        return false;
    }
    return true;
}

static bool reserve(struct reservation *r, const char *label, size_t bytes, uintptr_t hint)
{
    void *p = mmap((void *)hint, bytes, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p == MAP_FAILED) {
        fprintf(stderr, "FAIL mmap %s, errno=%d\n", label, errno);
        return false;
    }
    *r = (struct reservation){.address = (uintptr_t)p, .bytes = bytes, .live = true};
    if (r->address > UINTPTR_MAX - bytes) {
        fprintf(stderr, "FAIL mmap %s range overflow\n", label);
        return false;
    }
    return true;
}

static bool release(struct reservation *r, const char *label, size_t bytes)
{
    if (munmap((void *)r->address, bytes) < 0) {
        fprintf(stderr, "FAIL munmap %s, errno=%d\n", label, errno);
        return false;
    }
    r->address += bytes;
    r->bytes -= bytes;
    r->live = r->bytes != 0;
    return true;
}

static bool all_reserved(const struct reservation r[3])
{
    struct span checks[] = {
        span(labels[0], r[0].address, r[0].bytes),
        span(labels[1], r[1].address, r[1].bytes),
        span(labels[2], r[2].address, r[2].bytes),
    };
    if (!maps(checks, 3))
        return false;
    bool ok = true;
    for (size_t i = 0; i < 3; ++i)
        ok = expect(&checks[i], true) && ok;
    return ok;
}

int main(void)
{
    const long page = sysconf(_SC_PAGESIZE);
    if (page <= 0 || requested_hint % (size_t)page || cut_bytes % (size_t)page ||
        reserve_bytes[0] % (size_t)page || reserve_bytes[1] % (size_t)page ||
        reserve_bytes[2] % (size_t)page) {
        fputs("FAIL test sizes need a compatible host page size\n", stderr);
        return 1;
    }

    struct reservation r[3] = {0};
    struct span original[3];
    bool ok = false;
    if (!reserve(&r[0], labels[0], reserve_bytes[0], 0))
        goto out;

    struct span hint = span("hint", requested_hint, reserve_bytes[1]);
    if (!maps(&hint, 1) || !reserve(&r[1], labels[1], reserve_bytes[1], requested_hint))
        goto out;
    const bool available = !hint.overlap;
    const bool match = r[1].address == requested_hint;
    printf("hint_available=%s hint_match=%s\n", available ? "true" : "false",
           match ? "true" : "false");
    if (match != available) {
        fputs("FAIL mmap hint result disagrees with prior availability\n", stderr);
        goto out;
    }
    if (!reserve(&r[2], labels[2], reserve_bytes[2], 0) || !all_reserved(r))
        goto out;
    for (size_t i = 0; i < 3; ++i)
        original[i] = span(labels[i], r[i].address, r[i].bytes);
    puts("reservations=pass maps_mode=---p ranges=3");

    if (!release(&r[2], "split prefix", cut_bytes))
        goto out;
    struct span split[] = {
        original[0], original[1],
        span("released split prefix", original[2].begin, cut_bytes),
        span("remaining split suffix", r[2].address, r[2].bytes),
    };
    if (!maps(split, 4) ||
        !expect(&split[0], true) || !expect(&split[1], true) ||
        !expect(&split[2], false) || !expect(&split[3], true))
        goto out;
    puts("partial_munmap=pass prefix=hole suffix=---p");
    ok = true;

out:
    for (size_t i = 3; i > 0; --i)
        if (r[i - 1].live)
            ok = release(&r[i - 1], labels[i - 1], r[i - 1].bytes) && ok;
    if (ok && maps(original, 3)) {
        for (size_t i = 0; i < 3; ++i)
            ok = expect(&original[i], false) && ok;
    } else {
        ok = false;
    }
    if (ok)
        puts("PASS lazy-va reservations=3 released=all");
    return ok ? 0 : 1;
}
