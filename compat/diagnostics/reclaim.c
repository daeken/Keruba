// SPDX-License-Identifier: MIT
// The same PID 1 and musl loader boot with one different byte in /cycles.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/reboot.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

extern int __libc_start_main(int (*)(int, char **, char **), int, char **,
                             void (*)(void), void (*)(void), void (*)(void));

enum { WORKERS = 4, PAGE_BYTES = 4096 };
#define PREFIX "RECLAIM v1 "
static _Thread_local volatile int cookie = 17;

static _Noreturn void finish(void)
{
    reboot(RB_POWER_OFF);
    _exit(99);
}

static _Noreturn void fail(int line)
{
    if (getpid() != 1) _exit(1);
    dprintf(1, PREFIX "FAIL batch %d\n", line);
    finish();
}
#define CHECK(x) do { if (!(x)) fail(__LINE__); } while (0)

struct worker {
    int ready, gate, value;
    int *slot;
};

static void *work(void *argument)
{
    struct worker *w = argument;
    CHECK(cookie == 17 && *w->slot == 0);
    cookie = w->value;
    CHECK(write(w->ready, "r", 1) == 1);
    char token;
    CHECK(read(w->gate, &token, 1) == 1 && token == 'g');
    CHECK(cookie == w->value);
    *w->slot = cookie;
    return argument;
}

static void batch(int round)
{
    int *page = mmap(NULL, PAGE_BYTES, PROT_READ | PROT_WRITE, MAP_ANONYMOUS | MAP_SHARED, -1, 0);
    CHECK(page != MAP_FAILED && page[WORKERS] == 0);
    pid_t child = fork();
    CHECK(child >= 0);
    if (!child) {
        page[WORKERS] = 100 + round;
        _exit(0);
    }
    int status;
    CHECK(waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0);
    CHECK(page[WORKERS] == 100 + round);
    int ready[2], gate[2];
    CHECK(pipe(ready) == 0 && pipe(gate) == 0);
    pthread_t threads[WORKERS];
    struct worker workers[WORKERS];
    for (int i = 0; i < WORKERS; ++i) {
        workers[i] = (struct worker){ready[1], gate[0], 1000 + WORKERS * round + i, &page[i]};
        CHECK(pthread_create(&threads[i], NULL, work, &workers[i]) == 0);
    }
    // No worker can leave until the parent has heard from all four.
    for (int i = 0; i < WORKERS; ++i) {
        char token;
        CHECK(read(ready[0], &token, 1) == 1 && token == 'r');
    }
    for (int i = 0; i < WORKERS; ++i) CHECK(write(gate[1], "g", 1) == 1);
    for (int i = 0; i < WORKERS; ++i) {
        void *joined;
        CHECK(pthread_join(threads[i], &joined) == 0 && joined == &workers[i]);
        CHECK(page[i] == workers[i].value && cookie == 42);
    }
    CHECK(close(ready[0]) == 0 && close(ready[1]) == 0);
    CHECK(close(gate[0]) == 0 && close(gate[1]) == 0);
    CHECK(munmap(page, PAGE_BYTES) == 0);
}

static int main_probe(int argc, char **argv, char **envp)
{
    (void)argc; (void)argv; (void)envp;
    CHECK(getpid() == 1);
    cpu_set_t allowed;
    CPU_ZERO(&allowed);
    CHECK(sched_getaffinity(0, sizeof(allowed), &allowed) == 0);
    int fd = open("/cycles", O_RDONLY);
    unsigned char rounds, extra;
    CHECK(fd == 3 && read(fd, &rounds, 1) == 1 && read(fd, &extra, 1) == 0);
    CHECK(close(fd) == 0 && (rounds == 0 || rounds == 1 || rounds == 32));
    cookie = 42;
    for (int i = 0; i < rounds; ++i) batch(i);
    // Keep the protocol together even if the reference kernel logs a
    // timer notice during the workload. Wait for console output to drain
    // before rebooting, reapplying the terminal's existing settings.
    struct termios settings;
    CHECK(tcgetattr(1, &settings) == 0);
    char result[192];
    int n = snprintf(result, sizeof(result),
                     PREFIX "BEGIN\n" PREFIX "CASE cpus %d\n"
                     PREFIX "CASE forks %u\n" PREFIX "CASE joins %d\n"
                     PREFIX "END\n", CPU_COUNT(&allowed), (unsigned)rounds,
                     rounds * WORKERS);
    CHECK(n > 0 && (size_t)n < sizeof(result));
    CHECK(write(1, result, (size_t)n) == n);
    CHECK(tcsetattr(1, TCSADRAIN, &settings) == 0);
    finish();
}

_Noreturn void probe_start(unsigned long *stack)
{
    __libc_start_main(main_probe, (int)stack[0], (char **)(stack + 1), NULL, NULL, NULL);
    __builtin_unreachable();
}
