// SPDX-License-Identifier: MIT
// Failed exec preserves the calling pthread and its live process resources.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

enum { LIMIT_S = 10, WATCHDOG_S = 20, STACK_BYTES = 128 * 1024 };
typedef _Atomic uint32_t futex_word;
_Static_assert(sizeof(futex_word) == 4, "futex words are 32-bit");

static unsigned case_id;
static _Thread_local volatile unsigned tls_token;

static _Noreturn void fail(unsigned line, const char *what, long result, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u result=%ld errno=%d %s\n",
            case_id, line, result, error, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long result_ = (expr); \
    int error_ = result_ == -1 ? errno : 0; \
    if (result_ != (expected)) fail(__LINE__, #expr, result_, error_); \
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

static struct timespec now(clockid_t clock)
{
    struct timespec time;
    EXPECT(clock_gettime(clock, &time), 0);
    return time;
}

static struct timespec deadline(clockid_t clock)
{
    struct timespec time = now(clock);
    time.tv_sec += LIMIT_S;
    return time;
}

static pthread_t launch(void *(*entry)(void *), void *state)
{
    pthread_attr_t attributes;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attributes), 0);
    EXPECT(pthread_attr_setstacksize(&attributes, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attributes, entry, state), 0);
    EXPECT(pthread_attr_destroy(&attributes), 0);
    return thread;
}

static void join(pthread_t thread, const void *expected)
{
    struct timespec limit = deadline(CLOCK_REALTIME);
    void *returned = NULL;
    EXPECT(pthread_timedjoin_np(thread, &returned, &limit), 0);
    CHECK(returned == expected);
}

static void missing_exec(void)
{
    const char *path = "/.__keruba_pthread_missing_exec__";
    struct stat status;
    ERROR(stat(path, &status), ENOENT);
    char *const args[] = {"keruba-missing-image", NULL};
    ERROR(execve(path, args, environ), ENOENT);
}

struct parked_thread {
    futex_word source, destination;
    _Atomic pid_t tid;
    pid_t pid, parent;
    struct timespec limit;
};

static void park(struct parked_thread *gate)
{
    CHECK(getpid() == gate->pid && getppid() == gate->parent);
    pid_t tid = gettid();
    atomic_store_explicit(&gate->tid, tid, memory_order_release);
    EXPECT(syscall(SYS_futex, &gate->source, FUTEX_WAIT_BITSET_PRIVATE, 0,
                   &gate->limit, NULL, FUTEX_BITSET_MATCH_ANY), 0);
    CHECK(getpid() == gate->pid && getppid() == gate->parent && gettid() == tid);
}

static pid_t enroll(struct parked_thread *gate)
{
    for (;;) {
        // Moving one waiter proves kernel enrollment without releasing it.
        long moved = syscall(SYS_futex, &gate->source, FUTEX_REQUEUE_PRIVATE,
                             0, 1UL, &gate->destination, 0);
        if (moved == 1) break;
        if (moved != 0)
            fail(__LINE__, "FUTEX_REQUEUE_PRIVATE", moved, moved == -1 ? errno : 0);
        struct timespec time = now(CLOCK_MONOTONIC);
        if (time.tv_sec > gate->limit.tv_sec ||
            (time.tv_sec == gate->limit.tv_sec && time.tv_nsec >= gate->limit.tv_nsec))
            fail(__LINE__, "waiting for a private futex waiter", 0, ETIMEDOUT);
        EXPECT(sched_yield(), 0);
    }
    pid_t tid = atomic_load_explicit(&gate->tid, memory_order_acquire);
    CHECK(tid > 0);
    return tid;
}

static void release_parked(struct parked_thread *gate)
{
    EXPECT(syscall(SYS_futex, &gate->source, FUTEX_WAKE_PRIVATE, 1, 0UL, NULL, 0), 0);
    EXPECT(syscall(SYS_futex, &gate->destination, FUTEX_WAKE_PRIVATE, 1, 0UL, NULL, 0), 1);
}

