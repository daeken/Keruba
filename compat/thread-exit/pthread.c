// SPDX-License-Identifier: MIT
// One case per native glibc process. Results use the Ubuntu Base serial protocol.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { STACK_BYTES = 128 * 1024, LIMIT_MS = 6000, BLOCKED_MS = 60 };
enum { OWNER_EXIT_STATUS = 61, OWNER_EXEC_STATUS = 62 };
static unsigned case_id;
static const char *program;

static _Noreturn void fail(unsigned line, const char *operation, int error)
{
	dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u error=%d %s\n",
		case_id, line, error, operation);
	_Exit(1);
}

#define CHECK(condition) do { \
	if (!(condition)) fail(__LINE__, #condition, 0); \
} while (0)
#define EXPECT(operation, expected) do { \
	int value_ = (operation); \
	if (value_ != (expected)) fail(__LINE__, #operation, value_); \
} while (0)
#define SYSTEM(operation) do { \
	if ((operation) == -1) fail(__LINE__, #operation, errno); \
} while (0)

static void step(unsigned number, const char *message)
{
	printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message);
}

static struct timespec deadline(clockid_t clock, long milliseconds)
{
	struct timespec at;
	SYSTEM(clock_gettime(clock, &at));
	at.tv_sec += milliseconds / 1000;
	at.tv_nsec += milliseconds % 1000 * 1000000;
	if (at.tv_nsec >= 1000000000L) {
		++at.tv_sec;
		at.tv_nsec -= 1000000000L;
	}
	return at;
}

static int expired(struct timespec at)
{
	struct timespec now = deadline(CLOCK_MONOTONIC, 0);
	return now.tv_sec > at.tv_sec || (now.tv_sec == at.tv_sec && now.tv_nsec >= at.tv_nsec);
}

static void wait_flag(const atomic_int *flag)
{
	const struct timespec until = deadline(CLOCK_MONOTONIC, LIMIT_MS);
	while (!atomic_load_explicit(flag, memory_order_acquire)) {
		if (expired(until))
			fail(__LINE__, "thread handshake", ETIMEDOUT);
		SYSTEM(sched_yield());
	}
}

static void publish(atomic_int *flag)
{
	atomic_store_explicit(flag, 1, memory_order_release);
}

static pthread_t start(void *(*routine)(void *), void *data)
{
	pthread_attr_t attr;
	pthread_t child;
	EXPECT(pthread_attr_init(&attr), 0);
	EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
	EXPECT(pthread_create(&child, &attr, routine, data), 0);
	EXPECT(pthread_attr_destroy(&attr), 0);
	return child;
}

static void join(pthread_t thread, void *expected)
{
	void *result = NULL;
	const struct timespec until = deadline(CLOCK_REALTIME, LIMIT_MS);
	EXPECT(pthread_timedjoin_np(thread, &result, &until), 0);
	CHECK(result == expected);
}

static void remains_live(pthread_t thread)
{
	const struct timespec until = deadline(CLOCK_REALTIME, BLOCKED_MS);
	EXPECT(pthread_timedjoin_np(thread, NULL, &until), ETIMEDOUT);
}

static int lock(pthread_mutex_t *mutex)
{
	const struct timespec until = deadline(CLOCK_REALTIME, LIMIT_MS);
	return pthread_mutex_timedlock(mutex, &until);
}

static void mutex_init(pthread_mutex_t *mutex, int robust, int sharing)
{
	pthread_mutexattr_t attr;
	EXPECT(pthread_mutexattr_init(&attr), 0);
	EXPECT(pthread_mutexattr_settype(&attr, PTHREAD_MUTEX_ERRORCHECK), 0);
	EXPECT(pthread_mutexattr_setrobust(&attr, robust), 0);
	EXPECT(pthread_mutexattr_setpshared(&attr, sharing), 0);
	EXPECT(pthread_mutex_init(mutex, &attr), 0);
	EXPECT(pthread_mutexattr_destroy(&attr), 0);
}

static void deferred_cancel(void)
{
	EXPECT(pthread_setcancelstate(PTHREAD_CANCEL_ENABLE, NULL), 0);
	EXPECT(pthread_setcanceltype(PTHREAD_CANCEL_DEFERRED, NULL), 0);
}

struct read_case {
	int fd;
	atomic_int ready;
	unsigned cleaned;
};

static void read_cleanup(void *opaque)
{
	struct read_case *state = opaque;
	++state->cleaned;
}

static void *cancel_reader(void *opaque)
{
	struct read_case *state = opaque;
	char byte;
	deferred_cancel();
	pthread_cleanup_push(read_cleanup, state);
	publish(&state->ready);
	if (read(state->fd, &byte, 1) < 0)
		fail(__LINE__, "pipe read returned instead of cancellation", errno);
	pthread_cleanup_pop(0);
	fail(__LINE__, "pipe read returned instead of cancellation", 0);
}

