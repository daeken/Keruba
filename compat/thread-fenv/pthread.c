// SPDX-License-Identifier: MIT
// Check that a thread keeps its own floating-point environment while
// its siblings choose different rounding modes and change CPUs.
#define _GNU_SOURCE
#include <fenv.h>
#include <math.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

enum { ROUNDS = 8 };
static pthread_barrier_t ready;
static _Thread_local volatile sig_atomic_t handled;
static unsigned last;

static _Noreturn void fail(unsigned line, const char *expr)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD 01 FAIL line=%u %s\n", line, expr);
    _exit(1);
}

#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr); } while (0)

static void meet(void)
{
    int rc = pthread_barrier_wait(&ready);
    CHECK(rc == 0 || rc == PTHREAD_BARRIER_SERIAL_THREAD);
}

static void caught(int sig)
{
    handled = sig;
}

static void configure(int mode, int flags)
{
    CHECK(fesetround(mode) == 0);
    CHECK(feclearexcept(FE_ALL_EXCEPT) == 0);
    if (flags)
        CHECK(feraiseexcept(flags) == 0);
}

static void verify(int mode, int flags)
{
    // nearbyint observes the current direction without raising FE_INEXACT.
    CHECK(fegetround() == mode);
    CHECK(fetestexcept(FE_INEXACT) == flags);
    CHECK(nearbyint(1.75) == (mode == FE_UPWARD ? 2.0 : 1.0));
    CHECK(nearbyint(-1.75) == (mode == FE_DOWNWARD ? -2.0 : -1.0));
    CHECK(fetestexcept(FE_INEXACT) == flags);
}

static void *worker(void *arg)
{
    const unsigned id = *(const unsigned *)arg;
    const int mode = id == 0 ? FE_DOWNWARD : FE_UPWARD;
    const int flags = id == 0 ? 0 : FE_INEXACT;
    // The parent has already changed its own mode by the first rendezvous.
    meet();
    verify(FE_UPWARD, FE_INEXACT);
    configure(mode, flags);
    for (unsigned i = 0; i < ROUNDS; ++i) {
        unsigned cpu = ((i + id) & 1) ? last : 0;
        cpu_set_t mask;
        CPU_ZERO(&mask);
        CPU_SET(cpu, &mask);
        CHECK(sched_setaffinity(0, sizeof(mask), &mask) == 0);
        meet();
        CHECK(sched_yield() == 0);
        CHECK(sched_getcpu() == (int)cpu);
        verify(mode, flags);
        handled = 0;
        CHECK(pthread_kill(pthread_self(), SIGUSR1) == 0);
        CHECK(handled == SIGUSR1);
        verify(mode, flags);
        meet();
    }
    return arg;
}

int main(int argc, char **argv)
{
    if (argc != 2 || strcmp(argv[1], "01"))
        return 2;
    CHECK(dprintf(1, "KERUBA-PTHREAD 01 BEGIN fenv\n") > 0);
    cpu_set_t allowed;
    CHECK(sched_getaffinity(0, sizeof(allowed), &allowed) == 0);
    int n = CPU_COUNT(&allowed);
    CHECK(n >= 1 && n <= 4);
    last = (unsigned)n - 1;
    for (unsigned i = 0; i <= last; ++i)
        CHECK(CPU_ISSET(i, &allowed));
    CHECK(dprintf(1, "K-FENV online=%d\n", n) > 0);
    struct sigaction sa = { .sa_handler = caught };
    CHECK(sigemptyset(&sa.sa_mask) == 0);
    CHECK(sigaction(SIGUSR1, &sa, NULL) == 0);
    CHECK(pthread_barrier_init(&ready, NULL, 3) == 0);

    fenv_t initial;
    CHECK(fegetenv(&initial) == 0);
    configure(FE_UPWARD, FE_INEXACT);
    pthread_t threads[2];
    unsigned ids[2] = {0, 1};
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(pthread_create(&threads[i], NULL, worker, &ids[i]) == 0);
        verify(FE_UPWARD, FE_INEXACT);
    }
    configure(FE_TOWARDZERO, 0);
    meet();
    for (unsigned round = 0; round < ROUNDS; ++round) {
        meet();
        verify(FE_TOWARDZERO, 0);
        meet();
    }
    for (unsigned i = 0; i < 2; ++i) {
        void *result = NULL;
        CHECK(pthread_join(threads[i], &result) == 0 && result == &ids[i]);
    }
    verify(FE_TOWARDZERO, 0);
    CHECK(handled == 0);
    CHECK(fesetenv(&initial) == 0);
    CHECK(pthread_barrier_destroy(&ready) == 0);

    CHECK(dprintf(1, "KERUBA-PTHREAD 01 STEP 01 both workers inherited the creation environment\n") > 0);
    CHECK(dprintf(1, "KERUBA-PTHREAD 01 STEP 02 three modes and two flag states survived eight rounds\n") > 0);
    CHECK(dprintf(1, "KERUBA-PTHREAD 01 STEP 03 sixteen directed signals returned to the original modes\n") > 0);
    CHECK(dprintf(1, "KERUBA-PTHREAD 01 PASS fenv\n") > 0);
    return 0;
}
