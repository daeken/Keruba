// SPDX-License-Identifier: MIT
// PID 1 in a disposable initramfs. Exercise musl and the kernel together.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/reboot.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

extern int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(void), void (*)(void), void (*)(void));

#define PREFIX "SHARED v1 "
enum { PAGE_BYTES = 4096, ROUNDS = 16, SECONDS = 12 };
enum { WAIT = 0, WAKE = 1, CMP_REQUEUE = 4, PRIVATE = 128 };
#ifdef __x86_64__
enum { FUTEX_NR = 202 };
#elif defined(__aarch64__)
enum { FUTEX_NR = 98 };
#else
#error Unsupported init architecture
#endif

static const char *name;
static _Thread_local volatile int cookie = 31;

static _Noreturn void finish(void)
{
    reboot(RB_POWER_OFF);
    _exit(99);
}

static _Noreturn void fail(int line)
{
    if (getpid() != 1) _exit(line & 255);
    dprintf(1, PREFIX "FAIL %s %d\n", name, line);
    finish();
}
#define CHECK(x) do { if (!(x)) fail(__LINE__); } while (0)

static struct timespec deadline(clockid_t clock)
{
    struct timespec limit;
    CHECK(clock_gettime(clock, &limit) == 0);
    limit.tv_sec += SECONDS;
    return limit;
}

static void *new_page(void)
{
    void *page = mmap(NULL, PAGE_BYTES, PROT_READ | PROT_WRITE,
                      MAP_ANONYMOUS | MAP_SHARED, -1, 0);
    CHECK(page != MAP_FAILED);
    for (size_t i = 0; i < PAGE_BYTES; ++i) CHECK(!((unsigned char *)page)[i]);
    return page;
}

static void collect(pid_t child)
{
    int status;
    CHECK(waitpid(child, &status, 0) == child);
    CHECK(WIFEXITED(status));
    if (WEXITSTATUS(status)) fail(WEXITSTATUS(status));
}

static long wake(int *word, int flags)
{
    return syscall(FUTEX_NR, word, WAKE | flags, 1, 0, 0, 0);
}

static void move_waiter(void)
{
    int *words = new_page();
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        const struct timespec relative = { SECONDS, 0 };
        CHECK(syscall(FUTEX_NR, words, WAIT, 0, &relative, 0, 0) == 0);
        CHECK(__atomic_load_n(words + 1, __ATOMIC_ACQUIRE) == 71);
        _exit(0);
    }
    // Moving exactly one waiter establishes that the child really slept.
    // No ordering assumption about which side runs first is necessary.
    struct timespec end = deadline(CLOCK_MONOTONIC);
    for (;;) {
        long moved = syscall(FUTEX_NR, words, CMP_REQUEUE, 0, 1, words + 1, 0);
        if (moved == 1) break;
        CHECK(moved == 0);
        struct timespec now;
        CHECK(clock_gettime(CLOCK_MONOTONIC, &now) == 0);
        CHECK(now.tv_sec < end.tv_sec);
        CHECK(nanosleep(&(struct timespec){0, 1000000}, NULL) == 0);
    }
    CHECK(wake(words, 0) == 0);
    CHECK(wake(words + 1, PRIVATE) == 0);
    CHECK(wake(words + 2, 0) == 0);
    __atomic_store_n(words + 1, 71, __ATOMIC_RELEASE);
    CHECK(wake(words + 1, 0) == 1);
    CHECK(wake(words + 1, 0) == 0);
    collect(child);
    CHECK(munmap(words, PAGE_BYTES) == 0);
}

struct channel {
    pthread_mutex_t lock;
    pthread_cond_t changed;
    int value;
};

static void exchange(struct channel *channel, int expected)
{
    struct timespec end = deadline(CLOCK_REALTIME);
    while (channel->value < expected) {
        CHECK(pthread_cond_timedwait(&channel->changed, &channel->lock, &end) == 0);
    }
    CHECK(channel->value == expected);
    ++channel->value;
    CHECK(pthread_cond_signal(&channel->changed) == 0);
}