static void cancel_read(void)
{
	int descriptors[2];
	SYSTEM(pipe(descriptors));
	struct read_case state = { .fd = descriptors[0] };
	pthread_t child = start(cancel_reader, &state);
	wait_flag(&state.ready);
	remains_live(child);
	step(1, "reader remains live while the empty pipe stays open");
	EXPECT(pthread_cancel(child), 0);
	join(child, PTHREAD_CANCELED);
	CHECK(state.cleaned == 1);
	SYSTEM(close(descriptors[0]));
	SYSTEM(close(descriptors[1]));
	step(2, "deferred read cancellation ran cleanup once and joined as canceled");
}

struct cond_case {
	pthread_mutex_t mutex;
	pthread_cond_t condition;
	atomic_int ready;
	unsigned cleaned;
};

static void cond_cleanup(void *opaque)
{
	struct cond_case *state = opaque;
	// An error-checking mutex rejects unlock unless the canceled thread owns it.
	EXPECT(pthread_mutex_unlock(&state->mutex), 0);
	++state->cleaned;
}

static void *cancel_waiter(void *opaque)
{
	struct cond_case *state = opaque;
	deferred_cancel();
	EXPECT(lock(&state->mutex), 0);
	pthread_cleanup_push(cond_cleanup, state);
	publish(&state->ready);
	for (;;)
		EXPECT(pthread_cond_wait(&state->condition, &state->mutex), 0);
	pthread_cleanup_pop(0);
	return NULL;
}

static void cancel_condition(void)
{
	struct cond_case state = { 0 };
	mutex_init(&state.mutex, PTHREAD_MUTEX_STALLED, PTHREAD_PROCESS_PRIVATE);
	EXPECT(pthread_cond_init(&state.condition, NULL), 0);
	pthread_t child = start(cancel_waiter, &state);
	wait_flag(&state.ready);
	// Acquiring the mutex proves the waiter reached the condition wait.
	EXPECT(lock(&state.mutex), 0);
	step(1, "condition wait released the mutex to the canceling thread");
	EXPECT(pthread_cancel(child), 0);
	EXPECT(pthread_mutex_unlock(&state.mutex), 0);
	join(child, PTHREAD_CANCELED);
	CHECK(state.cleaned == 1);
	EXPECT(lock(&state.mutex), 0);
	EXPECT(pthread_mutex_unlock(&state.mutex), 0);
	EXPECT(pthread_cond_destroy(&state.condition), 0);
	EXPECT(pthread_mutex_destroy(&state.mutex), 0);
	step(2, "condition cancellation reacquired the mutex before its cleanup and join");
}

struct owned {
	pthread_mutex_t mutex;
	unsigned value;
};

static void recover(struct owned *owned)
{
	EXPECT(lock(&owned->mutex), EOWNERDEAD);
	CHECK(owned->value == 17);
	owned->value = 23;
	EXPECT(pthread_mutex_consistent(&owned->mutex), 0);
	EXPECT(pthread_mutex_unlock(&owned->mutex), 0);
	EXPECT(lock(&owned->mutex), 0);
	CHECK(owned->value == 23);
	EXPECT(pthread_mutex_unlock(&owned->mutex), 0);
}

static void *own_and_return(void *opaque)
{
	struct owned *owned = opaque;
	EXPECT(lock(&owned->mutex), 0);
	owned->value = 17;
	return opaque;
}

static void robust_recover(void)
{
	struct owned state = { 0 };
	mutex_init(&state.mutex, PTHREAD_MUTEX_ROBUST, PTHREAD_PROCESS_PRIVATE);
	join(start(own_and_return, &state), &state);
	step(1, "worker returned while owning a robust mutex");
	recover(&state);
	EXPECT(pthread_mutex_destroy(&state.mutex), 0);
	step(2, "peer received EOWNERDEAD and recovered and reused the mutex");
}

static void robust_unrecovered(void)
{
	struct owned state = { 0 };
	mutex_init(&state.mutex, PTHREAD_MUTEX_ROBUST, PTHREAD_PROCESS_PRIVATE);
	join(start(own_and_return, &state), &state);
	EXPECT(lock(&state.mutex), EOWNERDEAD);
	EXPECT(pthread_mutex_unlock(&state.mutex), 0);
	step(1, "peer unlocked an inconsistent robust mutex without recovery");
	EXPECT(lock(&state.mutex), ENOTRECOVERABLE);
	EXPECT(pthread_mutex_trylock(&state.mutex), ENOTRECOVERABLE);
	EXPECT(pthread_mutex_destroy(&state.mutex), 0);
	step(2, "timed lock and trylock both returned ENOTRECOVERABLE");
}

