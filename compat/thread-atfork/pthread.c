// SPDX-License-Identifier: MIT
// Run one glibc fork and pthread_atfork case per Ubuntu Base process.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <pthread.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <unistd.h>

enum {
	WAIT_SECONDS = 20,
	ORDER_STATUS = 81, MUTEX_STATUS, SNAPSHOT_STATUS, EXEC_STATUS, SIGNAL_STATUS,
};

static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *operation, long value, int error)
{
	dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u value=%ld errno=%d %s\n",
		case_id, line, value, error, operation);
	_Exit(1);
}

#define EXPECT(operation, expected) do { \
	long value_ = (operation); \
	if (value_ != (long)(expected)) fail(__LINE__, #operation, value_, errno); \
} while (0)
#define SYSTEM(operation) do { \
	if ((operation) == -1) fail(__LINE__, #operation, -1, errno); \
} while (0)
#define CHECK(condition) EXPECT(!!(condition), 1)

static void step(unsigned number, const char *message)
{
	printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message);
}

static void reap(pid_t child, int expected)
{
	CHECK(child > 0);
	int status;
	EXPECT(waitpid(child, &status, 0), child);
	CHECK(WIFEXITED(status));
	EXPECT(WEXITSTATUS(status), expected);
}

static void send_byte(int fd, char byte)
{
	EXPECT(write(fd, &byte, 1), 1);
}

static void receive_exact(int fd, char *buffer, size_t length)
{
	while (length != 0) {
		ssize_t count = read(fd, buffer, length);
		SYSTEM(count);
		CHECK(count > 0);
		buffer += count;
		length -= (size_t)count;
	}
}

static void receive_byte(int fd, char expected)
{
	char byte;
	receive_exact(fd, &byte, 1);
	EXPECT(byte, expected);
}

static void close_pipe(const int fds[2])
{
	SYSTEM(close(fds[0]));
	SYSTEM(close(fds[1]));
}

struct peer {
	int ready[2];
	int control[2];
	pthread_t thread;
};

static void *park_peer(void *opaque)
{
	const struct peer *peer = opaque;
	send_byte(peer->ready[1], 'R');
	receive_byte(peer->control[0], 'S');
	return NULL;
}

static void start_peer(struct peer *peer, void *(*run)(void *))
{
	SYSTEM(pipe(peer->ready));
	SYSTEM(pipe(peer->control));
	EXPECT(pthread_create(&peer->thread, NULL, run, peer), 0);
	receive_byte(peer->ready[0], 'R');
}

static void stop_peer(const struct peer *peer)
{
	send_byte(peer->control[1], 'S');
	EXPECT(pthread_join(peer->thread, NULL), 0);
	close_pipe(peer->ready);
	close_pipe(peer->control);
}

// Only the forking thread and its child touch the trace.
static char order[4];
static size_t order_length;

static void append_order(char byte)
{
	if (order_length >= sizeof(order))
		_Exit(1);
	order[order_length++] = byte;
}

static void prepare_first(void) { append_order('a'); }
static void prepare_second(void) { append_order('b'); }
static void parent_first(void) { append_order('P'); }
static void parent_second(void) { append_order('Q'); }
static void child_first(void) { append_order('X'); }
static void child_second(void) { append_order('Y'); }

static void handler_order(void)
{
	int report[2];
	SYSTEM(pipe(report));
	struct peer peer;
	start_peer(&peer, park_peer);
	EXPECT(pthread_atfork(prepare_first, parent_first, child_first), 0);
	EXPECT(pthread_atfork(prepare_second, parent_second, child_second), 0);

	pid_t child = fork();
	if (child == 0) {
		if (order_length != sizeof(order) ||
		    write(report[1], order, sizeof(order)) != (ssize_t)sizeof(order))
			_Exit(1);
		_Exit(ORDER_STATUS);
	}

	SYSTEM(child);
	SYSTEM(close(report[1]));
	char child_order[sizeof(order)];
	receive_exact(report[0], child_order, sizeof(child_order));
	reap(child, ORDER_STATUS);
	EXPECT(order_length, sizeof(order));
	CHECK(memcmp(order, "baPQ", sizeof(order)) == 0);
	CHECK(memcmp(child_order, "baXY", sizeof(child_order)) == 0);
	SYSTEM(close(report[0]));
	stop_peer(&peer);
	step(1, "prepare ran in reverse registration order and parent and child handlers ran in registration order");
}

static struct peer mutex_peer;
static pthread_mutex_t guarded = PTHREAD_MUTEX_INITIALIZER;
static int protected_value;
static int prepare_locked;
static int child_saw_value;

