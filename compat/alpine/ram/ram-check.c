// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/sysinfo.h>
#include <unistd.h>

#define MIB ((size_t)1024 * 1024)

static const unsigned char zeros[4096];

static size_t parse_mib(const char *text)
{
    const size_t max_mib = SIZE_MAX / MIB;
    size_t value = 0;
    for (; *text; ++text) {
        if (*text < '0' || *text > '9')
            return 0;
        size_t digit = (size_t)(*text - '0');
        if (value > (max_mib - digit) / 10)
            return 0;
        value = 10 * value + digit;
    }
    return value;
}

static int fail_call(const char *operation, unsigned round, int error)
{
    dprintf(STDERR_FILENO, "RAM FAIL round=%u operation=%s errno=%d\n", round, operation, error);
    return 1;
}

static int fail_page(const char *operation, unsigned round, size_t page)
{
    dprintf(STDERR_FILENO, "RAM FAIL round=%u operation=%s page=%zu\n", round, operation, page);
    return 1;
}

static int report_memory(const char *phase, unsigned round)
{
    struct sysinfo info;
    if (sysinfo(&info) == -1)
        return fail_call("sysinfo", round, errno);
    if (dprintf(STDOUT_FILENO, "RAM SYSINFO round=%u phase=%s totalram=%lu freeram=%lu mem_unit=%u\n",
                round, phase, info.totalram, info.freeram, info.mem_unit) < 0)
        return fail_call("dprintf", round, errno);
    return 0;
}

static int page_is_zero(const unsigned char *page, size_t length)
{
    while (length > sizeof(zeros)) {
        if (memcmp(page, zeros, sizeof(zeros)) != 0)
            return 0;
        page += sizeof(zeros);
        length -= sizeof(zeros);
    }
    return memcmp(page, zeros, length) == 0;
}

static uint64_t pattern(size_t page, unsigned round)
{
    return UINT64_C(0x94d049bb133111eb) ^ ((uint64_t)page + 1)
           ^ ((uint64_t)round << 60);
}

static int check_mapping(size_t size, size_t page_size, unsigned round)
{
    unsigned char *mapping = mmap(NULL, size, PROT_READ | PROT_WRITE,
                                  MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (mapping == MAP_FAILED)
        return fail_call("mmap", round, errno);

    size_t pages = size / page_size;
    size_t last = page_size / sizeof(uint64_t) - 1;
    for (size_t i = 0; i < pages; ++i) {
        unsigned char *page = mapping + i * page_size;
        if (!page_is_zero(page, page_size))
            return fail_page("zero", round, i);
        volatile uint64_t *words = (volatile uint64_t *)page;
        uint64_t tag = pattern(i, round);
        words[0] = tag;
        words[last] = ~tag;
    }
    if (dprintf(STDOUT_FILENO, "RAM ZERO_WRITE round=%u pages=%zu\n", round, pages) < 0)
        return fail_call("dprintf", round, errno);
    if (report_memory("resident", round))
        return 1;

    for (size_t i = 0; i < pages; ++i) {
        const volatile uint64_t *words = (const volatile uint64_t *)(mapping + i * page_size);
        uint64_t tag = pattern(i, round);
        if (words[0] != tag || words[last] != ~tag)
            return fail_page("verify", round, i);
    }
    if (munmap(mapping, size) == -1)
        return fail_call("munmap", round, errno);
    if (dprintf(STDOUT_FILENO, "RAM VERIFY_UNMAP round=%u pages=%zu\n", round, pages) < 0)
        return fail_call("dprintf", round, errno);
    return report_memory("unmapped", round);
}

int main(int argc, char **argv)
{
    size_t mib = argc == 1 ? 8 : argc == 2 ? parse_mib(argv[1]) : 0;
    if (mib == 0) {
        dprintf(STDERR_FILENO, "usage: ram-check [MiB]\n");
        return 2;
    }
    size_t size = mib * MIB;
    long system_page_size = sysconf(_SC_PAGESIZE);
    if (system_page_size == -1)
        return fail_call("sysconf", 0, errno);
    size_t page_size = (size_t)system_page_size;
    if (system_page_size < (long)(2 * sizeof(uint64_t))
        || page_size % sizeof(uint64_t) != 0 || size % page_size != 0) {
        dprintf(STDERR_FILENO, "RAM FAIL operation=page-size value=%ld\n", system_page_size);
        return 1;
    }
    size_t pages = size / page_size;
    if (dprintf(STDOUT_FILENO, "RAM BEGIN mib=%zu page_size=%zu pages=%zu\n", mib, page_size, pages) < 0)
        return fail_call("dprintf", 0, errno);
    if (report_memory("baseline", 0) || check_mapping(size, page_size, 1)
        || check_mapping(size, page_size, 2))
        return 1;
    if (dprintf(STDOUT_FILENO, "RAM PASS mib=%zu page_size=%zu pages=%zu\n", mib, page_size, pages) < 0)
        return fail_call("dprintf", 0, errno);
    return 0;
}

#if !__STDC_HOSTED__
// The repository's freestanding ELF entry still delegates startup to musl.
extern int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(void), void (*)(void), void (*)(void));

static int musl_main(int argc, char **argv, char **envp)
{
    (void)envp;
    return main(argc, argv);
}

_Noreturn void probe_start(unsigned long *stack)
{
    int argc = (int)stack[0];
    char **argv = (char **)(stack + 1);
    __libc_start_main(musl_main, argc, argv, NULL, NULL, NULL);
    __builtin_unreachable();
}
#endif