struct owned_set {
	struct owned robust[3];
	pthread_mutex_t ordinary;
};

static void *own_multiple(void *opaque)
{
	struct owned_set *set = opaque;
	for (size_t i = 0; i < sizeof(set->robust) / sizeof(set->robust[0]); ++i) {
		EXPECT(lock(&set->robust[i].mutex), 0);
		set->robust[i].value = 17;
	}
	EXPECT(lock(&set->ordinary), 0);
	pthread_exit(set);
}

static void robust_multiple(void)
{
	struct owned_set set = { 0 };
	for (size_t i = 0; i < sizeof(set.robust) / sizeof(set.robust[0]); ++i)
		mutex_init(&set.robust[i].mutex, PTHREAD_MUTEX_ROBUST, PTHREAD_PROCESS_PRIVATE);
	mutex_init(&set.ordinary, PTHREAD_MUTEX_STALLED, PTHREAD_PROCESS_PRIVATE);
	join(start(own_multiple, &set), &set);
	step(1, "pthread_exit left three robust mutexes and one ordinary mutex owned");
	for (size_t i = 0; i < sizeof(set.robust) / sizeof(set.robust[0]); ++i) {
		recover(&set.robust[i]);
		EXPECT(pthread_mutex_destroy(&set.robust[i].mutex), 0);
	}
	// Leave the stalled mutex alone after checking it, until this case exits.
	EXPECT(pthread_mutex_trylock(&set.ordinary), EBUSY);
	step(2, "all robust mutexes recovered and the ordinary mutex stayed busy");
}

struct blocked_case {
	struct owned owned;
	atomic_int owns;
	atomic_int waiting;
	atomic_int leave;
};

static void *held_owner(void *opaque)
{
	struct blocked_case *state = opaque;
	EXPECT(lock(&state->owned.mutex), 0);
	state->owned.value = 17;
	publish(&state->owns);
	wait_flag(&state->leave);
	pthread_exit(state);
}

static void *blocked_peer(void *opaque)
{
	struct blocked_case *state = opaque;
	EXPECT(pthread_mutex_trylock(&state->owned.mutex), EBUSY);
	publish(&state->waiting);
	recover(&state->owned);
	return state;
}

static void robust_blocked(void)
{
	struct blocked_case state = { 0 };
	mutex_init(&state.owned.mutex, PTHREAD_MUTEX_ROBUST, PTHREAD_PROCESS_PRIVATE);
	pthread_t owner = start(held_owner, &state);
	wait_flag(&state.owns);
	pthread_t peer = start(blocked_peer, &state);
	wait_flag(&state.waiting);
	remains_live(peer);
	step(1, "contending peer remained live while the robust owner held the mutex");
	publish(&state.leave);
	join(owner, &state);
	join(peer, &state);
	EXPECT(pthread_mutex_destroy(&state.owned.mutex), 0);
	step(2, "owner exit released the timed waiter with EOWNERDEAD and it recovered");
}

struct list_case {
	struct robust_list_head *head;
	pid_t tid;
	atomic_int ready;
	atomic_int leave;
};

static struct robust_list_head *robust_head(pid_t tid)
{
	struct robust_list_head *head = NULL;
	size_t len = 0;
	SYSTEM(syscall(SYS_get_robust_list, tid, &head, &len));
	CHECK(head && len == sizeof(*head));
	return head;
}

static void *list_worker(void *opaque)
{
	struct list_case *state = opaque;
	state->tid = gettid();
	state->head = robust_head(0);
	publish(&state->ready);
	wait_flag(&state->leave);
	return state;
}

static void robust_list(void)
{
	struct robust_list_head *own = robust_head(0);
	CHECK(own == robust_head(gettid()));
	struct list_case state = { 0 };
	pthread_t worker = start(list_worker, &state);
	wait_flag(&state.ready);
	CHECK(state.tid != gettid() && state.head != own);
	CHECK(robust_head(state.tid) == state.head);
	step(1, "self and live worker queries matched their distinct registered heads and lengths");
	publish(&state.leave);
	join(worker, &state);
}

static struct owned *shared_mutex(void)
{
	struct owned *state = mmap(NULL, sizeof(*state), PROT_READ | PROT_WRITE,
				   MAP_SHARED | MAP_ANONYMOUS, -1, 0);
	if (state == MAP_FAILED)
		fail(__LINE__, "mmap a process-shared robust mutex", errno);
	mutex_init(&state->mutex, PTHREAD_MUTEX_ROBUST, PTHREAD_PROCESS_SHARED);
	return state;
}

static void unmap_mutex(struct owned *state)
{
	EXPECT(pthread_mutex_destroy(&state->mutex), 0);
	SYSTEM(munmap(state, sizeof(*state)));
}