static void *hold_mutex(void *opaque)
{
	const struct peer *peer = opaque;
	EXPECT(pthread_mutex_lock(&guarded), 0);
	send_byte(peer->ready[1], 'R');
	receive_byte(peer->control[0], 'U');
	protected_value = 47;
	EXPECT(pthread_mutex_unlock(&guarded), 0);
	receive_byte(peer->control[0], 'S');
	return NULL;
}

static void prepare_mutex(void)
{
	EXPECT(pthread_mutex_trylock(&guarded), EBUSY);
	send_byte(mutex_peer.control[1], 'U');
	EXPECT(pthread_mutex_lock(&guarded), 0);
	prepare_locked = 1;
}

static void parent_mutex(void)
{
	EXPECT(prepare_locked, 1);
	EXPECT(pthread_mutex_unlock(&guarded), 0);
}

static void child_mutex(void)
{
	// Inspect the protected snapshot without touching the inherited mutex.
	child_saw_value = prepare_locked && protected_value == 47;
}

static void prepared_snapshot(void)
{
	start_peer(&mutex_peer, hold_mutex);
	EXPECT(pthread_atfork(prepare_mutex, parent_mutex, child_mutex), 0);
	pid_t child = fork();
	if (child == 0)
		_Exit(child_saw_value ? MUTEX_STATUS : 1);

	SYSTEM(child);
	reap(child, MUTEX_STATUS);
	EXPECT(pthread_mutex_trylock(&guarded), 0);
	EXPECT(protected_value, 47);
	EXPECT(pthread_mutex_unlock(&guarded), 0);
	stop_peer(&mutex_peer);
	EXPECT(pthread_mutex_destroy(&guarded), 0);
	step(1, "prepare acquired the live peer's released mutex and the child handler saw the committed value");
	step(2, "the parent handler released the mutex for reuse");
}

static volatile char private_value;
static void prepare_private(void) { private_value = 'F'; }
static void parent_private(void) { private_value = 'P'; }

static void private_and_file(void)
{
	char path[] = "atfork-XXXXXX";
	int file = mkstemp(path);
	SYSTEM(file);
	SYSTEM(unlink(path));
	EXPECT(write(file, "__", 2), 2);
	int release[2];
	SYSTEM(pipe(release));
	struct peer peer;
	start_peer(&peer, park_peer);
	EXPECT(pthread_atfork(prepare_private, parent_private, NULL), 0);
	pid_t child = fork();
	if (child == 0) {
		char token, data;
		if (close(release[1]) != 0 ||
		    read(release[0], &token, 1) != 1 || token != 'G' ||
		    private_value != 'F' ||
		    pread(file, &data, 1, 0) != 1 || data != 'P')
			_Exit(1);
		private_value = 'C';
		_Exit(pwrite(file, "C", 1, 1) == 1 ? SNAPSHOT_STATUS : 2);
	}

	SYSTEM(child);
	SYSTEM(close(release[0]));
	EXPECT(private_value, 'P');
	EXPECT(pwrite(file, "P", 1, 0), 1);
	send_byte(release[1], 'G');
	reap(child, SNAPSHOT_STATUS);
	EXPECT(private_value, 'P');
	char file_data[2];
	EXPECT(pread(file, file_data, sizeof(file_data), 0), sizeof(file_data));
	CHECK(memcmp(file_data, "PC", sizeof(file_data)) == 0);
	SYSTEM(close(release[1]));
	SYSTEM(close(file));
	stop_peer(&peer);
	step(1, "the child saw the prepare value and its write stayed private from the parent's value");
	step(2, "parent and child both saw writes through the inherited file descriptor");
}

static _Thread_local volatile char caller_value = 'I';
static int exec_report;

static void parent_caller(void)
{
	EXPECT(caller_value, 'W');
	caller_value = 'P';
}

static void child_caller(void)
{
	char byte = caller_value;
	if (write(exec_report, &byte, 1) != 1)
		_Exit(1);
}

static void *fork_exec(void *opaque)
{
	(void)opaque;
	CHECK(gettid() != getpid());
	char fd_text[32];
	int length = snprintf(fd_text, sizeof(fd_text), "%d", exec_report);
	CHECK(length > 0 && (size_t)length < sizeof(fd_text));
	char *const args[] = { "pthread", "--atfork-exec", fd_text, NULL };

	caller_value = 'W';
	pid_t child = fork();
	if (child == 0) {
		execve("/proc/self/exe", args, environ);
		_Exit(127);
	}
	SYSTEM(child);
	EXPECT(caller_value, 'P');
	reap(child, EXEC_STATUS);
	return NULL;
}

