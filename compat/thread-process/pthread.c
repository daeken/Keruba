// SPDX-License-Identifier: MIT
// One native glibc thread/process scenario per Ubuntu Base process.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <linux/futex.h>
#include <pthread.h>
#include <sched.h>
#include <semaphore.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum {
    LIMIT_MS = 6000, WATCHDOG_S = 20, STACK_BYTES = 128 * 1024,
    FORK_STATUS = 43, SLOT_WORKERS = 8, SLOT_ROUNDS = 12,
};
static unsigned case_id;
static volatile sig_atomic_t handled;

static _Noreturn void fail(unsigned line, const char *what, int error)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u error=%d %s\n", case_id, line, error, what);
    _Exit(1);
}

#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define EXPECT(expr, expected) do { \
    int actual = (expr); \
    if (actual != (expected)) fail(__LINE__, #expr, actual); \
} while (0)
#define SYSTEM(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)

static void step(unsigned number, const char *text)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, text) > 0);
}

static struct timespec later(clockid_t clock, long milliseconds)
{
    struct timespec value;
    SYSTEM(clock_gettime(clock, &value));
    value.tv_sec += milliseconds / 1000;
    value.tv_nsec += (milliseconds % 1000) * 1000000;
    if (value.tv_nsec >= 1000000000L) {
        ++value.tv_sec;
        value.tv_nsec -= 1000000000L;
    }
    return value;
}

static int expired(struct timespec deadline)
{
    struct timespec now = later(CLOCK_MONOTONIC, 0);
    return now.tv_sec > deadline.tv_sec ||
           (now.tv_sec == deadline.tv_sec && now.tv_nsec >= deadline.tv_nsec);
}

static int timed_take(sem_t *sem, long milliseconds)
{
    const struct timespec until = later(CLOCK_REALTIME, milliseconds);
    int result;
    do {
        result = sem_timedwait(sem, &until);
    } while (result == -1 && errno == EINTR);
    return result;
}

static void take(sem_t *sem)
{
    SYSTEM(timed_take(sem, LIMIT_MS));
}

static pthread_t launch(void *(*function)(void *), void *argument)
{
    pthread_attr_t attributes;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attributes), 0);
    EXPECT(pthread_attr_setstacksize(&attributes, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attributes, function, argument), 0);
    EXPECT(pthread_attr_destroy(&attributes), 0);
    return thread;
}

static void join(pthread_t thread, const void *expected)
{
    void *value;
    const struct timespec until = later(CLOCK_REALTIME, LIMIT_MS);
    EXPECT(pthread_timedjoin_np(thread, &value, &until), 0);
    CHECK(value == expected);
}

struct proc_status {
    pid_t pid, parent, group;
    int threads;
};

static long decimal(const char *text, char **end)
{
    errno = 0;
    long value = strtol(text, end, 10);
    CHECK(*end != text && errno == 0 && value >= 0 && value <= INT_MAX);
    return value;
}

static struct proc_status self_status(void)
{
    struct proc_status status = {.pid = -1, .parent = -1, .group = -1, .threads = -1};
    const struct { const char *name; int *value; } fields[] = {
        {"Pid:", &status.pid}, {"PPid:", &status.parent},
        {"Tgid:", &status.group}, {"Threads:", &status.threads},
    };
    FILE *file = fopen("/proc/self/status", "r");
    if (!file) fail(__LINE__, "open /proc/self/status", errno);
    char *line = NULL;
    size_t size = 0;
    while (getline(&line, &size, file) >= 0) {
        for (size_t i = 0; i < sizeof(fields) / sizeof(fields[0]); ++i) {
            size_t length = strlen(fields[i].name);
            if (strncmp(line, fields[i].name, length) != 0)
                continue;
            char *end;
            CHECK(*fields[i].value == -1);
            *fields[i].value = (int)decimal(line + length, &end);
            CHECK(strcmp(end, "\n") == 0);
        }
    }
    CHECK(feof(file) && !ferror(file));
    free(line);
    EXPECT(fclose(file), 0);
    CHECK(status.pid > 0 && status.parent >= 0 && status.group > 0 && status.threads > 0);
    return status;
}

