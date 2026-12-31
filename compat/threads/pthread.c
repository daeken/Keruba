// SPDX-License-Identifier: MIT
// Each case runs as a separate native Linux process.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum {
	STACK_BYTES = 128 * 1024,
	HANDSHAKE_MILLIS = 5000,
	TIMEOUT_MILLIS = 100,
	REPETITIONS = 128,
	REPEAT_WORKERS = 4,
	EXIT_GROUP_STATUS = 61,
	FORK_WORKER_STATUS = 62,
	TLS_INITIAL = 0x1234,
};

static unsigned case_id;
static _Thread_local unsigned tls_initial = TLS_INITIAL;
static _Thread_local unsigned tls_zero;
static _Thread_local volatile sig_atomic_t caught_signal;

static _Noreturn void fail(unsigned line, const char *operation, int error)
{
	dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u error=%d %s\n",
		case_id, line, error, operation);
	_Exit(1);
}

#define CHECK(condition) do { \
	if (!(condition)) \
		fail(__LINE__, #condition, 0); \
} while (0)

#define PTHREAD(operation) do { \
	int error_ = (operation); \
	if (error_ != 0) \
		fail(__LINE__, #operation, error_); \
} while (0)

#define SYSTEM(operation) do { \
	if ((operation) == -1) \
		fail(__LINE__, #operation, errno); \
} while (0)

static void step(unsigned number, const char *message)
{
	printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message);
}

static struct timespec now(clockid_t clock)
{
	struct timespec time;
	SYSTEM(clock_gettime(clock, &time));
	return time;
}

static struct timespec deadline(clockid_t clock, long millis)
{
	struct timespec time = now(clock);
	time.tv_sec += millis / 1000;
	time.tv_nsec += (millis % 1000) * 1000000L;
	if (time.tv_nsec >= 1000000000L) {
		time.tv_sec++;
		time.tv_nsec -= 1000000000L;
	}
	return time;
}

static int reached(struct timespec time, struct timespec limit)
{
	return time.tv_sec > limit.tv_sec ||
		(time.tv_sec == limit.tv_sec && time.tv_nsec >= limit.tv_nsec);
}

static void wait_value(const atomic_int *flag, int expected, const char *description)
{
	const struct timespec limit = deadline(CLOCK_MONOTONIC, HANDSHAKE_MILLIS);
	while (atomic_load_explicit(flag, memory_order_acquire) != expected) {
		if (reached(now(CLOCK_MONOTONIC), limit))
			fail(__LINE__, description, ETIMEDOUT);
		SYSTEM(sched_yield());
	}
}

static pthread_t create(void *(*routine)(void *), void *argument)
{
	pthread_attr_t attributes;
	pthread_t thread;
	PTHREAD(pthread_attr_init(&attributes));
	PTHREAD(pthread_attr_setstacksize(&attributes, STACK_BYTES));
	PTHREAD(pthread_create(&thread, &attributes, routine, argument));
	PTHREAD(pthread_attr_destroy(&attributes));
	return thread;
}

static void join(pthread_t thread, void *expected)
{
	void *result;
	PTHREAD(pthread_join(thread, &result));
	CHECK(result == expected);
}

struct identity {
	pthread_t leader;
	pthread_t self;
	pid_t pid;
	const unsigned *leader_tls;
	atomic_int ready;
	atomic_int leave;
};

static void *identity_worker(void *opaque)
{
	struct identity *state = opaque;
	CHECK(getpid() == state->pid);
	CHECK(gettid() > 0 && gettid() != state->pid);
	CHECK(!pthread_equal(pthread_self(), state->leader));
	CHECK(&tls_initial != state->leader_tls);
	CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
	tls_initial = 0x21;
	tls_zero = 0x22;
	state->self = pthread_self();
	atomic_store_explicit(&state->ready, 1, memory_order_release);
	wait_value(&state->leave, 1, "identity release");
	CHECK(tls_initial == 0x21 && tls_zero == 0x22);
	return state;
}

