// SPDX-License-Identifier: MIT
// Native glibc pthread observations of the process's own procfs entries.
#define _GNU_SOURCE
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <sched.h>
#include <semaphore.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/prctl.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>

enum { LIMIT_S = 6, WATCHDOG_S = 20, STACK_BYTES = 256 * 1024, PATH_BYTES = 96 };
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *what, long value)
{
    dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u value=%ld %s\n", case_id, line, value, what);
    _Exit(1);
}

#define EXPECT(expr, expected) do { \
    long actual = (expr); \
    if (actual != (expected)) fail(__LINE__, #expr, actual); \
} while (0)
#define CHECK(expr) do { if (!(expr)) fail(__LINE__, #expr, 0); } while (0)
#define SYSTEM(expr) do { if ((expr) == -1) fail(__LINE__, #expr, errno); } while (0)

static void step(unsigned number, const char *text)
{
    CHECK(printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, text) > 0);
}

static struct timespec later(clockid_t clock)
{
    struct timespec deadline;
    SYSTEM(clock_gettime(clock, &deadline));
    deadline.tv_sec += LIMIT_S;
    return deadline;
}

static void take(sem_t *semaphore)
{
    struct timespec deadline = later(CLOCK_REALTIME);
    int result;
    do {
        result = sem_timedwait(semaphore, &deadline);
    } while (result == -1 && errno == EINTR);
    if (result == -1) fail(__LINE__, "sem_timedwait", errno);
}

static pthread_t launch(void *(*worker)(void *), void *argument)
{
    pthread_attr_t attributes;
    pthread_t thread;
    EXPECT(pthread_attr_init(&attributes), 0);
    EXPECT(pthread_attr_setstacksize(&attributes, STACK_BYTES), 0);
    EXPECT(pthread_create(&thread, &attributes, worker, argument), 0);
    EXPECT(pthread_attr_destroy(&attributes), 0);
    return thread;
}

static void joined(pthread_t thread, void *expected)
{
    struct timespec deadline = later(CLOCK_REALTIME);
    void *result;
    EXPECT(pthread_timedjoin_np(thread, &result, &deadline), 0);
    CHECK(result == expected);
}

struct parked { sem_t ready, leave; pid_t tid; };

static void prepare(struct parked *worker)
{
    SYSTEM(sem_init(&worker->ready, 0, 0));
    SYSTEM(sem_init(&worker->leave, 0, 0));
}

static void finish(struct parked *worker)
{
    SYSTEM(sem_destroy(&worker->leave));
    SYSTEM(sem_destroy(&worker->ready));
}

static void park(struct parked *worker)
{
    worker->tid = gettid();
    SYSTEM(sem_post(&worker->ready));
    take(&worker->leave);
}

static void task_path(char path[PATH_BYTES], pid_t tid, const char *file)
{
    int length = snprintf(path, PATH_BYTES, "/proc/self/task/%ld/%s", (long)tid, file);
    CHECK(length > 0 && length < PATH_BYTES);
}

static void proc_link(const char *path, const char *wanted)
{
    char link[PATH_BYTES];
    ssize_t length = readlink(path, link, sizeof(link));
    if (length == -1) fail(__LINE__, path, errno);
    CHECK(length < PATH_BYTES && (size_t)length == strlen(wanted));
    CHECK(memcmp(link, wanted, (size_t)length) == 0);
}

static void status(const char *path, pid_t group, pid_t tid, pid_t parent, unsigned threads)
{
    FILE *file = fopen(path, "r");
    if (!file) fail(__LINE__, path, errno);
    const struct { const char *label; long value; } fields[] = {
        {"Tgid:", group}, {"Pid:", tid}, {"PPid:", parent}, {"Threads:", threads},
    };
    char line[512];
    unsigned seen = 0;
    while (fgets(line, sizeof(line), file)) {
        for (unsigned i = 0; i < sizeof(fields) / sizeof(fields[0]); ++i) {
            size_t size = strlen(fields[i].label);
            if (strncmp(line, fields[i].label, size) != 0) continue;
            long value;
            char extra;
            EXPECT(sscanf(line + size, "%ld %c", &value, &extra), 1);
            if (value != fields[i].value) fail(__LINE__, fields[i].label, value);
            CHECK((seen & (1U << i)) == 0);
            seen |= 1U << i;
        }
    }
    EXPECT(ferror(file), 0);
    EXPECT(fclose(file), 0);
    EXPECT(seen, 15);
}

