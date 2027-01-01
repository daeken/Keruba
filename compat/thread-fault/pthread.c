// SPDX-License-Identifier: MIT
// A sibling changes the permissions of one ordinary anonymous page.
// Verify Linux's signal attribution without relying on thread timing.
#define _GNU_SOURCE
#include <pthread.h>
#include <setjmp.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

static const char *const names[] = {"fault-readonly", "fault-none"};
static pthread_barrier_t ready;
static unsigned case_id;
static unsigned char *page;
static _Thread_local sigjmp_buf resume;
static _Thread_local volatile sig_atomic_t armed, observed, correct_address;
enum { OFFSET = 17, PAGE = 4096 };

static _Noreturn void fail(unsigned line, const char *operation, long result)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u result=%ld %s\n",
            case_id, line, result, operation);
    _Exit(1);
}
#define EXPECT(operation, expected) do { \
    long result_ = (operation); \
    if (result_ != (long)(expected)) fail(__LINE__, #operation, result_); \
} while (0)
#define CHECK(condition) EXPECT(!!(condition), 1)

static void step(unsigned index, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, index, message) > 0);
}

static void catch_fault(int signal, siginfo_t *info, void *context)
{
    (void)context;
    if (!armed || signal != SIGSEGV || !info || info->si_signo != SIGSEGV)
        _exit(70);
    armed = 0;
    observed = info->si_code;
    correct_address = info->si_addr == page + OFFSET;
    siglongjmp(resume, 1);
}

static void meet(void)
{
    int rc = pthread_barrier_wait(&ready);
    if (rc != 0 && rc != PTHREAD_BARRIER_SERIAL_THREAD)
        fail(__LINE__, "pthread_barrier_wait", rc);
}

static void *worker(void *unused)
{
    (void)unused;
    // The leader has applied mprotect before releasing this barrier.
    meet();
    if (sigsetjmp(resume, 1) == 0) {
        armed = 1;
        volatile unsigned char *location = page + OFFSET;
        if (case_id == 1)
            *location = 0x3c;
        else
            (void)*location;
        fail(__LINE__, "unexpected access", 0);
    }
    EXPECT(correct_address, 1);
    step(1, "the accessing thread caught SIGSEGV at the protected byte");
    EXPECT(observed, SEGV_ACCERR);
    sigset_t blocked;
    EXPECT(pthread_sigmask(SIG_SETMASK, NULL, &blocked), 0);
    EXPECT(sigismember(&blocked, SIGSEGV), 0);
    step(2, "the mapped page reported SEGV_ACCERR and the worker restored its signal mask");
    return NULL;
}

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "--list")) {
        for (unsigned i = 0; i < 2; i++)
            printf("%02u %s\n", i + 1, names[i]);
        return 0;
    }
    if (argc != 2 || (strcmp(argv[1], "01") && strcmp(argv[1], "02")))
        return 2;
    case_id = (unsigned)(argv[1][1] - '0');
    setbuf(stdout, NULL);
    alarm(30);
    const char *name = names[case_id - 1];
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, name) > 0);
    page = mmap(NULL, PAGE, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    CHECK(page != MAP_FAILED);
    page[OFFSET] = 0xa7;
    struct sigaction action = {.sa_flags = SA_SIGINFO, .sa_sigaction = catch_fault};
    EXPECT(sigemptyset(&action.sa_mask), 0);
    EXPECT(sigaction(SIGSEGV, &action, NULL), 0);
    sigset_t mask;
    EXPECT(sigemptyset(&mask), 0);
    EXPECT(sigaddset(&mask, SIGSEGV), 0);
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &mask, NULL), 0);
    EXPECT(pthread_barrier_init(&ready, NULL, 2), 0);
    pthread_attr_t attr;
    EXPECT(pthread_attr_init(&attr), 0);
    EXPECT(pthread_attr_setstacksize(&attr, 256 * 1024), 0);
    pthread_t thread;
    EXPECT(pthread_create(&thread, &attr, worker, NULL), 0);
    EXPECT(pthread_attr_destroy(&attr), 0);
    EXPECT(mprotect(page, PAGE, case_id == 1 ? PROT_READ : PROT_NONE), 0);
    meet();
    EXPECT(pthread_join(thread, NULL), 0);
    EXPECT(pthread_barrier_destroy(&ready), 0);
    CHECK(!armed && !observed && !correct_address);
    EXPECT(mprotect(page, PAGE, PROT_READ | PROT_WRITE), 0);
    EXPECT(page[OFFSET], 0xa7);
    EXPECT(munmap(page, PAGE), 0);
    step(3, "the leader kept its own signal state and recovered the original byte");
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, name) > 0);
    return 0;
}