static void identity_tls(void)
{
	struct identity state = {
		.leader = pthread_self(),
		.pid = getpid(),
		.leader_tls = &tls_initial,
	};
	CHECK(gettid() == state.pid);
	CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
	tls_initial = 0x31;
	tls_zero = 0x32;
	step(1, "create child with independent TLS");
	pthread_t thread = create(identity_worker, &state);
	wait_value(&state.ready, 1, "child identity");
	CHECK(pthread_equal(thread, state.self));
	atomic_store_explicit(&state.leave, 1, memory_order_release);
	join(thread, &state);
	CHECK(tls_initial == 0x31 && tls_zero == 0x32);
	step(2, "joined child with shared PID and distinct TID and TLS");
}

struct descriptors {
	int original;
	int duplicate;
};

static void *fd_worker(void *opaque)
{
	struct descriptors *state = opaque;
	char byte;
	CHECK(read(state->original, &byte, 1) == 1 && byte == 'a');
	state->duplicate = dup(state->original);
	CHECK(state->duplicate >= 0);
	SYSTEM(fcntl(state->duplicate, F_SETFD, FD_CLOEXEC));
	SYSTEM(close(state->original));
	return state;
}

static void shared_fd(void)
{
	const char *directory = getenv("TMPDIR");
	char path[PATH_MAX];
	int length = snprintf(path, sizeof(path), "%s/keruba-pthread.XXXXXX",
			      directory && *directory ? directory : "/tmp");
	CHECK(length > 0 && (size_t)length < sizeof(path));
	struct descriptors state = { .original = mkstemp(path), .duplicate = -1 };
	CHECK(state.original >= 0);
	SYSTEM(unlink(path));
	CHECK(write(state.original, "ab", 2) == 2);
	CHECK(lseek(state.original, 0, SEEK_SET) == 0);
	step(1, "child reads and changes the shared descriptor table");
	join(create(fd_worker, &state), &state);
	CHECK(fcntl(state.original, F_GETFD) == -1 && errno == EBADF);
	CHECK(fcntl(state.duplicate, F_GETFD) == FD_CLOEXEC);
	char byte;
	CHECK(read(state.duplicate, &byte, 1) == 1 && byte == 'b');
	SYSTEM(close(state.duplicate));
	step(2, "parent sees child close, duplicate, flags and file offset");
}

struct mutex_state {
	pthread_mutex_t mutex;
	atomic_int contested;
	int value;
};

static void *mutex_worker(void *opaque)
{
	struct mutex_state *state = opaque;
	CHECK(pthread_mutex_trylock(&state->mutex) == EBUSY);
	atomic_store_explicit(&state->contested, 1, memory_order_release);
	PTHREAD(pthread_mutex_lock(&state->mutex));
	CHECK(state->value == 2);
	state->value = 3;
	PTHREAD(pthread_mutex_unlock(&state->mutex));
	return state;
}

static void mutex_case(void)
{
	struct mutex_state state = { .mutex = PTHREAD_MUTEX_INITIALIZER, .value = 1 };
	PTHREAD(pthread_mutex_lock(&state.mutex));
	pthread_t thread = create(mutex_worker, &state);
	wait_value(&state.contested, 1, "contended mutex trylock");
	step(1, "child could not acquire the locked mutex with trylock");
	CHECK(state.value == 1);
	state.value = 2;
	PTHREAD(pthread_mutex_unlock(&state.mutex));
	join(thread, &state);
	CHECK(state.value == 3);
	PTHREAD(pthread_mutex_destroy(&state.mutex));
	step(2, "child acquired the mutex and observed the protected write");
}

struct condition_state {
	pthread_mutex_t mutex;
	pthread_cond_t condition;
	int waiting;
	int proceed;
	int finished;
};

static void *condition_worker(void *opaque)
{
	struct condition_state *state = opaque;
	PTHREAD(pthread_mutex_lock(&state->mutex));
	state->waiting = 1;
	PTHREAD(pthread_cond_signal(&state->condition));
	while (!state->proceed)
		PTHREAD(pthread_cond_wait(&state->condition, &state->mutex));
	state->finished = 1;
	PTHREAD(pthread_mutex_unlock(&state->mutex));
	return state;
}

