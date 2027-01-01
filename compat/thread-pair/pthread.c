// SPDX-License-Identifier: MIT
// Positive pthread workloads for native Linux and serialized Keruba.
#define _GNU_SOURCE
#include <errno.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

enum {
    WORKERS = 2,
    STACK_BYTES = 128 * 1024,
    WATCHDOG_SECONDS = 30,
    CHUNK_STEPS = 65536,
    CPU_ROUNDS = 256,
    VM_ROUNDS = 16,
};

#define TLS_INITIAL UINT64_C(0x726f6f745f746c73)
#define TLS_LEADER UINT64_C(0x6c65616465725f31)
#define SEED UINT64_C(0x123456789abcdef0)
#define SCALE UINT64_C(2862933555777941757)

static unsigned case_id;
static _Thread_local volatile uint64_t accumulator = TLS_INITIAL;

static _Noreturn void fail(unsigned line, const char *operation, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u error=%d %s\n",
            case_id, line, error, operation);
    _Exit(1);
}

#define CHECK(condition) do { \
    if (!(condition)) fail(__LINE__, #condition, 0); \
} while (0)
#define PTHREAD(operation) do { \
    int error = (operation); \
    if (error != 0) fail(__LINE__, #operation, error); \
} while (0)
#define SYSTEM(operation) do { \
    if ((operation) == -1) fail(__LINE__, #operation, errno); \
} while (0)

static void step(unsigned number, const char *message)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message) > 0);
}

struct pair;

struct member {
    struct pair *pair;
    unsigned slot;
    int cpu;
    cpu_set_t mask;
    pid_t tid;
    uint64_t result;
    atomic_uint completed;
};

struct pair {
    pthread_barrier_t gate;
    struct member members[WORKERS];
    size_t page_bytes;
    unsigned rounds;
    atomic_uint completed;
    const uint64_t *expected;
};

// Affine iteration modulo 2^64 with a different seed and increment per slot.
// Compute constants by composing the affine map CHUNK_STEPS * rounds times.
static const uint64_t cpu_results[WORKERS] = {
    UINT64_C(0xa1054e4b3bbcdef0), UINT64_C(0x8000450bb5bcdef1),
};
static const uint64_t vm_results[WORKERS] = {
    UINT64_C(0x8b34fff5c4ccdef0), UINT64_C(0x32659361cc6cdef1),
};

static void meet(struct pair *pair)
{
    int error = pthread_barrier_wait(&pair->gate);
    if (error != 0 && error != PTHREAD_BARRIER_SERIAL_THREAD)
        fail(__LINE__, "pthread_barrier_wait", error);
}

static void check_placement(const struct member *member)
{
    cpu_set_t actual;
    CPU_ZERO(&actual);
    PTHREAD(pthread_getaffinity_np(pthread_self(), sizeof(actual), &actual));
    CHECK(CPU_EQUAL(&member->mask, &actual));
    int cpu = sched_getcpu();
    SYSTEM(cpu);
    CHECK(cpu >= 0 && cpu < CPU_SETSIZE && CPU_ISSET(cpu, &actual));
}

