// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/sched.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

enum {
	FD_LIMIT = 12,
	WAIT_SECONDS = 20,
	RETRIES = 8,
	PIDFD_SENTINEL = -71,
	TID_SENTINEL = -72,
	CHILD_STATUS = 73,
	LOCK_STATUS = 74,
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

static void expect_full_table(void)
{
	EXPECT(fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 0), -1);
	EXPECT(errno, EMFILE);
}

// Cases run in fresh processes. The remaining fillers and soft limit last
// until process exit so the successful retry also runs under FD_LIMIT.
static int fill_table(void)
{
	struct rlimit limit;
	SYSTEM(getrlimit(RLIMIT_NOFILE, &limit));
	CHECK(limit.rlim_cur >= FD_LIMIT);
	limit.rlim_cur = FD_LIMIT;
	SYSTEM(setrlimit(RLIMIT_NOFILE, &limit));

	int last = -1;
	for (unsigned i = 0; i < FD_LIMIT; ++i) {
		int filler = fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 0);
		if (filler == -1) {
			EXPECT(errno, EMFILE);
			break;
		}
		last = filler;
	}
	expect_full_table();
	SYSTEM(last);
	return last;
}

static void expect_no_child(void)
{
	int status;
	EXPECT(waitpid(-1, &status, WNOHANG), -1);
	EXPECT(errno, ECHILD);
}

static pid_t clone_pidfd(volatile int *pidfd, volatile pid_t *parent_tid)
{
	struct clone_args args = {
		.flags = CLONE_PIDFD | CLONE_PARENT_SETTID,
		.pidfd = (uintptr_t)pidfd,
		.parent_tid = (uintptr_t)parent_tid,
		.exit_signal = SIGCHLD,
	};
	return syscall(SYS_clone3, &args, sizeof(args));
}

static void expect_clone_emfile(void)
{
	volatile int pidfd = PIDFD_SENTINEL;
	volatile pid_t parent_tid = TID_SENTINEL;
	pid_t child = clone_pidfd(&pidfd, &parent_tid);
	if (child == 0)
		_Exit(1);
	EXPECT(child, -1);
	EXPECT(errno, EMFILE);
	EXPECT(pidfd, PIDFD_SENTINEL);
	EXPECT(parent_tid, TID_SENTINEL);
	expect_no_child();
}

static void reap(pid_t child, int expected)
{
	int status;
	EXPECT(waitpid(child, &status, 0), child);
	CHECK(WIFEXITED(status));
	EXPECT(WEXITSTATUS(status), expected);
	expect_no_child();
}

static void expect_clone_recovery(int slot)
{
	volatile int pidfd = PIDFD_SENTINEL;
	volatile pid_t parent_tid = TID_SENTINEL;
	pid_t parent = getpid();
	pid_t child = clone_pidfd(&pidfd, &parent_tid);
	if (child == 0) {
		if (getppid() != parent || fcntl(slot, F_GETFD) != -1 || errno != EBADF)
			_Exit(2);
		_Exit(CHILD_STATUS);
	}

	CHECK(child > 0 && child != parent);
	EXPECT(parent_tid, child);
	EXPECT(pidfd, slot);
	EXPECT(fcntl(pidfd, F_GETFD), FD_CLOEXEC);
	siginfo_t info = {0};
	EXPECT(waitid(P_PIDFD, (id_t)pidfd, &info, WEXITED | WNOWAIT), 0);
	EXPECT(info.si_pid, child);
	EXPECT(info.si_code, CLD_EXITED);
	EXPECT(info.si_status, CHILD_STATUS);
	reap(child, CHILD_STATUS);
	SYSTEM(close(pidfd));
}

static void outputs(void)
{
	int slot = fill_table();
	expect_clone_emfile();
	step(1, "the full table yielded EMFILE, both output words were unchanged and waitpid yielded ECHILD");

	SYSTEM(close(slot));
	expect_clone_recovery(slot);
	step(2, "the parent got a close-on-exec pidfd in the freed slot and reaped exit 73");
}

