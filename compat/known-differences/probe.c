/* SPDX-License-Identifier: MIT */
/* A freestanding PID 1 for fresh, disposable compatibility guests. */
#ifdef __x86_64__
#include "../x86_64/smoke/raw-call.h"
#define ABI(arm, x86) x86
#define native_call raw_call
#else
#include "../smoke/raw-call.h"
#define ABI(arm, x86) arm
#define native_call call
#endif

#define SYS(arm, x86, a, b, c, d, e, f) \
    native_call(ABI(arm, x86), (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f))

enum { RLIMIT_DATA = 2, RLIMIT_STACK = 3, PAGE_SIZE = 4096 };
struct limit { unsigned long soft, hard; };

static _Noreturn void stop(unsigned status)
{
    SYS(93, 60, status, 0, 0, 0, 0, 0);
    for (;;) {}
}

static void send(const char *text, unsigned length)
{
    if (SYS(64, 1, 1, text, length, 0, 0, 0) != length) stop(98);
}

static void report(const char *name, long value)
{
    const char *prefix = "GAPS v1 CASE ";
    char text[96], digits[24];
    unsigned used = 0, count = 0;
    while (*prefix) text[used++] = *prefix++;
    while (*name) text[used++] = *name++;
    text[used++] = ' ';
    unsigned long magnitude = (unsigned long)value;
    if (value < 0) {
        text[used++] = '-';
        magnitude = 0UL - magnitude;
    }
    do {
        digits[count++] = (char)('0' + magnitude % 10);
    } while ((magnitude /= 10) != 0);
    while (count) text[used++] = digits[--count];
    text[used++] = '\n';
    send(text, used);
}

static long limit(unsigned resource, const struct limit *set, struct limit *get)
{
    return SYS(261, 302, 0, resource, set, get, 0, 0);
}

static long data_limit(void)
{
    struct limit limits = {~0UL, 0};
    long status = limit(RLIMIT_DATA, 0, &limits);
    if (status != 0) return status;
    struct limit repeat = {0, ~0UL};
    return limit(RLIMIT_DATA, 0, &repeat) != 0 || limits.soft > limits.hard
        || limits.soft != repeat.soft || limits.hard != repeat.hard;
}

static long stack_limit(void)
{
    struct limit previous = {~0UL, 0};
    if (limit(RLIMIT_STACK, 0, &previous) != 0 || previous.soft < 2
            || previous.soft > previous.hard) return 1;
    struct limit reduced = {previous.soft / 2, previous.hard};
    long status = limit(RLIMIT_STACK, &reduced, 0);
    if (status != 0) return status;
    struct limit observed = {~0UL, 0};
    long checked = limit(RLIMIT_STACK, 0, &observed);
    if (limit(RLIMIT_STACK, &previous, 0) != 0) return 2;
    if (checked != 0 || observed.soft != reduced.soft || observed.hard != reduced.hard) return 3;
    if (limit(RLIMIT_STACK, 0, &observed) != 0 || observed.soft != previous.soft
            || observed.hard != previous.hard) return 4;
    return 0;
}

static long shared_page(void)
{
    long mapping = SYS(222, 9, 0, PAGE_SIZE, 3, 0x21, -1, 0);
    if (mapping < 0) return mapping;
    volatile char *byte = (volatile char *)mapping;
    *byte = 'p';
    long child = SYS(220, 56, 17, 0, 0, 0, 0, 0);
    if (child < 0) return 1;
    if (child == 0) {
        if (*byte != 'p') stop(1);
        *byte = 'c';
        stop(0);
    }
    int status = -1;
    if (SYS(260, 61, child, &status, 0, 0, 0, 0) != child || status != 0) return 2;
    if (*byte != 'c') return 3;
    return SYS(215, 11, mapping, PAGE_SIZE, 0, 0, 0, 0) != 0 ? 4 : 0;
}

int guest_main(void)
{
    static const char begin[] = "GAPS v1 BEGIN\n";
    static const char end[] = "GAPS v1 END\n";
    send(begin, sizeof(begin) - 1);
    report("rlimit_data_query", data_limit());
    report("rlimit_stack_change", stack_limit());
    report("shared_anon_fork", shared_page());
    send(end, sizeof(end) - 1);
    SYS(142, 169, 0xfee1deadU, 672274793, 0x4321fedc, 0, 0, 0);
    stop(99);
}