static void identity(pid_t leader, pid_t tid, pid_t parent)
{
    char name[PATH_BYTES];
    int length = snprintf(name, sizeof(name), "%ld", (long)leader);
    CHECK(length > 0 && (size_t)length < sizeof(name));
    proc_link("/proc/self", name);
    length = snprintf(name, sizeof(name), "%ld/task/%ld", (long)leader, (long)tid);
    CHECK(length > 0 && (size_t)length < sizeof(name));
    proc_link("/proc/thread-self", name);

    status("/proc/self/status", leader, leader, parent, 2);
    status("/proc/thread-self/status", leader, tid, parent, 2);
    task_path(name, tid, "status");
    status(name, leader, tid, parent, 2);
}

static void *identify_worker(void *opaque)
{
    CHECK(getpid() != gettid());
    identity(getpid(), gettid(), getppid());
    park(opaque);
    return opaque;
}

static void proc_identity(void)
{
    struct parked worker;
    prepare(&worker);
    pthread_t thread = launch(identify_worker, &worker);
    take(&worker.ready);
    CHECK(getpid() == gettid() && worker.tid != gettid());
    identity(getpid(), gettid(), getppid());
    step(1, "self named the leader and thread-self named the calling thread");
    char path[PATH_BYTES];
    task_path(path, worker.tid, "status");
    status(path, getpid(), worker.tid, getppid(), 2);
    step(2, "leader and worker status agreed on group parent and thread count and kept distinct task IDs");
    SYSTEM(sem_post(&worker.leave));
    joined(thread, &worker);
    finish(&worker);
}

struct directory_ids { unsigned count, found; };

static struct directory_ids scan_ids(const char *path, const pid_t *ids, unsigned count)
{
    DIR *directory = opendir(path);
    if (!directory) fail(__LINE__, path, errno);
    struct directory_ids result = {0};
    for (;;) {
        errno = 0;
        struct dirent *entry = readdir(directory);
        if (!entry) {
            if (errno) fail(__LINE__, path, errno);
            break;
        }
        const char *name = entry->d_name;
        if (name[0] < '0' || name[0] > '9') continue;
        char *end;
        long value = strtol(name, &end, 10);
        if (*end != '\0') continue;
        if (errno) fail(__LINE__, path, errno);
        ++result.count;
        for (unsigned i = 0; i < count; ++i) {
            if (value != ids[i]) continue;
            CHECK((result.found & (1U << i)) == 0);
            result.found |= 1U << i;
        }
    }
    EXPECT(closedir(directory), 0);
    return result;
}

static void task_ids(const pid_t *ids, unsigned count)
{
    struct directory_ids observed = scan_ids("/proc/self/task", ids, count);
    EXPECT(observed.count, count);
    EXPECT(observed.found, (1U << count) - 1);
}

static void quiescent(void)
{
    struct timespec deadline = later(CLOCK_MONOTONIC);
    pid_t leader = getpid();
    for (;;) {
        struct directory_ids observed = scan_ids("/proc/self/task", &leader, 1);
        if (observed.count == 1 && observed.found == 1) break;
        struct timespec now;
        SYSTEM(clock_gettime(CLOCK_MONOTONIC, &now));
        CHECK(now.tv_sec < deadline.tv_sec
              || (now.tv_sec == deadline.tv_sec && now.tv_nsec < deadline.tv_nsec));
        SYSTEM(sched_yield());
    }
    status("/proc/self/status", leader, leader, getppid(), 1);
}

static void *parked_worker(void *opaque)
{
    park(opaque);
    return opaque;
}

