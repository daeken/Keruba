// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/close_range.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { STACK_BYTES = 128 * 1024, LIMIT_MS = 10000 };
enum { EXEC_STATUS = 74, GROUP_STATUS = 75 };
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

static struct timespec deadline(clockid_t clock)
{
	struct timespec at;
	SYSTEM(clock_gettime(clock, &at));
	at.tv_sec += LIMIT_MS / 1000;
	return at;
}

static pthread_t start(void *(*routine)(void *), void *data)
{
	pthread_attr_t attr;
	pthread_t thread;
	EXPECT(pthread_attr_init(&attr), 0);
	EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
	EXPECT(pthread_create(&thread, &attr, routine, data), 0);
	EXPECT(pthread_attr_destroy(&attr), 0);
	return thread;
}

static void *join(pthread_t thread)
{
	const struct timespec until = deadline(CLOCK_REALTIME);
	void *result;
	EXPECT(pthread_timedjoin_np(thread, &result, &until), 0);
	return result;
}

static void send_byte(int fd, char byte)
{
	ssize_t sent = write(fd, &byte, 1);
	SYSTEM(sent);
	CHECK(sent == 1);
}

static int await_byte_or_eof(int fd)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	int polled = poll(&ready, 1, LIMIT_MS);
	SYSTEM(polled);
	if (!polled)
		fail(__LINE__, "wait for pipe data or EOF", ETIMEDOUT);
	CHECK(polled == 1 && (ready.revents & (POLLIN | POLLHUP)));
	unsigned char byte;
	ssize_t got = read(fd, &byte, sizeof(byte));
	SYSTEM(got);
	return got == 0 ? EOF : byte;
}

static void pipe_still_open(int fd)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	EXPECT(poll(&ready, 1, 0), 0);
}

static void child_still_running(pid_t child)
{
	int status;
	EXPECT(waitpid(child, &status, WNOHANG), 0);
}

static void reap_once(pid_t child, int expected)
{
	const struct timespec until = deadline(CLOCK_MONOTONIC);
	int status;
	for (;;) {
		pid_t got = waitpid(child, &status, WNOHANG);
		SYSTEM(got);
		if (got == child)
			break;
		struct timespec now;
		SYSTEM(clock_gettime(CLOCK_MONOTONIC, &now));
		if (now.tv_sec > until.tv_sec ||
		    (now.tv_sec == until.tv_sec && now.tv_nsec >= until.tv_nsec))
			fail(__LINE__, "reap child", ETIMEDOUT);
		SYSTEM(sched_yield());
	}
	if (!WIFEXITED(status) || WEXITSTATUS(status) != expected)
		fail(__LINE__, "unexpected child exit status", status);
	CHECK(waitpid(child, &status, WNOHANG) == -1 && errno == ECHILD);
}

static void pin_cpu(int cpu)
{
	cpu_set_t mask;
	CPU_ZERO(&mask);
	CPU_SET(cpu, &mask);
	SYSTEM(sched_setaffinity(0, sizeof(mask), &mask));
	EXPECT(sched_getcpu(), cpu);
}

static int last_cpu(void)
{
	cpu_set_t mask;
	SYSTEM(sched_getaffinity(0, sizeof(mask), &mask));
	for (int cpu = CPU_SETSIZE - 1; cpu >= 0; --cpu)
		if (CPU_ISSET(cpu, &mask))
			return cpu;
	fail(__LINE__, "process affinity mask is empty", 0);
}

// The survivor needs this data even after joining the initial thread.
static struct leader_case {
	pthread_t leader;
	pid_t pid;
	int worker_cpu;
	int report;
	int release;
} leader_data;

static void *survive_leader(void *opaque)
{
	const struct leader_case *state = opaque;
	pin_cpu(state->worker_cpu);
	CHECK(join(state->leader) == state);
	CHECK(getpid() == state->pid && gettid() != state->pid);
	send_byte(state->report, 'L');
	EXPECT(await_byte_or_eof(state->release), 'X');
	return NULL;
}

static void leader_exit_pipe(void)
{
	int report[2], release[2];
	SYSTEM(pipe(report));
	SYSTEM(pipe(release));
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		SYSTEM(close(report[0]));
		SYSTEM(close(release[1]));
		leader_data = (struct leader_case){ pthread_self(), getpid(), last_cpu(),
						   report[1], release[0] };
		pin_cpu(0);
		start(survive_leader, &leader_data);
		pthread_exit(&leader_data);
	}
	SYSTEM(close(report[1]));
	SYSTEM(close(release[0]));
	EXPECT(await_byte_or_eof(report[0]), 'L');
	pipe_still_open(report[0]);
	child_still_running(child);
	step(1, "surviving worker joined the leader and used the inherited pipe writer");
	send_byte(release[1], 'X');
	EXPECT(await_byte_or_eof(report[0]), EOF);
	reap_once(child, 0);
	SYSTEM(close(report[0]));
	SYSTEM(close(release[1]));
	step(2, "last thread return released the writer and the parent reaped status 0 once");
}