static void condition_wake(void)
{
	struct condition_state state = {
		.mutex = PTHREAD_MUTEX_INITIALIZER,
		.condition = PTHREAD_COND_INITIALIZER,
	};
	PTHREAD(pthread_mutex_lock(&state.mutex));
	pthread_t thread = create(condition_worker, &state);
	while (!state.waiting)
		PTHREAD(pthread_cond_wait(&state.condition, &state.mutex));
	CHECK(!state.finished);
	step(1, "parent reacquired mutex after child entered condition wait");
	state.proceed = 1;
	PTHREAD(pthread_cond_signal(&state.condition));
	PTHREAD(pthread_mutex_unlock(&state.mutex));
	join(thread, &state);
	CHECK(state.finished);
	PTHREAD(pthread_cond_destroy(&state.condition));
	PTHREAD(pthread_mutex_destroy(&state.mutex));
	step(2, "signal woke child and child observed the predicate");
}

static void condition_timeout(void)
{
	pthread_mutexattr_t mutex_attributes;
	pthread_condattr_t condition_attributes;
	pthread_mutex_t mutex;
	pthread_cond_t condition;
	PTHREAD(pthread_mutexattr_init(&mutex_attributes));
	PTHREAD(pthread_mutexattr_settype(&mutex_attributes, PTHREAD_MUTEX_ERRORCHECK));
	PTHREAD(pthread_mutex_init(&mutex, &mutex_attributes));
	PTHREAD(pthread_mutexattr_destroy(&mutex_attributes));
	PTHREAD(pthread_condattr_init(&condition_attributes));
	PTHREAD(pthread_condattr_setclock(&condition_attributes, CLOCK_MONOTONIC));
	PTHREAD(pthread_cond_init(&condition, &condition_attributes));
	PTHREAD(pthread_condattr_destroy(&condition_attributes));

	PTHREAD(pthread_mutex_lock(&mutex));
	step(1, "wait with a monotonic deadline and no signaler");
	const struct timespec limit = deadline(CLOCK_MONOTONIC, TIMEOUT_MILLIS);
	int result;
	do {
		result = pthread_cond_timedwait(&condition, &mutex, &limit);
	} while (result == 0);
	if (result != ETIMEDOUT)
		fail(__LINE__, "pthread_cond_timedwait expected ETIMEDOUT", result);
	CHECK(reached(now(CLOCK_MONOTONIC), limit));
	PTHREAD(pthread_mutex_unlock(&mutex));
	PTHREAD(pthread_cond_destroy(&condition));
	PTHREAD(pthread_mutex_destroy(&mutex));
	step(2, "deadline elapsed and the waiter had reacquired its mutex");
}

struct signal_state {
	sigset_t set;
	atomic_int ready;
};

static void on_signal(int signo)
{
	caught_signal = signo;
}

static void *signal_worker(void *opaque)
{
	struct signal_state *state = opaque;
	CHECK(caught_signal == 0);
	PTHREAD(pthread_sigmask(SIG_UNBLOCK, &state->set, NULL));
	atomic_store_explicit(&state->ready, 1, memory_order_release);
	const struct timespec limit = deadline(CLOCK_MONOTONIC, HANDSHAKE_MILLIS);
	while (caught_signal == 0) {
		if (reached(now(CLOCK_MONOTONIC), limit))
			fail(__LINE__, "targeted SIGUSR1 was not delivered to child", ETIMEDOUT);
		SYSTEM(sched_yield());
	}
	CHECK(caught_signal == SIGUSR1);
	return state;
}

static void thread_signal(void)
{
	struct signal_state state = {0};
	struct sigaction action = { .sa_handler = on_signal };
	SYSTEM(sigemptyset(&state.set));
	SYSTEM(sigaddset(&state.set, SIGUSR1));
	SYSTEM(sigemptyset(&action.sa_mask));
	SYSTEM(sigaction(SIGUSR1, &action, NULL));
	PTHREAD(pthread_sigmask(SIG_BLOCK, &state.set, NULL));
	pthread_t thread = create(signal_worker, &state);
	wait_value(&state.ready, 1, "child unblocked SIGUSR1");
	step(1, "send SIGUSR1 to the child with the leader blocked");
	PTHREAD(pthread_kill(thread, SIGUSR1));
	join(thread, &state);
	CHECK(caught_signal == 0);
	step(2, "child ran the handler and the leader did not");
}

struct exit_state {
	pthread_key_t key;
	int leader_value;
	int exit_token;
	int order;
};

static void cleanup(void *opaque)
{
	struct exit_state *state = opaque;
	CHECK(state->order == 0);
	state->order = 1;
}