static void proc_task_list(void)
{
    enum { WORKERS = 3 };
    struct parked workers[WORKERS];
    pthread_t threads[WORKERS];
    pid_t ids[WORKERS + 1] = {getpid()};
    task_ids(ids, 1);
    status("/proc/self/status", ids[0], ids[0], getppid(), 1);
    for (unsigned i = 0; i < WORKERS; ++i) {
        prepare(&workers[i]);
        threads[i] = launch(parked_worker, &workers[i]);
        take(&workers[i].ready);
        ids[i + 1] = workers[i].tid;
    }
    for (unsigned i = 0; i < WORKERS + 1; ++i) {
        for (unsigned j = 0; j < i; ++j) CHECK(ids[i] != ids[j]);
    }
    task_ids(ids, WORKERS + 1);
    EXPECT(scan_ids("/proc", ids, WORKERS + 1).found, 1);
    step(1, "task enumeration listed the exact live group and proc root listed its leader");
    for (unsigned i = 1; i < WORKERS + 1; ++i) {
        char path[PATH_BYTES];
        int length = snprintf(path, sizeof(path), "/proc/%ld/status", (long)ids[i]);
        CHECK(length > 0 && (size_t)length < sizeof(path));
        status(path, ids[0], ids[i], getppid(), WORKERS + 1);
    }
    for (unsigned i = 0; i < WORKERS; ++i) {
        SYSTEM(sem_post(&workers[i].leave));
        joined(threads[i], &workers[i]);
        finish(&workers[i]);
    }
    quiescent();
    step(2, "direct status found each live worker and task enumeration returned to one after joins");
}

static void comm(const char *path, const char *name)
{
    FILE *file = fopen(path, "r");
    if (!file) fail(__LINE__, path, errno);
    char line[32];
    size_t size = strlen(name);
    CHECK(fgets(line, sizeof(line), file) != NULL);
    CHECK(strlen(line) == size + 1 && line[size] == '\n' && memcmp(line, name, size) == 0);
    EXPECT(fgetc(file), EOF);
    EXPECT(ferror(file), 0);
    EXPECT(fclose(file), 0);
}

static void *named_worker(void *opaque)
{
    SYSTEM(prctl(PR_SET_NAME, "proc-worker", 0UL, 0UL, 0UL));
    comm("/proc/thread-self/comm", "proc-worker");
    park(opaque);
    char name[16];
    SYSTEM(prctl(PR_GET_NAME, name, 0UL, 0UL, 0UL));
    CHECK(strcmp(name, "proc-renamed") == 0);
    comm("/proc/thread-self/comm", "proc-renamed");
    return opaque;
}

static void proc_comm(void)
{
    SYSTEM(prctl(PR_SET_NAME, "proc-leader", 0UL, 0UL, 0UL));
    struct parked worker;
    prepare(&worker);
    pthread_t thread = launch(named_worker, &worker);
    take(&worker.ready);
    char path[PATH_BYTES], name[16];
    task_path(path, worker.tid, "comm");
    EXPECT(pthread_getname_np(thread, name, sizeof(name)), 0);
    CHECK(strcmp(name, "proc-worker") == 0);
    comm(path, "proc-worker");
    comm("/proc/self/comm", "proc-leader");
    step(1, "worker prctl name reached sibling pthread_getname_np and its task comm file");

    EXPECT(pthread_setname_np(thread, "proc-renamed"), 0);
    EXPECT(pthread_getname_np(thread, name, sizeof(name)), 0);
    CHECK(strcmp(name, "proc-renamed") == 0);
    comm(path, "proc-renamed");
    comm("/proc/self/comm", "proc-leader");
    SYSTEM(sem_post(&worker.leave));
    joined(thread, &worker);
    finish(&worker);
    step(2, "sibling rename reached worker prctl and comm while the leader kept its own name");
}

struct detached {
    struct parked worker;
    pthread_key_t key;
    sem_t destroyed;
    atomic_uint destructions;
};

static void destroy_tls(void *opaque)
{
    struct detached *state = opaque;
    CHECK(gettid() == state->worker.tid);
    EXPECT(atomic_fetch_add(&state->destructions, 1), 0);
    SYSTEM(sem_post(&state->destroyed));
}

static void *detached_worker(void *opaque)
{
    struct detached *state = opaque;
    CHECK(pthread_getspecific(state->key) == NULL);
    EXPECT(pthread_setspecific(state->key, state), 0);
    park(&state->worker);
    CHECK(pthread_getspecific(state->key) == state);
    return NULL;
}