struct exec_case {
	int cut;
	int report;
	int release;
};

static void descriptor_text(char *text, size_t size, int fd)
{
	const int length = snprintf(text, size, "%d", fd);
	CHECK(length > 0 && (size_t)length < size);
}

static int descriptor(const char *text)
{
	char *end;
	long value = strtol(text, &end, 10);
	CHECK(end != text && *end == '\0' && value >= 0 && value <= INT_MAX);
	return (int)value;
}

static void *worker_exec(void *opaque)
{
	const struct exec_case *state = opaque;
	CHECK(gettid() != getpid());
	EXPECT(fcntl(state->cut, F_GETFD), FD_CLOEXEC);
	send_byte(state->report, 'B');
	EXPECT(await_byte_or_eof(state->release), 'E');
	char cut[16], report[16], release[16];
	descriptor_text(cut, sizeof(cut), state->cut);
	descriptor_text(report, sizeof(report), state->report);
	descriptor_text(release, sizeof(release), state->release);
	char *const args[] = { (char *)program, "--after-worker-exec", cut, report, release, NULL };
	execv(program, args);
	fail(__LINE__, "exec the replacement probe", errno);
}

static int after_worker_exec(const char *cut, const char *report, const char *release)
{
	case_id = 2;
	CHECK(gettid() == getpid());
	CHECK(fcntl(descriptor(cut), F_GETFD) == -1 && errno == EBADF);
	const int send = descriptor(report);
	send_byte(send, 'N');
	EXPECT(await_byte_or_eof(descriptor(release)), 'X');
	send_byte(send, 'D');
	return EXEC_STATUS;
}

static void worker_cloexec_pipe(void)
{
	int cut[2], report[2], release[2];
	SYSTEM(pipe(cut));
	SYSTEM(fcntl(cut[1], F_SETFD, FD_CLOEXEC));
	SYSTEM(pipe(report));
	SYSTEM(pipe(release));
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		SYSTEM(close(cut[0]));
		SYSTEM(close(report[0]));
		SYSTEM(close(release[1]));
		struct exec_case state = { cut[1], report[1], release[0] };
		join(start(worker_exec, &state));
		fail(__LINE__, "old leader survived worker exec", 0);
	}
	SYSTEM(close(cut[1]));
	SYSTEM(close(report[1]));
	SYSTEM(close(release[0]));
	EXPECT(await_byte_or_eof(report[0]), 'B');
	pipe_still_open(cut[0]);
	child_still_running(child);
	step(1, "pipe writer remained open while the worker waited to exec");
	send_byte(release[1], 'E');
	EXPECT(await_byte_or_eof(report[0]), 'N');
	EXPECT(await_byte_or_eof(cut[0]), EOF);
	pipe_still_open(report[0]);
	child_still_running(child);
	step(2, "replacement stayed live with working handshake fds after close-on-exec EOF");
	send_byte(release[1], 'X');
	EXPECT(await_byte_or_eof(report[0]), 'D');
	EXPECT(await_byte_or_eof(report[0]), EOF);
	reap_once(child, EXEC_STATUS);
	SYSTEM(close(cut[0]));
	SYSTEM(close(report[0]));
	SYSTEM(close(release[1]));
	step(3, "replacement used its retained writer and the parent reaped status 74 once");
}

struct group_case {
	int report;
	int park;
	int release;
};

static void *keep_group_writer(void *opaque)
{
	const struct group_case *state = opaque;
	int writer = dup(state->report);
	SYSTEM(writer);
	SYSTEM(close(state->report));
	send_byte(writer, 'D');
	(void)await_byte_or_eof(state->park);
	fail(__LINE__, "pipe writer escaped its park while the group was live", 0);
}

static void *exit_group(void *opaque)
{
	const struct group_case *state = opaque;
	CHECK(gettid() != getpid());
	EXPECT(await_byte_or_eof(state->release), 'X');
	syscall(SYS_exit_group, GROUP_STATUS);
	fail(__LINE__, "worker exit_group returned", errno);
}