static void rendezvous(void)
{
    struct channel *channel = new_page();
    pthread_mutexattr_t mutex;
    pthread_condattr_t cond;
    CHECK(pthread_mutexattr_init(&mutex) == 0);
    CHECK(pthread_mutexattr_setpshared(&mutex, PTHREAD_PROCESS_SHARED) == 0);
    CHECK(pthread_mutex_init(&channel->lock, &mutex) == 0);
    CHECK(pthread_mutexattr_destroy(&mutex) == 0);
    CHECK(pthread_condattr_init(&cond) == 0);
    CHECK(pthread_condattr_setpshared(&cond, PTHREAD_PROCESS_SHARED) == 0);
    CHECK(pthread_cond_init(&channel->changed, &cond) == 0);
    CHECK(pthread_condattr_destroy(&cond) == 0);

    int ready[2];
    CHECK(pipe(ready) == 0);
    CHECK(pthread_mutex_lock(&channel->lock) == 0);
    pid_t child = fork();
    CHECK(child >= 0);
    if (child == 0) {
        CHECK(close(ready[0]) == 0);
        CHECK(pthread_mutex_trylock(&channel->lock) == EBUSY);
        CHECK(write(ready[1], "r", 1) == 1);
        CHECK(close(ready[1]) == 0);
        CHECK(pthread_mutex_lock(&channel->lock) == 0);
        for (int i = 0; i < ROUNDS; ++i) exchange(channel, i * 2);
        CHECK(pthread_mutex_unlock(&channel->lock) == 0);
        _exit(0);
    }
    char byte;
    CHECK(close(ready[1]) == 0);
    CHECK(read(ready[0], &byte, 1) == 1 && byte == 'r');
    CHECK(close(ready[0]) == 0);
    for (int i = 0; i < ROUNDS; ++i) exchange(channel, i * 2 + 1);
    CHECK(pthread_mutex_unlock(&channel->lock) == 0);
    collect(child);
    CHECK(channel->value == ROUNDS * 2);
    CHECK(pthread_cond_destroy(&channel->changed) == 0);
    CHECK(pthread_mutex_destroy(&channel->lock) == 0);
    CHECK(munmap(channel, PAGE_BYTES) == 0);
}

static void *worker(void *argument)
{
    CHECK(cookie == 31);
    cookie = 37;
    *(int *)argument = cookie;
    return argument;
}

static void threads(void)
{
    cookie = 42;
    for (int i = 0; i < ROUNDS; ++i) {
        int *page = new_page();
        pthread_t thread;
        void *joined;
        CHECK(pthread_create(&thread, NULL, worker, page) == 0);
        CHECK(pthread_join(thread, &joined) == 0);
        CHECK(joined == page && *page == 37 && cookie == 42);
        CHECK(munmap(page, PAGE_BYTES) == 0);
    }
}

static int main_probe(int argc, char **argv, char **envp)
{
    (void)argc; (void)argv; (void)envp;
    name = "cpus";
    CHECK(getpid() == 1);
    dprintf(1, PREFIX "BEGIN\n");
    cpu_set_t allowed;
    CPU_ZERO(&allowed);
    CHECK(sched_getaffinity(0, sizeof(allowed), &allowed) == 0);
    dprintf(1, PREFIX "CASE %s %d\n", name, CPU_COUNT(&allowed));
    name = "requeue";
    move_waiter();
    dprintf(1, PREFIX "CASE %s 1\n", name);
    name = "pshared";
    rendezvous();
    dprintf(1, PREFIX "CASE %s %d\n", name, ROUNDS);
    name = "join";
    threads();
    dprintf(1, PREFIX "CASE %s %d\n", name, ROUNDS);
    dprintf(1, PREFIX "END\n");
    finish();
}

_Noreturn void probe_start(unsigned long *stack)
{
    __libc_start_main(main_probe, (int)stack[0], (char **)(stack + 1), NULL, NULL, NULL);
    __builtin_unreachable();
}