static void destructor(void *opaque)
{
	struct exit_state *state = opaque;
	CHECK(state->order == 1);
	state->order = 2;
}

static void *exit_worker(void *opaque)
{
	struct exit_state *state = opaque;
	CHECK(pthread_getspecific(state->key) == NULL);
	PTHREAD(pthread_setspecific(state->key, state));
	pthread_cleanup_push(cleanup, state);
	pthread_exit(&state->exit_token);
	pthread_cleanup_pop(0);
	return NULL;
}

static void thread_exit(void)
{
	struct exit_state state = {0};
	PTHREAD(pthread_key_create(&state.key, destructor));
	PTHREAD(pthread_setspecific(state.key, &state.leader_value));
	step(1, "child calls pthread_exit with cleanup and key destructor installed");
	join(create(exit_worker, &state), &state.exit_token);
	CHECK(state.order == 2);
	CHECK(pthread_getspecific(state.key) == &state.leader_value);
	PTHREAD(pthread_key_delete(state.key));
	step(2, "join received the result after cleanup and destructor ran in order");
}

struct join_state {
	atomic_int ready;
	atomic_int leave;
};

static void *join_worker(void *opaque)
{
	struct join_state *state = opaque;
	atomic_store_explicit(&state->ready, 1, memory_order_release);
	wait_value(&state->leave, 1, "release child after timed join");
	return state;
}

static void join_wake(void)
{
	struct join_state state = {0};
	pthread_t thread = create(join_worker, &state);
	wait_value(&state.ready, 1, "join child ready");
	CHECK(pthread_tryjoin_np(thread, NULL) == EBUSY);
	step(1, "nonblocking join saw a live child");
	const struct timespec limit = deadline(CLOCK_REALTIME, TIMEOUT_MILLIS);
	int result = pthread_timedjoin_np(thread, NULL, &limit);
	if (result != ETIMEDOUT)
		fail(__LINE__, "pthread_timedjoin_np expected ETIMEDOUT", result);
	step(2, "timed join expired while the child was held");
	atomic_store_explicit(&state.leave, 1, memory_order_release);
	join(thread, &state);
	step(3, "ordinary join completed after releasing the child");
}

struct repeat_batch {
	atomic_int ready;
	atomic_int leave;
	pid_t tids[REPEAT_WORKERS];
};

struct repeat_member {
	struct repeat_batch *batch;
	unsigned slot;
	unsigned value;
};

static void *repeat_worker(void *opaque)
{
	struct repeat_member *member = opaque;
	struct repeat_batch *batch = member->batch;
	pid_t tid = gettid();
	CHECK(tid > 0 && tid != getpid());
	CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
	tls_initial = tls_zero = member->value;
	batch->tids[member->slot] = tid;
	// The release/acquire chain publishes all four TIDs to the leader.
	atomic_fetch_add_explicit(&batch->ready, 1, memory_order_acq_rel);
	wait_value(&batch->leave, 1, "release overlapped repeat workers");
	CHECK(tls_initial == member->value && tls_zero == member->value);
	return member;
}

static void repeat(void)
{
	_Static_assert(REPETITIONS % REPEAT_WORKERS == 0, "repeat batches must be full");
	step(1, "start 128 creates and joins in batches of four");
	for (unsigned start = 0; start < REPETITIONS; start += REPEAT_WORKERS) {
		struct repeat_batch batch = {0};
		struct repeat_member members[REPEAT_WORKERS];
		pthread_t workers[REPEAT_WORKERS];
		for (unsigned slot = 0; slot < REPEAT_WORKERS; slot++) {
			members[slot] = (struct repeat_member){ &batch, slot, start + slot + 1 };
			workers[slot] = create(repeat_worker, &members[slot]);
		}
		wait_value(&batch.ready, REPEAT_WORKERS, "four live workers with fresh TLS");
		for (unsigned slot = 0; slot < REPEAT_WORKERS; slot++)
			for (unsigned other = 0; other < slot; other++)
				CHECK(batch.tids[slot] != batch.tids[other]);
		atomic_store_explicit(&batch.leave, 1, memory_order_release);
		for (unsigned slot = 0; slot < REPEAT_WORKERS; slot++)
			join(workers[slot], &members[slot]);
	}
	CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
	step(2, "all 128 workers joined after overlap with distinct TIDs and fresh TLS");
}