static int thread_count(pid_t pid, pid_t parent)
{
    struct proc_status status = self_status();
    CHECK(status.pid == pid && status.group == pid && status.parent == parent);
    return status.threads;
}

struct fork_state {
    sem_t ready, reap;
    pid_t process, parent, sibling, caller, child;
    int gate[2];
};

static void *fork_caller(void *opaque)
{
    struct fork_state *state = opaque;
    state->caller = gettid();
    CHECK(getpid() == state->process && getppid() == state->parent);
    CHECK(state->caller != state->process && state->caller != state->sibling);
    const pid_t child = fork();
    SYSTEM(child);
    if (child == 0) {
        // The child of a multithreaded process can check identity and
        // handshake using syscalls before exiting without libc locks.
        if (close(state->gate[1]) == -1) _exit(1);
        char token;
        ssize_t got;
        do {
            got = read(state->gate[0], &token, 1);
        } while (got == -1 && errno == EINTR);
        pid_t pid = getpid();
        _exit(got == 1 && token == 'x' && getppid() == state->process &&
              syscall(SYS_gettid) == pid && pid != state->process && pid != state->caller &&
              pid != state->sibling ? FORK_STATUS : 1);
    }
    state->child = child;
    return state;
}

static void *fork_reaper(void *opaque)
{
    struct fork_state *state = opaque;
    state->sibling = gettid();
    CHECK(state->sibling != state->process);
    SYSTEM(sem_post(&state->ready));
    take(&state->reap);
    CHECK(getpid() == state->process && getppid() == state->parent && gettid() == state->sibling);
    int status;
    pid_t waited = waitpid(state->child, &status, WNOHANG);
    SYSTEM(waited);
    CHECK(waited == 0);
    CHECK(write(state->gate[1], "x", 1) == 1);
    do {
        waited = waitpid(state->child, &status, 0);
    } while (waited == -1 && errno == EINTR);
    SYSTEM(waited);
    CHECK(waited == state->child && WIFEXITED(status) && WEXITSTATUS(status) == FORK_STATUS);
    SYSTEM(close(state->gate[1]));
    return state;
}

static void fork_sibling_wait(void)
{
    struct fork_state state = {.process = getpid(), .parent = getppid()};
    SYSTEM(pipe(state.gate));
    SYSTEM(sem_init(&state.ready, 0, 0));
    SYSTEM(sem_init(&state.reap, 0, 0));
    pthread_t reaper = launch(fork_reaper, &state);
    take(&state.ready);
    pthread_t caller = launch(fork_caller, &state);
    join(caller, &state);
    SYSTEM(close(state.gate[0]));
    CHECK(state.child > 0);
    step(1, "fork caller joined while its child and sibling were still live");
    SYSTEM(sem_post(&state.reap));
    join(reaper, &state);
    step(2, "sibling observed the live child and reaped its verified process identity");
    SYSTEM(sem_destroy(&state.reap));
    SYSTEM(sem_destroy(&state.ready));
}

static sigset_t signal_set(int number)
{
    sigset_t set;
    SYSTEM(sigemptyset(&set));
    SYSTEM(sigaddset(&set, number));
    return set;
}

static void handle(int number)
{
    if (number == SIGUSR1) handled = 1;
}

static void set_handler(int number, void (*handler)(int))
{
    struct sigaction action = {.sa_handler = handler};
    SYSTEM(sigemptyset(&action.sa_mask));
    SYSTEM(sigaction(number, &action, NULL));
}

static int pending(int number)
{
    sigset_t set;
    SYSTEM(sigpending(&set));
    return sigismember(&set, number);
}

static int receive(const sigset_t *set, siginfo_t *info)
{
    const struct timespec until = {.tv_sec = LIMIT_MS / 1000};
    int result = sigtimedwait(set, info, &until);
    SYSTEM(result);
    return result;
}

struct exec_state {
    sem_t ready, hold;
    pid_t pid, parent;
};

static void *exec_sibling(void *opaque)
{
    struct exec_state *state = opaque;
    CHECK(getpid() == state->pid && gettid() != state->pid);
    SYSTEM(sem_post(&state->ready));
    take(&state->hold);
    fail(__LINE__, "old sibling escaped the exec gate", 0);
}