static void worker_exec(void)
{
	int report[2];
	SYSTEM(pipe(report));
	exec_report = report[1];
	EXPECT(pthread_atfork(NULL, parent_caller, child_caller), 0);
	caller_value = 'L';
	pthread_t worker;
	EXPECT(pthread_create(&worker, NULL, fork_exec, NULL), 0);
	EXPECT(pthread_join(worker, NULL), 0);
	EXPECT(caller_value, 'L');
	SYSTEM(close(report[1]));
	char result[2];
	receive_exact(report[0], result, sizeof(result));
	CHECK(memcmp(result, "WX", sizeof(result)) == 0);
	SYSTEM(close(report[0]));
	step(1, "atfork callbacks observed the forking worker's TLS with the leader still live");
	step(2, "the child exec used fresh TLS and sent its report through the inherited pipe");
}

static int after_exec(const char *descriptor)
{
	char *end;
	errno = 0;
	long fd = strtol(descriptor, &end, 10);
	if (errno || end == descriptor || *end || fd < 0 || fd > INT_MAX ||
	    caller_value != 'I')
		return 1;
	return write((int)fd, "X", 1) == 1 ? EXEC_STATUS : 2;
}

static sigset_t extra_mask;

static void prepare_mask(void)
{
	EXPECT(pthread_sigmask(SIG_BLOCK, &extra_mask, NULL), 0);
}

static void parent_mask(void)
{
	EXPECT(pthread_sigmask(SIG_UNBLOCK, &extra_mask, NULL), 0);
}

static void fork_signals(void)
{
	sigset_t pending_set, pending, mask;
	SYSTEM(sigemptyset(&pending_set));
	SYSTEM(sigaddset(&pending_set, SIGUSR1));
	SYSTEM(sigaddset(&pending_set, SIGUSR2));
	SYSTEM(sigemptyset(&extra_mask));
	SYSTEM(sigaddset(&extra_mask, SIGTERM));
	EXPECT(pthread_sigmask(SIG_BLOCK, &pending_set, NULL), 0);
	EXPECT(pthread_sigmask(SIG_UNBLOCK, &extra_mask, NULL), 0);
	struct peer peer;
	start_peer(&peer, park_peer);
	EXPECT(pthread_atfork(prepare_mask, parent_mask, NULL), 0);
	EXPECT(pthread_kill(pthread_self(), SIGUSR1), 0);
	SYSTEM(kill(getpid(), SIGUSR2));

	pid_t child = fork();
	if (child == 0) {
		if (sigprocmask(SIG_SETMASK, NULL, &mask) != 0 ||
		    sigismember(&mask, SIGUSR1) != 1 || sigismember(&mask, SIGUSR2) != 1 ||
		    sigismember(&mask, SIGTERM) != 1 || sigpending(&pending) != 0 ||
		    sigismember(&pending, SIGUSR1) != 0 || sigismember(&pending, SIGUSR2) != 0)
			_Exit(1);
		_Exit(SIGNAL_STATUS);
	}

	SYSTEM(child);
	reap(child, SIGNAL_STATUS);
	EXPECT(pthread_sigmask(SIG_SETMASK, NULL, &mask), 0);
	EXPECT(sigismember(&mask, SIGTERM), 0);
	SYSTEM(sigpending(&pending));
	EXPECT(sigismember(&pending, SIGUSR1), 1);
	EXPECT(sigismember(&pending, SIGUSR2), 1);
	stop_peer(&peer);
	step(1, "the child inherited the prepare handler's signal mask with neither pending signal");
	step(2, "the parent restored its mask and retained the thread-directed and process-directed pending signals");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "atfork-order", handler_order },
	{ "atfork-mutex", prepared_snapshot },
	{ "atfork-snapshot", private_and_file },
	{ "atfork-worker-exec", worker_exec },
	{ "atfork-signals", fork_signals },
};

int main(int argc, char **argv)
{
	if (argc == 3 && strcmp(argv[1], "--atfork-exec") == 0)
		return after_exec(argv[2]);

	setvbuf(stdout, NULL, _IONBF, 0);
	const unsigned count = sizeof(cases) / sizeof(cases[0]);
	if (argc == 2 && strcmp(argv[1], "--list") == 0) {
		for (unsigned i = 0; i < count; ++i)
			printf("%02u %s\n", i + 1, cases[i].name);
		return 0;
	}
	if (argc == 2 && strlen(argv[1]) == 2 && argv[1][0] == '0' && argv[1][1] >= '1') {
		case_id = (unsigned)(argv[1][1] - '0');
		if (case_id <= count) {
			const struct testcase *test = &cases[case_id - 1];
			printf("KERUBA-PTHREAD %02u BEGIN %s\n", case_id, test->name);
			alarm(WAIT_SECONDS);
			test->run();
			alarm(0);
			printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, test->name);
			return 0;
		}
	}
	fprintf(stderr, "Usage: %s --list | 01..%02u\n", argv[0], count);
	return 2;
}