static void mapping_cycle(struct member *member, unsigned round)
{
    struct pair *pair = member->pair;
    size_t page = pair->page_bytes;
    void *mapping = mmap(NULL, 2 * page, PROT_READ | PROT_WRITE,
                         MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (mapping == MAP_FAILED)
        fail(__LINE__, "mmap", errno);

    volatile unsigned char *bytes = mapping;
    unsigned char first = 1 + WORKERS * round + member->slot;
    unsigned char second = first ^ 0xc3;
    CHECK(bytes[0] == 0 && bytes[page - 1] == 0);
    CHECK(bytes[page] == 0 && bytes[2 * page - 1] == 0);
    bytes[0] = bytes[page - 1] = first;
    bytes[page] = bytes[2 * page - 1] = second;

    // Both members have a live mapping when the protection changes begin.
    meet(pair);
    SYSTEM(mprotect(mapping, page, PROT_READ));
    CHECK(bytes[0] == first && bytes[page - 1] == first);
    CHECK(bytes[page] == second && bytes[2 * page - 1] == second);
    bytes[page] = first;
    SYSTEM(mprotect(mapping, page, PROT_READ | PROT_WRITE));
    bytes[page - 1] = second;
    CHECK(bytes[0] == first && bytes[page - 1] == second);
    CHECK(bytes[page] == first && bytes[2 * page - 1] == second);
    meet(pair);
    SYSTEM(munmap(mapping, 2 * page));
}

static void *work(void *opaque)
{
    struct member *member = opaque;
    struct pair *pair = member->pair;
    CHECK(accumulator == TLS_INITIAL);
    accumulator = SEED + member->slot;
    member->tid = gettid();
    CHECK(member->tid > 0 && member->tid != getpid());
    check_placement(member);
    meet(pair);
    if (member->slot == 0) {
        const struct member *first = &pair->members[0];
        const struct member *second = &pair->members[1];
        CHECK(first->tid != second->tid);
        CHECK(printf("K-PAIR %02u tid0=%ld tid1=%ld pin0=%d pin1=%d\n",
                     case_id, (long)first->tid, (long)second->tid,
                     first->cpu, second->cpu) > 0);
    }
    meet(pair);

    uint64_t increment = 11 + 2 * member->slot;
    for (unsigned round = 0; round < pair->rounds; ++round) {
        if (pair->page_bytes)
            mapping_cycle(member, round);
        uint64_t value = accumulator;
        for (unsigned i = 0; i < CHUNK_STEPS; ++i)
            value = SCALE * value + increment;
        accumulator = value;
        atomic_fetch_add_explicit(&member->completed, 1, memory_order_relaxed);
        atomic_fetch_add_explicit(&pair->completed, 1, memory_order_relaxed);
    }
    member->result = accumulator;
    CHECK(member->result == pair->expected[member->slot]);
    check_placement(member);

    // Publish the result to the sibling and keep both threads live through
    // the final round, even when one thread is scheduled ahead of the other.
    meet(pair);
    unsigned peer = 1 - member->slot;
    CHECK(pair->members[peer].result == pair->expected[peer]);
    CHECK(accumulator == pair->expected[member->slot]);
    return member;
}

static pthread_t start(struct member *member)
{
    pthread_t thread;
    pthread_attr_t attr;
    PTHREAD(pthread_attr_init(&attr));
    PTHREAD(pthread_attr_setstacksize(&attr, STACK_BYTES));
    if (member->cpu >= 0)
        PTHREAD(pthread_attr_setaffinity_np(&attr, sizeof(member->mask), &member->mask));
    PTHREAD(pthread_create(&thread, &attr, work, member));
    PTHREAD(pthread_attr_destroy(&attr));
    return thread;
}

static void run_pair(int pin, int vm)
{
    struct pair pair = {
        .rounds = vm ? VM_ROUNDS : CPU_ROUNDS,
        .expected = vm ? vm_results : cpu_results,
    };
    if (vm) {
        long page_bytes = sysconf(_SC_PAGESIZE);
        CHECK(page_bytes > 1 && (unsigned long)page_bytes <= SIZE_MAX / 2);
        pair.page_bytes = (size_t)page_bytes;
    }
    atomic_init(&pair.completed, 0);
    PTHREAD(pthread_barrier_init(&pair.gate, NULL, WORKERS));

    cpu_set_t inherited;
    CPU_ZERO(&inherited);
    SYSTEM(sched_getaffinity(0, sizeof(inherited), &inherited));
    int cpus[WORKERS] = {0};
    unsigned found = 0;
    for (int cpu = 0; cpu < CPU_SETSIZE && found < WORKERS; ++cpu) {
        if (CPU_ISSET(cpu, &inherited))
            cpus[found++] = cpu;
    }
    CHECK(found > 0);
    if (found == 1)
        cpus[1] = cpus[0];

    pthread_t threads[WORKERS];
    for (unsigned i = 0; i < WORKERS; ++i) {
        struct member *member = &pair.members[i];
        member->pair = &pair;
        member->slot = i;
        member->cpu = pin ? cpus[i] : -1;
        member->mask = inherited;
        if (pin) {
            CPU_ZERO(&member->mask);
            CPU_SET(member->cpu, &member->mask);
        }
        atomic_init(&member->completed, 0);
        threads[i] = start(member);
    }
    for (unsigned i = 0; i < WORKERS; ++i) {
        void *result;
        PTHREAD(pthread_join(threads[i], &result));
        CHECK(result == &pair.members[i]);
        CHECK(atomic_load_explicit(&pair.members[i].completed, memory_order_relaxed) == pair.rounds);
    }
    CHECK(atomic_load_explicit(&pair.completed, memory_order_relaxed) == WORKERS * pair.rounds);
    CHECK(accumulator == TLS_LEADER);
    PTHREAD(pthread_barrier_destroy(&pair.gate));

    if (vm)
        step(1, "both workers preserved their page data across sixteen mapping cycles");
    else
        step(1, "both workers completed all 256 arithmetic chunks under the expected masks");
    step(2, "both workers observed the peer result and kept independent TLS");
}

static const struct { const char *name; int pin, vm; } cases[] = {
    {"pair-pinned", 1, 0},
    {"pair-unpinned", 0, 0},
    {"pair-mappings", 1, 1},
};

int main(int argc, char **argv)
{
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i)
            printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fputs("usage: pthread [--list | 01..03]\n", stderr);
        return 2;
    }

    case_id = (unsigned)(argv[1][1] - '0');
    CHECK(setvbuf(stdout, NULL, _IONBF, 0) == 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    SYSTEM(sigaddset(&watchdog.sa_mask, SIGALRM));
    PTHREAD(pthread_sigmask(SIG_UNBLOCK, &watchdog.sa_mask, NULL));
    alarm(WATCHDOG_SECONDS);

    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    CHECK(accumulator == TLS_INITIAL);
    accumulator = TLS_LEADER;
    run_pair(cases[case_id - 1].pin, cases[case_id - 1].vm);
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