static void *missing_worker(void *opaque)
{
    struct parked_thread *gate = opaque;
    const pid_t tid = gettid();
    CHECK(tid != gate->pid && enroll(gate) == gate->pid);
    CHECK(getpid() == gate->pid && getppid() == gate->parent);
    missing_exec();
    CHECK(getpid() == gate->pid && getppid() == gate->parent && gettid() == tid);
    step(1, "nonleader exec returned ENOENT with its original process and thread IDs");
    release_parked(gate);
    return gate;
}

static void worker_missing(void)
{
    struct parked_thread gate = {
        .pid = getpid(), .parent = getppid(), .limit = deadline(CLOCK_MONOTONIC),
    };
    CHECK(gettid() == gate.pid);
    pthread_t worker = launch(missing_worker, &gate);
    park(&gate);
    join(worker, &gate);
    step(2, "the original leader woke from its moved futex queue and joined the caller");
}

struct mapping_state {
    struct parked_thread gate;
    futex_word *value;
};

static void *mapped_waiter(void *opaque)
{
    struct mapping_state *state = opaque;
    CHECK(gettid() != state->gate.pid);
    EXPECT(atomic_load(state->value), 41);
    park(&state->gate);
    EXPECT(atomic_exchange(state->value, 43), 42);
    return state;
}

static void *fresh_worker(void *opaque)
{
    struct mapping_state *state = opaque;
    CHECK(getpid() == state->gate.pid && getppid() == state->gate.parent);
    const pid_t tid = gettid();
    CHECK(tid != state->gate.pid && tid != atomic_load(&state->gate.tid));
    EXPECT(atomic_exchange(state->value, 42), 41);
    return state;
}