static void proc_detach(void)
{
    struct detached state;
    atomic_init(&state.destructions, 0);
    EXPECT(pthread_key_create(&state.key, destroy_tls), 0);
    SYSTEM(sem_init(&state.destroyed, 0, 0));
    for (unsigned round = 0; round < 8; ++round) {
        prepare(&state.worker);
        pthread_t thread = launch(detached_worker, &state);
        take(&state.worker.ready);
        EXPECT(pthread_detach(thread), 0);
        pid_t ids[] = {getpid(), state.worker.tid};
        task_ids(ids, 2);
        CHECK(pthread_getspecific(state.key) == NULL);
        SYSTEM(sem_post(&state.worker.leave));
        take(&state.destroyed);
        quiescent();
        EXPECT(atomic_exchange(&state.destructions, 0), 1);
        char path[PATH_BYTES];
        task_path(path, ids[1], "status");
        EXPECT(access(path, F_OK), -1);
        EXPECT(errno, ENOENT);
        finish(&state.worker);
    }
    step(1, "eight detached workers were visible while live and each ran its own TLS destructor once");
    step(2, "each detached exit removed its task status and returned the group to one thread");
    SYSTEM(sem_destroy(&state.destroyed));
    EXPECT(pthread_key_delete(state.key), 0);
}

static void *descriptor_worker(void *opaque)
{
    int original = *(int *)opaque;
    char thread_path[PATH_BYTES], process_path[PATH_BYTES];
    int length = snprintf(thread_path, sizeof(thread_path), "/proc/thread-self/fd/%d", original);
    CHECK(length > 0 && (size_t)length < sizeof(thread_path));
    length = snprintf(process_path, sizeof(process_path), "/proc/self/fd/%d", original);
    CHECK(length > 0 && (size_t)length < sizeof(process_path));
    proc_link(thread_path, "/dev/null");
    proc_link(process_path, "/dev/null");
    step(1, "worker thread-self and self descriptor links resolved to the same open device");

    struct stat original_stat, copy_stat;
    int copy = open(thread_path, O_RDONLY | O_CLOEXEC);
    SYSTEM(copy);
    SYSTEM(fstat(original, &original_stat));
    SYSTEM(fstat(copy, &copy_stat));
    CHECK(S_ISCHR(copy_stat.st_mode) && copy_stat.st_dev == original_stat.st_dev
          && copy_stat.st_ino == original_stat.st_ino && copy_stat.st_rdev == original_stat.st_rdev);
    char byte;
    EXPECT(read(copy, &byte, 1), 0);
    SYSTEM(close(copy));
    return opaque;
}

static void proc_descriptor(void)
{
    int original = open("/dev/null", O_RDONLY | O_CLOEXEC);
    SYSTEM(original);
    pthread_t thread = launch(descriptor_worker, &original);
    joined(thread, &original);
    char byte;
    EXPECT(read(original, &byte, 1), 0);
    SYSTEM(close(original));
    step(2, "reopening the worker descriptor link reached the same device and preserved the original descriptor");
}

static const struct { const char *name; void (*run)(void); } cases[] = {
    {"proc-identity", proc_identity},
    {"proc-task-list", proc_task_list},
    {"proc-comm", proc_comm},
    {"proc-detach", proc_detach},
    {"proc-descriptor", proc_descriptor},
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
        fputs("usage: pthread [--list | 01..05]\n", stderr);
        return 2;
    }
    case_id = (unsigned)(argv[1][1] - '0');
    EXPECT(setvbuf(stdout, NULL, _IONBF, 0), 0);
    struct sigaction watchdog = {.sa_handler = SIG_DFL};
    SYSTEM(sigemptyset(&watchdog.sa_mask));
    SYSTEM(sigaction(SIGALRM, &watchdog, NULL));
    alarm(WATCHDOG_S);
    CHECK(printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, cases[case_id - 1].name) > 0);
    cases[case_id - 1].run();
    alarm(0);
    CHECK(printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, cases[case_id - 1].name) > 0);
    return 0;
}