static void *exec_caller(void *opaque)
{
    const struct exec_state *state = opaque;
    CHECK(getpid() == state->pid && gettid() != state->pid);
    EXPECT(pthread_kill(pthread_self(), SIGUSR1), 0);
    CHECK(pending(SIGUSR1) == 1 && handled == 0);
    char pid[32], parent[32];
    int length = snprintf(pid, sizeof(pid), "%d", state->pid);
    CHECK(length > 0 && (size_t)length < sizeof(pid));
    length = snprintf(parent, sizeof(parent), "%d", state->parent);
    CHECK(length > 0 && (size_t)length < sizeof(parent));
    char *const args[] = {"keruba-pthread", "--after-exec", pid, parent, NULL};
    step(1, "nonleader entered exec with a pending blocked signal and a live sibling");
    execv("/proc/self/exe", args);
    fail(__LINE__, "execv /proc/self/exe", errno);
}

static void exec_signal_state(void)
{
    sigset_t both = signal_set(SIGUSR1);
    SYSTEM(sigaddset(&both, SIGUSR2));
    EXPECT(pthread_sigmask(SIG_BLOCK, &both, NULL), 0);
    set_handler(SIGUSR1, handle);
    set_handler(SIGUSR2, SIG_IGN);
    struct exec_state state = {.pid = getpid(), .parent = getppid()};
    SYSTEM(sem_init(&state.ready, 0, 0));
    SYSTEM(sem_init(&state.hold, 0, 0));
    launch(exec_sibling, &state);
    take(&state.ready);
    pthread_t worker = launch(exec_caller, &state);
    join(worker, NULL);
    fail(__LINE__, "old leader survived worker exec", 0);
}

static void after_exec(const char *pid_text, const char *parent_text)
{
    char *end;
    const pid_t pid = (pid_t)decimal(pid_text, &end);
    CHECK(*end == '\0' && pid > 0);
    const pid_t parent = (pid_t)decimal(parent_text, &end);
    CHECK(*end == '\0');
    CHECK(getpid() == pid && gettid() == pid && getppid() == parent);
    EXPECT(thread_count(pid, parent), 1);

    struct sigaction caught, ignored;
    SYSTEM(sigaction(SIGUSR1, NULL, &caught));
    SYSTEM(sigaction(SIGUSR2, NULL, &ignored));
    CHECK(caught.sa_handler == SIG_DFL && ignored.sa_handler == SIG_IGN);
    sigset_t mask;
    EXPECT(pthread_sigmask(SIG_SETMASK, NULL, &mask), 0);
    CHECK(sigismember(&mask, SIGUSR1) == 1 && sigismember(&mask, SIGUSR2) == 1);
    CHECK(pending(SIGUSR1) == 1);
    const sigset_t usr1 = signal_set(SIGUSR1);
    EXPECT(receive(&usr1, NULL), SIGUSR1);
    CHECK(pending(SIGUSR1) == 0);
    step(2, "one replacement thread retained mask and pending signal with correct dispositions");
}

struct shared_signal {
    sem_t ready, queued, checked, allow_receive;
    pid_t pid, sender, receiver;
    sigset_t usr1;
};

static void *queue_signal(void *opaque)
{
    struct shared_signal *state = opaque;
    state->sender = gettid();
    CHECK(state->sender != state->pid && getpid() == state->pid);
    SYSTEM(kill(state->pid, SIGUSR1));
    CHECK(pending(SIGUSR1) == 1);
    SYSTEM(sem_post(&state->queued));
    take(&state->checked);
    return state;
}

static void *receive_signal(void *opaque)
{
    struct shared_signal *state = opaque;
    state->receiver = gettid();
    CHECK(state->receiver != state->pid && getpid() == state->pid);
    SYSTEM(sem_post(&state->ready));
    take(&state->allow_receive);
    CHECK(pending(SIGUSR1) == 1);
    siginfo_t info;
    EXPECT(receive(&state->usr1, &info), SIGUSR1);
    CHECK(info.si_signo == SIGUSR1 && info.si_code == SI_USER && info.si_pid == state->pid);
    CHECK(pending(SIGUSR1) == 0);
    return state;
}