static void leader_missing(void)
{
    void *memory = mmap(NULL, sizeof(futex_word), PROT_READ | PROT_WRITE,
                        MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (memory == MAP_FAILED) fail(__LINE__, "mmap", -1, errno);
    struct mapping_state state = {
        .gate = {.pid = getpid(), .parent = getppid(), .limit = deadline(CLOCK_MONOTONIC)},
        .value = memory,
    };
    atomic_init(state.value, 41);
    pthread_t sibling = launch(mapped_waiter, &state);
    CHECK(enroll(&state.gate) != state.gate.pid);

    missing_exec();
    CHECK(getpid() == state.gate.pid && getppid() == state.gate.parent && gettid() == state.gate.pid);
    EXPECT(atomic_load(state.value), 41);
    step(1, "leader exec returned ENOENT with its original identity and mapping");

    pthread_t fresh = launch(fresh_worker, &state);
    join(fresh, &state);
    release_parked(&state.gate);
    join(sibling, &state);
    EXPECT(atomic_load(state.value), 43);
    EXPECT(munmap(memory, sizeof(futex_word)), 0);
    step(2, "a new pthread joined and the parked sibling resumed through the same mapping");
}

static volatile sig_atomic_t caught_signal;

static void signal_handler(int number)
{
    caught_signal = number;
}

static sigset_t signal_set(int signal)
{
    sigset_t set;
    EXPECT(sigemptyset(&set), 0);
    EXPECT(sigaddset(&set, signal), 0);
    return set;
}

static void check_signal_state(int blocked, int unblocked)
{
    sigset_t mask;
    EXPECT(pthread_sigmask(SIG_SETMASK, NULL, &mask), 0);
    EXPECT(sigismember(&mask, blocked), 1);
    EXPECT(sigismember(&mask, unblocked), 0);
    struct sigaction action;
    EXPECT(sigaction(SIGUSR1, NULL, &action), 0);
    CHECK(action.sa_handler == signal_handler && caught_signal == 0);
}

static void *malformed_worker(void *opaque)
{
    const char *path = opaque;
    const pid_t pid = getpid();
    const pid_t tid = gettid();
    CHECK(tid != pid && tls_token == 0);
    tls_token = 72;

    const sigset_t blocked = signal_set(SIGUSR2);
    EXPECT(pthread_sigmask(SIG_SETMASK, &blocked, NULL), 0);
    EXPECT(pthread_kill(pthread_self(), SIGUSR2), 0);
    sigset_t pending;
    EXPECT(sigpending(&pending), 0);
    EXPECT(sigismember(&pending, SIGUSR2), 1);

    char *const args[] = {"keruba-malformed-image", NULL};
    ERROR(execve(path, args, environ), ENOEXEC);
    CHECK(getpid() == pid && gettid() == tid && tls_token == 72);
    check_signal_state(SIGUSR2, SIGUSR1);
    EXPECT(sigpending(&pending), 0);
    EXPECT(sigismember(&pending, SIGUSR2), 1);
    const struct timespec no_wait = {0};
    EXPECT(sigtimedwait(&blocked, NULL, &no_wait), SIGUSR2);
    step(1, "malformed exec returned ENOEXEC and kept the worker TLS, signal mask and pending signal");
    return opaque;
}

static void malformed_image(void)
{
    char path[] = "./keruba-failed-exec.XXXXXX";
    static const char data[] = "This file is not an executable image.\n";
    int file = mkstemp(path);
    if (file == -1) fail(__LINE__, "mkstemp", -1, errno);
    EXPECT(write(file, data, sizeof(data) - 1), sizeof(data) - 1);
    EXPECT(fchmod(file, 0700), 0);
    EXPECT(close(file), 0);

    struct sigaction action = {.sa_handler = signal_handler};
    EXPECT(sigemptyset(&action.sa_mask), 0);
    EXPECT(sigaction(SIGUSR1, &action, NULL), 0);
    const sigset_t blocked = signal_set(SIGUSR1);
    EXPECT(pthread_sigmask(SIG_SETMASK, &blocked, NULL), 0);
    tls_token = 71;
    pthread_t worker = launch(malformed_worker, path);
    join(worker, path);
    CHECK(tls_token == 71);
    check_signal_state(SIGUSR1, SIGUSR2);
    sigset_t pending;
    EXPECT(sigpending(&pending), 0);
    EXPECT(sigismember(&pending, SIGUSR2), 0);
    EXPECT(unlink(path), 0);
    step(2, "the leader retained its separate TLS and signal mask and the caught disposition");
}

static void *pipe_worker(void *opaque)
{
    const int *descriptors = opaque;
    CHECK(gettid() != getpid());
    missing_exec();
    EXPECT(fcntl(descriptors[1], F_GETFD), 0);
    EXPECT(fcntl(descriptors[2], F_GETFD), FD_CLOEXEC);
    EXPECT(write(descriptors[1], "A", 1), 1);
    EXPECT(write(descriptors[2], "B", 1), 1);
    step(1, "nonleader exec returned ENOENT and both pipe writers kept their descriptor flags");
    return opaque;
}

static void pipe_lifetime(void)
{
    int descriptors[3];
    EXPECT(pipe2(descriptors, O_NONBLOCK), 0);
    descriptors[2] = fcntl(descriptors[1], F_DUPFD_CLOEXEC, 0);
    if (descriptors[2] == -1) fail(__LINE__, "F_DUPFD_CLOEXEC", -1, errno);
    pthread_t worker = launch(pipe_worker, descriptors);
    join(worker, descriptors);

    EXPECT(fcntl(descriptors[1], F_GETFD), 0);
    EXPECT(fcntl(descriptors[2], F_GETFD), FD_CLOEXEC);
    char data[2];
    EXPECT(read(descriptors[0], data, sizeof(data)), sizeof(data));
    CHECK(data[0] == 'A' && data[1] == 'B');
    EXPECT(close(descriptors[1]), 0);
    ERROR(read(descriptors[0], data, 1), EAGAIN);
    EXPECT(close(descriptors[2]), 0);
    EXPECT(read(descriptors[0], data, 1), 0);
    EXPECT(close(descriptors[0]), 0);
    step(2, "the leader read both bytes and saw EOF after closing the last writer");
}

struct exec_state {
    struct parked_thread gate;
    int pipe[2];
};

static void format_number(char *text, size_t size, int number)
{
    int length = snprintf(text, size, "%d", number);
    CHECK(length > 0 && (size_t)length < size);
}

static void *retrying_worker(void *opaque)
{
    struct exec_state *state = opaque;
    const pid_t tid = gettid();
    CHECK(tid != state->gate.pid && enroll(&state->gate) == state->gate.pid);
    CHECK(getpid() == state->gate.pid && getppid() == state->gate.parent);
    tls_token = 73;
    missing_exec();
    CHECK(getpid() == state->gate.pid && gettid() == tid && tls_token == 73);
    EXPECT(fcntl(state->pipe[0], F_GETFD), 0);
    EXPECT(fcntl(state->pipe[1], F_GETFD), FD_CLOEXEC);
    EXPECT(write(state->pipe[1], "K", 1), 1);
    step(1, "nonleader exec returned ENOENT before retrying with a valid executable");

    char pid[32], parent[32], reader[32], writer[32];
    format_number(pid, sizeof(pid), state->gate.pid);
    format_number(parent, sizeof(parent), state->gate.parent);
    format_number(reader, sizeof(reader), state->pipe[0]);
    format_number(writer, sizeof(writer), state->pipe[1]);
    char *const args[] = {"keruba-pthread", "--after-exec", pid, parent, reader, writer, NULL};
    execve("/proc/self/exe", args, environ);
    fail(__LINE__, "execve /proc/self/exe", -1, errno);
}

static void retry_exec(void)
{
    struct exec_state state = {
        .gate = {.pid = getpid(), .parent = getppid(), .limit = deadline(CLOCK_MONOTONIC)},
    };
    EXPECT(pipe2(state.pipe, O_NONBLOCK | O_CLOEXEC), 0);
    EXPECT(fcntl(state.pipe[0], F_SETFD, 0), 0);
    CHECK(gettid() == state.gate.pid);
    launch(retrying_worker, &state);
    park(&state.gate);
    fail(__LINE__, "old leader returned from its futex wait during successful exec", 0, 0);
}

static int parse_number(const char *text)
{
    char *end;
    errno = 0;
    long number = strtol(text, &end, 10);
    CHECK(!errno && end != text && *end == '\0' && number >= 0 && number <= INT_MAX);
    return (int)number;
}

static void after_exec(char **args)
{
    const pid_t pid = parse_number(args[0]);
    const pid_t parent = parse_number(args[1]);
    const int reader = parse_number(args[2]);
    const int writer = parse_number(args[3]);
    CHECK(getpid() == pid && gettid() == pid && getppid() == parent && tls_token == 0);
    EXPECT(fcntl(reader, F_GETFD), 0);
    ERROR(fcntl(writer, F_GETFD), EBADF);
    char token;
    EXPECT(read(reader, &token, 1), 1);
    EXPECT(token, 'K');
    EXPECT(read(reader, &token, 1), 0);
    EXPECT(close(reader), 0);
    step(2, "the replacement became leader, read the inherited byte and saw its close-on-exec writer close");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"worker-missing-exec", worker_missing},
    {"leader-missing-exec", leader_missing},
    {"malformed-exec", malformed_image},
    {"failed-exec-pipe", pipe_lifetime},
    {"failed-then-successful-exec", retry_exec},
};

enum { RETRY_CASE = 5 };

int main(int argc, char **argv)
{
    unsigned count = sizeof(cases) / sizeof(cases[0]);
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i) printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    const int replacement = argc == 6 && strcmp(argv[1], "--after-exec") == 0;
    if (replacement) {
        case_id = RETRY_CASE;
    } else if (argc == 2 && strlen(argv[1]) == 2 && argv[1][0] == '0' &&
               argv[1][1] >= '1' && (unsigned)(argv[1][1] - '0') <= count) {
        case_id = (unsigned)(argv[1][1] - '0');
    } else {
        fputs("usage: pthread [--list | 01..05]\n", stderr);
        return 2;
    }

    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    alarm(WATCHDOG_S);
    if (replacement) {
        after_exec(argv + 2);
    } else {
        CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
        cases[case_id - 1].run();
    }
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