static void *exec_worker(void *opaque)
{
	const pid_t leader = *(const pid_t *)opaque;
	CHECK(getpid() == leader && gettid() != leader);
	tls_initial = 0x41;
	tls_zero = 0x42;
	char pid[32];
	const int length = snprintf(pid, sizeof(pid), "%ld", (long)leader);
	CHECK(length > 0 && (size_t)length < sizeof(pid));
	char *const args[] = { "keruba-pthread", "--exec-child", pid, NULL };
	step(2, "nonleader calls execve for this image");
	execv("/proc/self/exe", args);
	fail(__LINE__, "execv /proc/self/exe", errno);
}

static void worker_exec(void)
{
	pid_t leader = getpid();
	step(1, "create worker while retaining the old leader");
	pthread_t thread = create(exec_worker, &leader);
	PTHREAD(pthread_join(thread, NULL));
	fail(__LINE__, "old leader returned from join after worker exec", 0);
}

static void wait_for_exit(pid_t child, int expected)
{
	int status;
	pid_t waited;
	do {
		waited = waitpid(child, &status, 0);
	} while (waited == -1 && errno == EINTR);
	if (waited == -1)
		fail(__LINE__, "waitpid for child process", errno);
	CHECK(waited == child);
	if (!WIFEXITED(status) || WEXITSTATUS(status) != expected)
		fail(__LINE__, "child did not exit with the expected status", status);
}

static void read_exact(int fd, void *buffer, size_t length)
{
	unsigned char *next = buffer;
	while (length > 0) {
		ssize_t got = read(fd, next, length);
		if (got < 0) {
			if (errno == EINTR)
				continue;
			fail(__LINE__, "read child report", errno);
		}
		CHECK(got > 0);
		next += got;
		length -= (size_t)got;
	}
}

static void *group_exiter(void *opaque)
{
	const atomic_int *leader = opaque;
	CHECK(gettid() != getpid());
	wait_value(leader, 1, "leader ready to remain live in join");
	step(2, "nonleader calls exit_group while the leader is live");
	syscall(SYS_exit_group, EXIT_GROUP_STATUS);
	fail(__LINE__, "exit_group unexpectedly returned", errno);
}

static void worker_exit_group(void)
{
	step(1, "fork a process to isolate the group exit");
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		atomic_int leader = 0;
		pthread_t worker = create(group_exiter, &leader);
		atomic_store_explicit(&leader, 1, memory_order_release);
		PTHREAD(pthread_join(worker, NULL));
		fail(__LINE__, "leader survived worker exit_group", 0);
	}
	wait_for_exit(child, EXIT_GROUP_STATUS);
	step(3, "parent reaped the whole child process with status 61");
}

struct leader_exit_state {
	pthread_t leader;
	pid_t pid;
	int report;
	int exit_token;
};

// The surviving thread must not use the exiting leader's stack.
static struct leader_exit_state leader_exit_data;

static void *leader_survivor(void *opaque)
{
	struct leader_exit_state *state = opaque;
	join(state->leader, &state->exit_token);
	CHECK(getpid() == state->pid && gettid() != state->pid);
	step(3, "worker joined the retired leader and kept its process identity");
	CHECK(write(state->report, "X", 1) == 1);
	SYSTEM(close(state->report));
	return NULL;
}

static void leader_exit(void)
{
	int report[2];
	SYSTEM(pipe(report));
	step(1, "fork a process to isolate the initial thread");
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		SYSTEM(close(report[0]));
		leader_exit_data = (struct leader_exit_state){
			.leader = pthread_self(),
			.pid = getpid(),
			.report = report[1],
		};
		create(leader_survivor, &leader_exit_data);
		step(2, "leader calls pthread_exit with a surviving worker");
		pthread_exit(&leader_exit_data.exit_token);
	}
	SYSTEM(close(report[1]));
	char marker;
	read_exact(report[0], &marker, sizeof(marker));
	CHECK(marker == 'X');
	SYSTEM(close(report[0]));
	wait_for_exit(child, 0);
	step(4, "parent received the surviving worker report and reaped status zero");
}

struct fork_identity {
	pid_t pid;
	pid_t tid;
	pid_t parent;
};