static void worker_exit_group_pipe(void)
{
	int report[2], release[2];
	SYSTEM(pipe(report));
	SYSTEM(pipe(release));
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		SYSTEM(close(report[0]));
		SYSTEM(close(release[1]));
		int park[2];
		SYSTEM(pipe(park));
		struct group_case state = { report[1], park[0], release[0] };
		// The sibling stays live with the only writer until exit_group.
		start(keep_group_writer, &state);
		join(start(exit_group, &state));
		fail(__LINE__, "leader survived worker exit_group", 0);
	}
	SYSTEM(close(report[1]));
	SYSTEM(close(release[0]));
	EXPECT(await_byte_or_eof(report[0]), 'D');
	pipe_still_open(report[0]);
	child_still_running(child);
	step(1, "live sibling used the sole duplicate pipe writer after closing the original");
	send_byte(release[1], 'X');
	EXPECT(await_byte_or_eof(report[0]), EOF);
	reap_once(child, GROUP_STATUS);
	SYSTEM(close(report[0]));
	SYSTEM(close(release[1]));
	step(2, "worker exit_group released the duplicate and the parent reaped status 75 once");
}

struct split_case {
	int report;
	int release;
	int duplicate;
	int unrelated;
	struct rlimit limit;
};

static void expect_nofile(struct rlimit expected)
{
	struct rlimit actual;
	SYSTEM(getrlimit(RLIMIT_NOFILE, &actual));
	CHECK(actual.rlim_cur == expected.rlim_cur && actual.rlim_max == expected.rlim_max);
}

static void *split_worker(void *opaque)
{
	const struct split_case *state = opaque;
	SYSTEM(close_range((unsigned)state->duplicate, (unsigned)state->duplicate, CLOSE_RANGE_UNSHARE));
	CHECK(fcntl(state->duplicate, F_GETFD) == -1 && errno == EBADF);
	SYSTEM(fcntl(state->unrelated, F_GETFD));
	SYSTEM(setrlimit(RLIMIT_NOFILE, &state->limit));
	expect_nofile(state->limit);
	send_byte(state->report, 'S');
	EXPECT(await_byte_or_eof(state->release), 'X');
	return opaque;
}

static void worker_split_pipe(void)
{
	struct rlimit saved;
	SYSTEM(getrlimit(RLIMIT_NOFILE, &saved));
	CHECK(saved.rlim_cur > 25);
	int report[2], release[2];
	SYSTEM(pipe(report));
	SYSTEM(pipe(release));
	const int duplicate = fcntl(report[1], F_DUPFD, 24);
	SYSTEM(duplicate);
	const int unrelated = fcntl(release[0], F_DUPFD, duplicate + 1);
	SYSTEM(unrelated);
	struct split_case state = { report[1], release[0], duplicate, unrelated, { 16, saved.rlim_max } };
	pthread_t worker = start(split_worker, &state);
	EXPECT(await_byte_or_eof(report[0]), 'S');
	expect_nofile(state.limit);
	SYSTEM(fcntl(unrelated, F_GETFD));
	send_byte(duplicate, 'L');
	EXPECT(await_byte_or_eof(report[0]), 'L');
	step(1, "worker split its descriptor table and the live leader observed the new capacity limit");
	SYSTEM(close(duplicate));
	SYSTEM(close(report[1]));
	pipe_still_open(report[0]);
	send_byte(release[1], 'X');
	CHECK(join(worker) == &state);
	EXPECT(await_byte_or_eof(report[0]), EOF);
	expect_nofile(state.limit);
	SYSTEM(setrlimit(RLIMIT_NOFILE, &saved));
	expect_nofile(saved);
	SYSTEM(close(report[0]));
	SYSTEM(close(release[0]));
	SYSTEM(close(release[1]));
	SYSTEM(close(unrelated));
	step(2, "worker table exit produced EOF with the leader live and the shared limit persisted");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "leader-exit-pipe", leader_exit_pipe },
	{ "worker-cloexec-pipe", worker_cloexec_pipe },
	{ "worker-exit-group-pipe", worker_exit_group_pipe },
	{ "worker-split-pipe", worker_split_pipe },
};

int main(int argc, char **argv)
{
	setvbuf(stdout, NULL, _IONBF, 0);
	program = argv[0];
	if (argc == 5 && strcmp(argv[1], "--after-worker-exec") == 0)
		return after_worker_exec(argv[2], argv[3], argv[4]);
	const unsigned count = sizeof(cases) / sizeof(cases[0]);
	if (argc == 2 && strcmp(argv[1], "--list") == 0) {
		for (unsigned i = 0; i < count; ++i)
			printf("%02u %s\n", i + 1, cases[i].name);
		return 0;
	}
	if (argc == 2 && strlen(argv[1]) == 2 && argv[1][0] == '0'
	    && argv[1][1] >= '1' && argv[1][1] <= (int)('0' + count)) {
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