static void pipe_lifetime(void)
{
	int data[2];
	SYSTEM(pipe2(data, O_NONBLOCK | O_CLOEXEC));
	int alias = fcntl(data[1], F_DUPFD_CLOEXEC, 0);
	SYSTEM(alias);
	fill_table();
	expect_clone_emfile();

	char byte;
	EXPECT(write(data[1], "P", 1), 1);
	EXPECT(read(data[0], &byte, 1), 1);
	EXPECT(byte, 'P');
	SYSTEM(close(data[1]));
	EXPECT(read(data[0], &byte, 1), -1);
	EXPECT(errno, EAGAIN);
	EXPECT(write(alias, "D", 1), 1);
	EXPECT(read(data[0], &byte, 1), 1);
	EXPECT(byte, 'D');
	SYSTEM(close(alias));
	EXPECT(read(data[0], &byte, 1), 0);
	step(1, "both parent writers sent bytes after EMFILE and the reader reached EOF after the last close");

	// Refill the alias slot with an unrelated descriptor, leaving the writer slot vacant.
	EXPECT(fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, alias), alias);
	expect_clone_recovery(data[1]);
	SYSTEM(close(data[0]));
	step(2, "the retry put its pidfd in the former writer slot and the child was reaped");
}

static struct flock first_byte(void)
{
	return (struct flock){ .l_type = F_WRLCK, .l_whence = SEEK_SET, .l_start = 0, .l_len = 1 };
}

static void observe_lock(int fd)
{
	pid_t parent = getpid();
	pid_t observer = fork();
	SYSTEM(observer);
	if (observer == 0) {
		struct flock lock = first_byte();
		if (getpid() == parent || fcntl(fd, F_GETLK, &lock) != 0)
			_Exit(41);
		if (lock.l_type != F_WRLCK || lock.l_pid != parent ||
		    lock.l_whence != SEEK_SET || lock.l_start != 0 || lock.l_len != 1)
			_Exit(42);
		lock = first_byte();
		if (fcntl(fd, F_SETLK, &lock) != -1 || (errno != EAGAIN && errno != EACCES))
			_Exit(43);
		_Exit(LOCK_STATUS);
	}
	reap(observer, LOCK_STATUS);
}

static void record_lock(void)
{
	int fd = memfd_create("keruba-fork-capacity", MFD_CLOEXEC);
	SYSTEM(fd);
	EXPECT(write(fd, "L", 1), 1);
	struct flock lock = first_byte();
	EXPECT(fcntl(fd, F_SETLK, &lock), 0);
	observe_lock(fd);

	int slot = fill_table();
	expect_clone_emfile();
	observe_lock(fd);
	step(1, "a separate process saw the parent's write lock and could not acquire it after EMFILE");

	SYSTEM(close(slot));
	expect_clone_recovery(slot);
	observe_lock(fd);
	SYSTEM(close(fd));
	step(2, "the parent still owned the record lock after the recovered child was reaped");
}

static void *worker_clone(void *opaque)
{
	int slot = *(const int *)opaque;
	CHECK(gettid() != getpid());
	for (unsigned i = 0; i < RETRIES; ++i) {
		expect_clone_emfile();
		SYSTEM(close(slot));
		expect_clone_recovery(slot);
		EXPECT(fcntl(STDOUT_FILENO, F_DUPFD_CLOEXEC, 0), slot);
		expect_full_table();
	}
	return NULL;
}

static void pthread_clone(void)
{
	int slot = fill_table();
	pthread_t worker;
	EXPECT(pthread_create(&worker, NULL, worker_clone, &slot), 0);
	EXPECT(pthread_join(worker, NULL), 0);
	expect_full_table();
	expect_no_child();
	step(1, "a live pthread completed eight EMFILE and one-slot recovery cycles and reaped every child");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "fork-capacity-outputs", outputs },
	{ "fork-capacity-pipe", pipe_lifetime },
	{ "fork-capacity-lock", record_lock },
	{ "fork-capacity-pthread", pthread_clone },
};

int main(int argc, char **argv)
{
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