static void reap(pid_t child, int expected)
{
	const struct timespec until = deadline(CLOCK_MONOTONIC, LIMIT_MS);
	for (;;) {
		int status;
		pid_t got = waitpid(child, &status, WNOHANG);
		SYSTEM(got);
		if (got == child) {
			if (!WIFEXITED(status) || WEXITSTATUS(status) != expected)
				fail(__LINE__, "unexpected child exit status", status);
			return;
		}
		if (expired(until))
			fail(__LINE__, "wait for child", ETIMEDOUT);
		SYSTEM(sched_yield());
	}
}

static void robust_owner_exit(void)
{
	struct owned *state = shared_mutex();
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		EXPECT(lock(&state->mutex), 0);
		state->value = 17;
		_Exit(OWNER_EXIT_STATUS);
	}
	reap(child, OWNER_EXIT_STATUS);
	recover(state);
	unmap_mutex(state);
	step(1, "parent reaped status 61 and recovered the process-shared mutex");
}

static void read_byte(int fd, char expected)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	int rc = poll(&ready, 1, LIMIT_MS);
	if (rc != 1 || !(ready.revents & POLLIN))
		fail(__LINE__, "poll for exec handshake", rc < 0 ? errno : ETIMEDOUT);
	char byte;
	CHECK(read(fd, &byte, 1) == 1 && byte == expected);
}

static int descriptor(const char *text)
{
	char *end;
	long value = strtol(text, &end, 10);
	CHECK(text != end && *end == '\0' && value >= 0 && value <= 0x7fffffffL);
	return (int)value;
}

static void robust_owner_exec(void)
{
	struct owned *state = shared_mutex();
	int report[2], leave[2];
	SYSTEM(pipe(report));
	SYSTEM(pipe(leave));
	char send[16], receive[16];
	CHECK(snprintf(send, sizeof(send), "%d", report[1]) < (int)sizeof(send));
	CHECK(snprintf(receive, sizeof(receive), "%d", leave[0]) < (int)sizeof(receive));
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		SYSTEM(close(report[0]));
		SYSTEM(close(leave[1]));
		EXPECT(lock(&state->mutex), 0);
		state->value = 17;
		char *const args[] = { (char *)program, "--after-owner-exec", send, receive, NULL };
		execvp(program, args);
		fail(__LINE__, "exec while owning a process-shared robust mutex", errno);
	}
	SYSTEM(close(report[1]));
	SYSTEM(close(leave[0]));
	read_byte(report[0], 'E');
	int status;
	CHECK(waitpid(child, &status, WNOHANG) == 0);
	recover(state);
	CHECK(waitpid(child, &status, WNOHANG) == 0);
	step(1, "parent recovered the process-shared mutex while the replacement process was alive");
	CHECK(write(leave[1], "X", 1) == 1);
	SYSTEM(close(report[0]));
	SYSTEM(close(leave[1]));
	reap(child, OWNER_EXEC_STATUS);
	unmap_mutex(state);
	step(2, "parent released the replacement process and reaped status 62");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "cancel-read", cancel_read },
	{ "cancel-condition", cancel_condition },
	{ "robust-recover", robust_recover },
	{ "robust-unrecovered", robust_unrecovered },
	{ "robust-multiple", robust_multiple },
	{ "robust-blocked-waiter", robust_blocked },
	{ "robust-list", robust_list },
	{ "robust-owner-exit", robust_owner_exit },
	{ "robust-owner-exec", robust_owner_exec },
};

int main(int argc, char **argv)
{
	setvbuf(stdout, NULL, _IONBF, 0);
	program = argv[0];
	if (argc == 4 && strcmp(argv[1], "--after-owner-exec") == 0) {
		case_id = 9;
		CHECK(write(descriptor(argv[2]), "E", 1) == 1);
		read_byte(descriptor(argv[3]), 'X');
		return OWNER_EXEC_STATUS;
	}
	const unsigned count = sizeof(cases) / sizeof(cases[0]);
	if (argc == 2 && strcmp(argv[1], "--list") == 0) {
		for (unsigned i = 0; i < count; ++i)
			printf("%02u %s\n", i + 1, cases[i].name);
		return 0;
	}
	if (argc == 2 && strlen(argv[1]) == 2 && argv[1][0] == '0'
	    && argv[1][1] >= '1' && argv[1][1] <= '9') {
		case_id = (unsigned)(argv[1][1] - '0');
		const struct testcase *test = &cases[case_id - 1];
		printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, test->name);
		test->run();
		printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, test->name);
		return 0;
	}
	fprintf(stderr, "Usage: %s --list | 01..%02u\n", argv[0], count);
	return 2;
}
