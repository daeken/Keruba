// SPDX-License-Identifier: MIT
// Bounded futex argument cases for the native glibc fixture.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { VALUE = 57, WATCHDOG_S = 10, DELAY_NS = 50000000 };
static const struct timespec zero = {0, 0};
static const struct timespec delay = {0, DELAY_NS};
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *what, long result, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u result=%ld errno=%d %s\n",
            case_id, line, result, error, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long result_ = (expr); \
    if (result_ != (expected)) fail(__LINE__, #expr, result_, result_ == -1 ? errno : 0); \
} while (0)
#define ERROR(expr, expected) do { \
    long result_ = (expr); \
    int error_ = result_ == -1 ? errno : 0; \
    if (result_ != -1 || error_ != (expected)) fail(__LINE__, #expr, result_, error_); \
} while (0)
#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0, 0); } while (0)

static void step(unsigned number, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message) > 0);
}

static long wait(void *word, uint32_t expected, const struct timespec *timeout)
{
    return syscall(SYS_futex, word, FUTEX_WAIT_PRIVATE, expected, timeout, NULL, 0U);
}

static long wait_bitset(void *word, uint32_t expected, const struct timespec *timeout,
                        uint32_t mask)
{
    return syscall(SYS_futex, word, FUTEX_WAIT_BITSET_PRIVATE, expected, timeout, NULL, mask);
}

static void *inaccessible_page(size_t *size)
{
    long page_size = sysconf(_SC_PAGESIZE);
    CHECK(page_size > 0);
    *size = (size_t)page_size;
    void *page = mmap(NULL, *size, PROT_NONE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (page == MAP_FAILED) fail(__LINE__, "mmap", -1, errno);
    return page;
}

static void mismatched_words(void)
{
    uint32_t word = VALUE;
    ERROR(wait(&word, VALUE + 1, NULL), EAGAIN);
    ERROR(wait_bitset(&word, VALUE + 1, NULL, 1), EAGAIN);
    step(1, "both waits returned EAGAIN for a mismatched word without a timeout");

    ERROR(wait(&word, VALUE + 1, &zero), EAGAIN);
    ERROR(wait_bitset(&word, VALUE + 1, &zero, 1), EAGAIN);
    step(2, "both waits returned EAGAIN for a mismatched word with an expired timeout");
}

static void malformed_timeouts(void)
{
    uint32_t word = VALUE;
    const struct timespec invalid[] = {{-1, 0}, {0, -1}, {0, 1000000000L}};
    for (size_t i = 0; i < sizeof(invalid) / sizeof(invalid[0]); ++i) {
        ERROR(wait(&word, VALUE + 1, &invalid[i]), EINVAL);
        ERROR(wait_bitset(&word, VALUE + 1, &invalid[i], 1), EINVAL);
    }
    step(1, "both waits returned EINVAL for malformed timeouts before comparing the word");

    size_t size;
    void *page = inaccessible_page(&size);
    const struct timespec bad_nanoseconds = {0, 1000000000L};
    ERROR(wait(page, VALUE, &bad_nanoseconds), EINVAL);
    ERROR(wait_bitset(page, VALUE, &bad_nanoseconds, 1), EINVAL);
    ERROR(wait(page, VALUE, &zero), EFAULT);
    ERROR(wait_bitset(page, VALUE, &zero, 1), EFAULT);
    step(2, "both waits returned EINVAL before reading an inaccessible word and EFAULT with a valid timeout");
    EXPECT(munmap(page, size), 0);
}

static void inaccessible_timeout(void)
{
    size_t size;
    const struct timespec *timeout = inaccessible_page(&size);
    uint32_t words[2] = {VALUE, 0};
    void *unaligned = (unsigned char *)words + 1;
    ERROR(wait(words, VALUE + 1, timeout), EFAULT);
    ERROR(wait_bitset(words, VALUE + 1, timeout, 1), EFAULT);
    step(1, "both waits returned EFAULT for an inaccessible timeout before comparing the word");

    ERROR(wait(unaligned, VALUE + 1, timeout), EFAULT);
    ERROR(wait_bitset(unaligned, VALUE + 1, timeout, 1), EFAULT);
    ERROR(wait_bitset(words, VALUE + 1, timeout, 0), EFAULT);
    step(2, "an inaccessible timeout returned EFAULT before alignment and mask checks");
    EXPECT(munmap((void *)timeout, size), 0);
}

static void mask_and_alignment(void)
{
    uint32_t words[2] = {VALUE, 0};
    void *unaligned = (unsigned char *)words + 1;
    ERROR(wait(unaligned, VALUE + 1, &zero), EINVAL);
    ERROR(wait_bitset(unaligned, VALUE + 1, &zero, 1), EINVAL);
    step(1, "both waits returned EINVAL for an unaligned futex word with a valid timeout");

    ERROR(wait_bitset(words, VALUE + 1, &zero, 0), EINVAL);
    ERROR(wait_bitset(words, VALUE + 1, &zero, 1), EAGAIN);
    step(2, "a zero wait mask returned EINVAL before the mismatched word could return EAGAIN");
}

static void timeouts_expire(void)
{
    uint32_t word = VALUE;
    ERROR(wait(&word, VALUE, &zero), ETIMEDOUT);
    step(1, "a zero relative timeout returned ETIMEDOUT for a matching word");

    struct timespec start, end;
    EXPECT(clock_gettime(CLOCK_MONOTONIC, &start), 0);
    ERROR(wait(&word, VALUE, &delay), ETIMEDOUT);
    EXPECT(clock_gettime(CLOCK_MONOTONIC, &end), 0);
    int64_t elapsed_ns = (end.tv_sec - start.tv_sec) * INT64_C(1000000000)
                         + end.tv_nsec - start.tv_nsec;
    CHECK(elapsed_ns >= DELAY_NS);
    step(2, "a relative wait returned ETIMEDOUT after at least the requested delay");

    ERROR(wait_bitset(&word, VALUE, &zero, 1), ETIMEDOUT);
    ERROR(syscall(SYS_futex, &word, FUTEX_WAIT_BITSET_PRIVATE | FUTEX_CLOCK_REALTIME,
                  VALUE, &zero, NULL, 1U), ETIMEDOUT);
    step(3, "past absolute monotonic and realtime deadlines returned ETIMEDOUT");
}

static void wake_ignores_timeout(void)
{
    size_t size;
    void *page = inaccessible_page(&size);
    uint32_t word = VALUE;
    EXPECT(syscall(SYS_futex, &word, FUTEX_WAKE_PRIVATE, 1, page, page, 0U), 0);
    EXPECT(syscall(SYS_futex, &word, FUTEX_WAKE_BITSET_PRIVATE, 1, page, page, 1U), 0);
    step(1, "both wakes returned zero with inaccessible unused fourth and fifth arguments");
    EXPECT(munmap(page, size), 0);
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"mismatched-words", mismatched_words},
    {"malformed-timeouts", malformed_timeouts},
    {"inaccessible-timeout", inaccessible_timeout},
    {"mask-and-alignment", mask_and_alignment},
    {"timeouts-expire", timeouts_expire},
    {"wake-ignores-timeout", wake_ignores_timeout},
};

int main(int argc, char **argv)
{
    unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i) printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fputs("usage: pthread [--list | 01..06]\n", stderr);
        return 2;
    }
    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    alarm(WATCHDOG_S);
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