static void signal_shared_pending(void)
{
    struct shared_signal state = {.pid = getpid(), .usr1 = signal_set(SIGUSR1)};
    EXPECT(pthread_sigmask(SIG_BLOCK, &state.usr1, NULL), 0);
    set_handler(SIGUSR1, SIG_DFL);
    SYSTEM(sem_init(&state.ready, 0, 0));
    SYSTEM(sem_init(&state.queued, 0, 0));
    SYSTEM(sem_init(&state.checked, 0, 0));
    SYSTEM(sem_init(&state.allow_receive, 0, 0));
    pthread_t receiver = launch(receive_signal, &state);
    take(&state.ready);
    pthread_t sender = launch(queue_signal, &state);
    take(&state.queued);
    CHECK(state.sender != state.receiver && pending(SIGUSR1) == 1);
    step(1, "sender and leader observed the same process-directed blocked signal");
    SYSTEM(sem_post(&state.allow_receive));
    join(receiver, &state);
    CHECK(pending(SIGUSR1) == 0);
    SYSTEM(sem_post(&state.checked));
    join(sender, &state);
    step(2, "different worker consumed the signal with the sender process identity");
    SYSTEM(sem_destroy(&state.allow_receive));
    SYSTEM(sem_destroy(&state.checked));
    SYSTEM(sem_destroy(&state.queued));
    SYSTEM(sem_destroy(&state.ready));
}

struct futex_wait {
    sem_t ready, interrupted, leave;
};

static void *futex_waiter(void *opaque)
{
    struct futex_wait *state = opaque;
    const sigset_t usr1 = signal_set(SIGUSR1);
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &usr1, NULL), 0);
    uint32_t word = 0;
    const struct timespec until = {.tv_sec = LIMIT_MS / 1000};
    SYSTEM(sem_post(&state->ready));
    long result = syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 0, &until, NULL, 0);
    if (result != -1 || errno != EINTR) fail(__LINE__, "FUTEX_WAIT_PRIVATE expected EINTR", (int)result == -1 ? errno : 0);
    CHECK(handled == 1 && word == 0);
    EXPECT(pthread_sigmask(SIG_BLOCK, &usr1, NULL), 0);
    SYSTEM(sem_post(&state->interrupted));
    take(&state->leave);
    return state;
}

static void futex_eintr(void)
{
    set_handler(SIGUSR1, handle);
    struct futex_wait state;
    SYSTEM(sem_init(&state.ready, 0, 0));
    SYSTEM(sem_init(&state.interrupted, 0, 0));
    SYSTEM(sem_init(&state.leave, 0, 0));
    pthread_t worker = launch(futex_waiter, &state);
    take(&state.ready);
    step(1, "waiter armed a private futex wait and a handler without SA_RESTART");
    const struct timespec until = later(CLOCK_MONOTONIC, LIMIT_MS);
    for (;;) {
        // Retry if the signal beat syscall entry. EINTR in the waiter is
        // the proof of interruption, and completion keeps the thread live.
        EXPECT(pthread_kill(worker, SIGUSR1), 0);
        if (timed_take(&state.interrupted, 10) == 0) break;
        CHECK(errno == ETIMEDOUT && !expired(until));
    }
    SYSTEM(sem_post(&state.leave));
    join(worker, &state);
    step(2, "directed signal handler ran and the pending futex returned EINTR");
    SYSTEM(sem_destroy(&state.leave));
    SYSTEM(sem_destroy(&state.interrupted));
    SYSTEM(sem_destroy(&state.ready));
}

struct slot_round {
    sem_t ready, inspect, sampled, leave;
    pid_t pid, parent;
    pid_t tids[SLOT_WORKERS];
};

struct slot_member {
    struct slot_round *round;
    unsigned index;
};

static void *slot_worker(void *opaque)
{
    struct slot_member *member = opaque;
    struct slot_round *round = member->round;
    const pid_t tid = gettid();
    CHECK(getpid() == round->pid && getppid() == round->parent && tid > 0 && tid != round->pid);
    round->tids[member->index] = tid;
    SYSTEM(sem_post(&round->ready));
    if (member->index == 0) {
        take(&round->inspect);
        EXPECT(thread_count(round->pid, round->parent), SLOT_WORKERS + 1);
        SYSTEM(sem_post(&round->sampled));
    }
    take(&round->leave);
    return member;
}

