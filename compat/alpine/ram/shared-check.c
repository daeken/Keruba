// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/sysinfo.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define MIB ((size_t)1024 * 1024)

#if defined(__x86_64__)
_Static_assert(SYS_futex == 202, "use x86-64 musl headers");
#elif defined(__aarch64__)
_Static_assert(SYS_futex == 98, "use AArch64 musl headers");
#endif

enum { FUTEX_WAIT = 0, FUTEX_WAKE = 1 };
static const unsigned char zeros[4096];

static _Noreturn void fail(const char *step, int error)
{
    dprintf(STDERR_FILENO, "SHARED FAIL step=%s errno=%d\n", step, error);
    _exit(1);
}

static void report(const char *phase)
{
    struct sysinfo info;
    if (sysinfo(&info) < 0)
        fail("sysinfo", errno);
    if (dprintf(STDOUT_FILENO, "SHARED SYSINFO phase=%s totalram=%lu freeram=%lu mem_unit=%u\n",
                phase, info.totalram, info.freeram, info.mem_unit) < 0)
        fail("report", errno);
}

static unsigned char *allocate(size_t bytes)
{
    unsigned char *mapping = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
                                  MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (mapping == MAP_FAILED)
        fail("mmap", errno);
    return mapping;
}

static void check_zero(const unsigned char *mapping, size_t bytes)
{
    for (size_t offset = 0; offset < bytes; offset += sizeof(zeros)) {
        if (memcmp(mapping + offset, zeros, sizeof(zeros)) != 0)
            fail("zero", 0);
    }
}

static void tags(unsigned char *mapping, size_t pages, unsigned stage, int write)
{
    for (size_t page = 0; page < pages; ++page) {
        volatile uint64_t *words = (volatile uint64_t *)(mapping + page * sizeof(zeros));
        size_t last = sizeof(zeros) / sizeof(*words) - 1;
        uint64_t value = UINT64_C(0x94d049bb133111eb) ^ ((uint64_t)stage << 32) ^ page;
        if (write) {
            words[0] = value;
            words[last] = ~value;
        } else if (words[0] != value || words[last] != ~value) {
            dprintf(STDERR_FILENO, "SHARED FAIL step=tags stage=%u page=%zu\n", stage, page);
            _exit(1);
        }
    }
}

static void unmap(unsigned char *mapping, size_t bytes)
{
    if (munmap(mapping, bytes) < 0)
        fail("munmap", errno);
}

static void wake_peer(uint32_t *word)
{
    const struct timespec delay = {.tv_nsec = 1000000};
    for (unsigned tries = 0; tries < 4000; ++tries) {
        long woke = syscall(SYS_futex, word, FUTEX_WAKE, 1, NULL, NULL, 0);
        if (woke < 0)
            fail("futex-wake", errno);
        if (woke == 1)
            return;
        if (nanosleep(&delay, NULL) < 0 && errno != EINTR)
            fail("nanosleep", errno);
    }
    fail("futex-no-peer", 0);
}

static _Noreturn void child_run(unsigned char *mapping, size_t bytes, size_t pages, uint32_t *word, int ready)
{
    unsigned char *guard = mapping + (pages / 2) * sizeof(zeros);
    // Two whole-mapping tag passes precede the parent's wake.
    const struct timespec limit = {.tv_sec = 8 + (long)(bytes / (128 * MIB))};
    tags(mapping, pages, 1, 0);
    tags(mapping, pages, 2, 1);
    if (mprotect(guard, sizeof(zeros), PROT_READ) < 0
        || mprotect(guard, sizeof(zeros), PROT_NONE) < 0)
        fail("mprotect-hide", errno);
    if (write(ready, "R", 1) != 1 || close(ready) < 0)
        fail("child-ready", errno);
    if (syscall(SYS_futex, word, FUTEX_WAIT, 0, &limit, NULL, 0) != 0)
        fail("futex-wait", errno);
    if (mprotect(guard, sizeof(zeros), PROT_READ) < 0)
        fail("mprotect-read", errno);
    tags(mapping, pages, 3, 0);
    if (mprotect(guard, sizeof(zeros), PROT_READ | PROT_WRITE) < 0)
        fail("mprotect-write", errno);
    tags(mapping, pages, 4, 1);
    unmap(mapping, bytes);
    _exit(0);
}

int main(int argc, char **argv)
{
    char *end = NULL;
    unsigned long mib = argc == 2 ? strtoul(argv[1], &end, 10) : 32;
    if (argc > 2 || (end && *end) || mib < 3 || mib > 65535) {
        dprintf(STDERR_FILENO, "usage: shared-check [MiB: 3..65535]\n");
        return 2;
    }
    if (sysconf(_SC_PAGESIZE) != (long)sizeof(zeros))
        fail("page-size", errno);
    size_t bytes = mib * MIB;
    size_t pages = bytes / sizeof(zeros);
    int pipefd[2];
    if (pipe(pipefd) < 0)
        fail("pipe", errno);

    dprintf(STDOUT_FILENO, "SHARED BEGIN mib=%lu pages=%zu\n", mib, pages);
    report("baseline");
    unsigned char *mapping = allocate(bytes);
    check_zero(mapping, bytes);
    tags(mapping, pages, 1, 1);
    report("mapped");
    // Keep the futex word out of the per-page tags and the protected page.
    uint32_t *word = (uint32_t *)(mapping + sizeof(uint64_t));

    pid_t child = fork();
    if (child < 0)
        fail("fork", errno);
    if (child == 0) {
        if (close(pipefd[0]) < 0)
            fail("child-close", errno);
        child_run(mapping, bytes, pages, word, pipefd[1]);
    }
    if (close(pipefd[1]) < 0)
        fail("parent-close", errno);
    char ready;
    if (read(pipefd[0], &ready, 1) != 1 || ready != 'R' || close(pipefd[0]) < 0)
        fail("parent-ready", errno);
    tags(mapping, pages, 2, 0);
    report("forked");
    tags(mapping, pages, 3, 1);
    wake_peer(word);
    int status;
    if (waitpid(child, &status, 0) != child || !WIFEXITED(status) || WEXITSTATUS(status) != 0)
        fail("waitpid", errno);
    tags(mapping, pages, 4, 0);
    dprintf(STDOUT_FILENO, "SHARED FORK bidirectional=ok mprotect=ok futex=ok\n");
    unmap(mapping, bytes);
    report("unmapped");

    mapping = allocate(bytes);
    check_zero(mapping, bytes);
    tags(mapping, pages, 5, 1);
    tags(mapping, pages, 5, 0);
    unmap(mapping, bytes);
    report("reused");
    dprintf(STDOUT_FILENO, "SHARED PASS mib=%lu pages=%zu\n", mib, pages);
    return 0;
}

#if !__STDC_HOSTED__
extern int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(void), void (*)(void), void (*)(void));

static int musl_main(int argc, char **argv, char **envp)
{
    (void)envp;
    return main(argc, argv);
}

_Noreturn void probe_start(unsigned long *stack)
{
    __libc_start_main(musl_main, (int)stack[0], (char **)(stack + 1), NULL, NULL, NULL);
    __builtin_unreachable();
}
#endif