struct worker_fork_state {
	pid_t parent;
	pid_t worker;
	pid_t child;
	int report;
	atomic_int ready;
	atomic_int reaped;
};

static void *fork_worker(void *opaque)
{
	struct worker_fork_state *state = opaque;
	state->worker = gettid();
	CHECK(getpid() == state->parent && state->worker != state->parent);
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		// Only report identity and use _exit in the child of the
		// multithreaded process. No stdio or pthread locks are needed.
		struct fork_identity identity = {
			.pid = getpid(),
			.tid = (pid_t)syscall(SYS_gettid),
			.parent = getppid(),
		};
		ssize_t written;
		do {
			written = write(state->report, &identity, sizeof(identity));
		} while (written == -1 && errno == EINTR);
		_exit(written == sizeof(identity) ? FORK_WORKER_STATUS : 1);
	}
	state->child = child;
	SYSTEM(close(state->report));
	atomic_store_explicit(&state->ready, 1, memory_order_release);
	wait_value(&state->reaped, 1, "leader reaped the worker's child");
	return state;
}

static void worker_fork(void)
{
	int report[2];
	SYSTEM(pipe(report));
	struct worker_fork_state state = { .parent = getpid(), .report = report[1] };
	step(1, "nonleader forks while the leader remains live");
	pthread_t worker = create(fork_worker, &state);
	wait_value(&state.ready, 1, "live worker published its child PID");
	struct fork_identity identity;
	read_exact(report[0], &identity, sizeof(identity));
	SYSTEM(close(report[0]));
	CHECK(identity.pid == state.child && identity.tid == identity.pid);
	CHECK(identity.pid > 0 && identity.pid != state.parent && identity.pid != state.worker);
	CHECK(identity.parent == state.parent);
	step(2, "forked child reports its own leader TID and its parent process PID");
	wait_for_exit(state.child, FORK_WORKER_STATUS);
	atomic_store_explicit(&state.reaped, 1, memory_order_release);
	join(worker, &state);
	step(3, "leader reaped the live worker's child with status 62 and joined the worker");
}

static void pass(const char *name)
{
	printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, name);
}

static int after_exec(const char *old_leader)
{
	case_id = 10;
	char *end;
	const long leader = strtol(old_leader, &end, 10);
	CHECK(end != old_leader && *end == '\0' && leader > 0 && leader <= INT_MAX);
	CHECK(getpid() == leader && gettid() == leader);
	CHECK(tls_initial == TLS_INITIAL && tls_zero == 0);
	step(3, "replacement image has the original process PID and fresh TLS");
	pass("worker-exec");
	return 0;
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} tests[] = {
	{ "identity-tls", identity_tls },
	{ "shared-fd", shared_fd },
	{ "mutex", mutex_case },
	{ "condition-wake", condition_wake },
	{ "condition-timeout", condition_timeout },
	{ "thread-signal", thread_signal },
	{ "thread-exit", thread_exit },
	{ "join-wake", join_wake },
	{ "repeat", repeat },
	{ "worker-exec", worker_exec },
	{ "worker-exit-group", worker_exit_group },
	{ "leader-exit", leader_exit },
	{ "worker-fork", worker_fork },
};

int main(int argc, char **argv)
{
	setvbuf(stdout, NULL, _IONBF, 0);
	if (argc == 3 && strcmp(argv[1], "--exec-child") == 0)
		return after_exec(argv[2]);
	const unsigned count = sizeof(tests) / sizeof(tests[0]);
	if (argc == 2 && strcmp(argv[1], "--list") == 0) {
		for (unsigned i = 0; i < count; i++)
			printf("%02u %s\n", i + 1, tests[i].name);
		return 0;
	}
	if (argc == 2 && strlen(argv[1]) == 2 &&
	    argv[1][0] >= '0' && argv[1][0] <= '9' &&
	    argv[1][1] >= '0' && argv[1][1] <= '9') {
		case_id = (unsigned)(argv[1][0] - '0') * 10 + (unsigned)(argv[1][1] - '0');
		if (case_id > 0 && case_id <= count) {
			const struct testcase *test = &tests[case_id - 1];
			printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, test->name);
			test->run();
			pass(test->name);
			return 0;
		}
	}
	fprintf(stderr, "Usage: %s --list | 01..%02u\n", argv[0], count);
	return 2;
}