static void run_slot_round(pid_t pid, pid_t parent)
{
    struct slot_round round = {.pid = pid, .parent = parent};
    SYSTEM(sem_init(&round.ready, 0, 0));
    SYSTEM(sem_init(&round.inspect, 0, 0));
    SYSTEM(sem_init(&round.sampled, 0, 0));
    SYSTEM(sem_init(&round.leave, 0, 0));

    pthread_t workers[SLOT_WORKERS];
    struct slot_member members[SLOT_WORKERS];
    for (unsigned i = 0; i < SLOT_WORKERS; ++i) {
        members[i] = (struct slot_member){&round, i};
        workers[i] = launch(slot_worker, &members[i]);
    }
    for (unsigned i = 0; i < SLOT_WORKERS; ++i) take(&round.ready);
    for (unsigned i = 0; i < SLOT_WORKERS; ++i)
        for (unsigned j = 0; j < i; ++j)
            CHECK(round.tids[i] != round.tids[j]);
    EXPECT(thread_count(pid, parent), SLOT_WORKERS + 1);
    SYSTEM(sem_post(&round.inspect));
    take(&round.sampled);
    for (unsigned i = 0; i < SLOT_WORKERS; ++i) SYSTEM(sem_post(&round.leave));
    for (unsigned i = 0; i < SLOT_WORKERS; ++i) join(workers[i], &members[i]);

    // Linux may wake a joiner before updating the procfs thread count.
    const struct timespec until = later(CLOCK_MONOTONIC, LIMIT_MS);
    for (;;) {
        int count = thread_count(pid, parent);
        if (count == 1) break;
        CHECK(count <= SLOT_WORKERS + 1 && !expired(until));
        SYSTEM(sched_yield());
    }
    SYSTEM(sem_destroy(&round.leave));
    SYSTEM(sem_destroy(&round.sampled));
    SYSTEM(sem_destroy(&round.inspect));
    SYSTEM(sem_destroy(&round.ready));
}

static void proc_thread_slots(void)
{
    pid_t pid = getpid(), parent = getppid();
    CHECK(gettid() == pid);
    EXPECT(thread_count(pid, parent), 1);
    run_slot_round(pid, parent);
    step(1, "leader and worker saw nine live threads with one process and parent identity");
    for (unsigned i = 1; i < SLOT_ROUNDS; ++i) run_slot_round(pid, parent);
    step(2, "twelve eight-worker batches each returned to one reported thread");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"fork-sibling-wait", fork_sibling_wait},
    {"exec-signal-state", exec_signal_state},
    {"signal-shared-pending", signal_shared_pending},
    {"futex-eintr", futex_eintr},
    {"proc-thread-slots", proc_thread_slots},
};

static void pass(void)
{
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
}

int main(int argc, char **argv)
{
    const unsigned count = sizeof(cases) / sizeof(cases[0]);
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    if (argc == 4 && strcmp(argv[1], "--after-exec") == 0) {
        case_id = 2;
        after_exec(argv[2], argv[3]);
        pass();
        return 0;
    }
    if (argc == 2 && strcmp(argv[1], "--list") == 0) {
        for (unsigned i = 0; i < count; ++i) printf("%02u %s\n", i + 1, cases[i].name);
        return 0;
    }
    if (argc != 2 || strlen(argv[1]) != 2 || argv[1][0] != '0'
        || argv[1][1] < '1' || (unsigned)(argv[1][1] - '0') > count) {
        fprintf(stderr, "usage: pthread [--list | 01..%02u]\n", count);
        return 2;
    }
    case_id = (unsigned)(argv[1][1] - '0');
    set_handler(SIGALRM, SIG_DFL);
    const sigset_t watchdog = signal_set(SIGALRM);
    EXPECT(pthread_sigmask(SIG_UNBLOCK, &watchdog, NULL), 0);
    alarm(WATCHDOG_S);
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    pass();
    return 0;
}
