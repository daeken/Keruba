// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/sched.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

enum {
	WAIT_SECONDS = 20,
	FORK_STATUS = 71, PIDFD_STATUS, PRIVATE_STATUS, SHARED_STATUS,
	WORKER_STATUS, SPAWN_STATUS, SIGNAL_STATUS, WORDS_STATUS,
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

static pid_t launch(struct clone_args args)
{
	args.exit_signal = SIGCHLD;
	pid_t child = syscall(SYS_clone3, &args, sizeof(args));
	SYSTEM(child);
	return child;
}

static void reap(pid_t child, int expected)
{
	int status;
	CHECK(child > 0 && child != getpid());
	EXPECT(waitpid(child, &status, 0), child);
	CHECK(WIFEXITED(status));
	EXPECT(WEXITSTATUS(status), expected);
	EXPECT(waitpid(child, &status, WNOHANG), -1);
	EXPECT(errno, ECHILD);
}

static void send_byte(int fd, char byte)
{
	EXPECT(write(fd, &byte, 1), 1);
}

static void receive_byte(int fd, char expected)
{
	char byte;
	EXPECT(read(fd, &byte, 1), 1);
	EXPECT(byte, expected);
}

static void expect_eof(int fd)
{
	char byte;
	EXPECT(read(fd, &byte, 1), 0);
}

static void expect_closed(int fd)
{
	EXPECT(fcntl(fd, F_GETFD), -1);
	EXPECT(errno, EBADF);
}

static void fork_identity(void)
{
	int release[2];
	SYSTEM(pipe(release));
	pid_t parent = getpid();
	pid_t child = launch((struct clone_args){0});
	if (child == 0) {
		char byte;
		if (getpid() == parent || gettid() != getpid() || getppid() != parent ||
		    read(release[0], &byte, 1) != 1 || byte != 'G')
			_Exit(1);
		_Exit(FORK_STATUS);
	}
	CHECK(child > 0 && child != parent);
	int status;
	EXPECT(waitpid(child, &status, WNOHANG), 0);
	send_byte(release[1], 'G');
	reap(child, FORK_STATUS);
	SYSTEM(close(release[0]));
	SYSTEM(close(release[1]));
	step(1, "child had its own PID and TID, reported its parent PID and exited 71 after release");
}

static void separate_outputs(void)
{
	int pidfd = -1;
	pid_t parent_tid = -1;
	pid_t child = launch((struct clone_args){
		.flags = CLONE_PIDFD | CLONE_PARENT_SETTID,
		.pidfd = (uintptr_t)&pidfd,
		.parent_tid = (uintptr_t)&parent_tid,
	});
	if (child == 0)
		_Exit(PIDFD_STATUS);

	EXPECT(parent_tid, child);
	CHECK(pidfd >= 0);
	EXPECT(fcntl(pidfd, F_GETFD), FD_CLOEXEC);
	siginfo_t info = {0};
	EXPECT(waitid(P_PIDFD, (id_t)pidfd, &info, WEXITED | WNOWAIT), 0);
	EXPECT(info.si_signo, SIGCHLD);
	EXPECT(info.si_code, CLD_EXITED);
	EXPECT(info.si_pid, child);
	EXPECT(info.si_status, PIDFD_STATUS);
	reap(child, PIDFD_STATUS);
	SYSTEM(close(pidfd));
	step(1, "parent TID matched the child PID and the close-on-exec pidfd reported exit 72");
}

static void check_table(int shared)
{
	int data[2];
	SYSTEM(pipe(data));
	pid_t child = launch((struct clone_args){ .flags = shared ? CLONE_FILES : 0 });
	if (child == 0)
		_Exit(close(data[1]) == 0 ? (shared ? SHARED_STATUS : PRIVATE_STATUS) : 1);

	reap(child, shared ? SHARED_STATUS : PRIVATE_STATUS);
	if (shared) {
		expect_closed(data[1]);
	} else {
		EXPECT(fcntl(data[1], F_GETFD), 0);
		send_byte(data[1], 'P');
		receive_byte(data[0], 'P');
		SYSTEM(close(data[1]));
	}
	expect_eof(data[0]);
	SYSTEM(close(data[0]));
}

static void descriptor_tables(void)
{
	check_table(0);
	step(1, "private close preserved the parent writer, which sent P before EOF");
	check_table(1);
	step(2, "CLONE_FILES close left the parent writer at EBADF and the reader at EOF");
}

struct worker_exchange {
	int result[2];
	int release[2];
};

static void *worker_launch(void *opaque)
{
	const struct worker_exchange *io = opaque;
	pid_t parent = getpid();
	CHECK(gettid() != parent);
	pid_t child = launch((struct clone_args){0});
	if (child == 0)
		_Exit(getppid() == parent ? WORKER_STATUS : 1);

	EXPECT(write(io->result[1], &child, sizeof(child)), sizeof(child));
	receive_byte(io->release[0], 'J');
	return NULL;
}

static void worker_child(void)
{
	struct worker_exchange io;
	SYSTEM(pipe(io.result));
	SYSTEM(pipe(io.release));
	pthread_t worker;
	EXPECT(pthread_create(&worker, NULL, worker_launch, &io), 0);
	pid_t child;
	EXPECT(read(io.result[0], &child, sizeof(child)), sizeof(child));
	CHECK(child > 0 && child != getpid());
	int status;
	EXPECT(waitpid(child, &status, __WNOTHREAD | WNOHANG), -1);
	EXPECT(errno, ECHILD);
	reap(child, WORKER_STATUS);
	send_byte(io.release[1], 'J');
	EXPECT(pthread_join(worker, NULL), 0);
	SYSTEM(close(io.result[0]));
	SYSTEM(close(io.result[1]));
	SYSTEM(close(io.release[0]));
	SYSTEM(close(io.release[1]));
	step(1, "leader observed ECHILD with __WNOTHREAD and reaped exit 75 with ordinary waitpid");
}

static int spawn_probe(pid_t *child, const posix_spawn_file_actions_t *actions)
{
	char *const args[] = { "pthread", "--spawn-child", NULL };
	return posix_spawn(child, "/proc/self/exe", actions, NULL, args, environ);
}

static void spawn_success(void)
{
	int data[2];
	SYSTEM(pipe2(data, O_CLOEXEC));
	posix_spawn_file_actions_t actions;
	EXPECT(posix_spawn_file_actions_init(&actions), 0);
	EXPECT(posix_spawn_file_actions_adddup2(&actions, data[1], STDOUT_FILENO), 0);
	pid_t child = -1;
	EXPECT(spawn_probe(&child, &actions), 0);
	EXPECT(posix_spawn_file_actions_destroy(&actions), 0);

	reap(child, SPAWN_STATUS);
	EXPECT(fcntl(data[1], F_GETFD), FD_CLOEXEC);
	SYSTEM(close(data[1]));
	receive_byte(data[0], 'S');
	expect_eof(data[0]);
	SYSTEM(close(data[0]));
	step(1, "posix_spawn redirected the exec child, delivered S and reported exit 76");
}

static void spawn_failure(void)
{
	int data[2];
	SYSTEM(pipe2(data, O_CLOEXEC));
	int closed = dup(data[1]);
	SYSTEM(closed);
	SYSTEM(close(closed));

	posix_spawn_file_actions_t actions;
	EXPECT(posix_spawn_file_actions_init(&actions), 0);
	EXPECT(posix_spawn_file_actions_addclose(&actions, data[1]), 0);
	EXPECT(posix_spawn_file_actions_adddup2(&actions, closed, STDOUT_FILENO), 0);
	pid_t child = -1;
	EXPECT(spawn_probe(&child, &actions), EBADF);
	EXPECT(child, -1);
	EXPECT(posix_spawn_file_actions_destroy(&actions), 0);

	int status;
	EXPECT(waitpid(-1, &status, WNOHANG), -1);
	EXPECT(errno, ECHILD);
	EXPECT(fcntl(data[1], F_GETFD), FD_CLOEXEC);
	send_byte(data[1], 'F');
	receive_byte(data[0], 'F');
	SYSTEM(close(data[1]));
	SYSTEM(close(data[0]));
	step(1, "posix_spawn returned EBADF and ECHILD followed, with the parent writer still usable");
}

static void caught(int signum)
{
	(void)signum;
}

static int actions_are(void (*first)(int), void (*second)(int))
{
	struct sigaction a, b;
	return sigaction(SIGUSR1, NULL, &a) == 0 && sigaction(SIGUSR2, NULL, &b) == 0 &&
	       a.sa_handler == first && b.sa_handler == second;
}

static void clear_handlers(void)
{
	struct sigaction action = { .sa_handler = caught };
	SYSTEM(sigemptyset(&action.sa_mask));
	SYSTEM(sigaction(SIGUSR1, &action, NULL));
	action.sa_handler = SIG_IGN;
	SYSTEM(sigaction(SIGUSR2, &action, NULL));
	pid_t child = launch((struct clone_args){ .flags = CLONE_CLEAR_SIGHAND });
	if (child == 0)
		_Exit(actions_are(SIG_DFL, SIG_IGN) ? SIGNAL_STATUS : 1);
	reap(child, SIGNAL_STATUS);
	CHECK(actions_are(caught, SIG_IGN));
	step(1, "child reset the caught handler and kept SIG_IGN, parent kept both actions");
}

static void tid_words(void)
{
	volatile pid_t parent_word = -1, child_word = -1;
	pid_t child = launch((struct clone_args){
		.flags = CLONE_PARENT_SETTID | CLONE_CHILD_SETTID | CLONE_CHILD_CLEARTID,
		.parent_tid = (uintptr_t)&parent_word,
		.child_tid = (uintptr_t)&child_word,
	});
	if (child == 0)
		_Exit(child_word == gettid() && parent_word == -1 ? WORDS_STATUS : 1);
	EXPECT(parent_word, child);
	reap(child, WORDS_STATUS);
	EXPECT(child_word, -1);
	step(1, "each TID reached only its own address space and the other word stayed untouched");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "clone3-fork", fork_identity },
	{ "clone3-pidfd", separate_outputs },
	{ "clone3-files", descriptor_tables },
	{ "clone3-pthread", worker_child },
	{ "clone3-spawn", spawn_success },
	{ "clone3-spawn-error", spawn_failure },
	{ "clone3-signals", clear_handlers },
	{ "clone3-tid", tid_words },
};

int main(int argc, char **argv)
{
	if (argc == 2 && strcmp(argv[1], "--spawn-child") == 0)
		return write(STDOUT_FILENO, "S", 1) == 1 ? SPAWN_STATUS : 1;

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
