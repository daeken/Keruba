// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { STACK_BYTES = 128 * 1024, WAIT_MS = 10000, CHILD_STATUS = 74 };
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *operation, long value, int error)
{
	dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u value=%ld errno=%d %s\n",
		case_id, line, value, error, operation);
	_Exit(1);
}

#define CHECK(condition) do { \
	if (!(condition)) fail(__LINE__, #condition, 0, errno); \
} while (0)
#define EXPECT(operation, expected) do { \
	long value_ = (operation); \
	if (value_ != (expected)) fail(__LINE__, #operation, value_, errno); \
} while (0)
#define SYSTEM(operation) do { \
	if ((operation) == -1) fail(__LINE__, #operation, -1, errno); \
} while (0)

static void step(unsigned number, const char *message)
{
	printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message);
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

static void join(pthread_t thread, void *expected)
{
	struct timespec deadline;
	SYSTEM(clock_gettime(CLOCK_REALTIME, &deadline));
	deadline.tv_sec += WAIT_MS / 1000;
	void *result;
	EXPECT(pthread_timedjoin_np(thread, &result, &deadline), 0);
	CHECK(result == expected);
}

static void send_byte(int fd, char byte)
{
	EXPECT(write(fd, &byte, 1), 1);
}

static int read_byte_or_eof(int fd)
{
	unsigned char byte;
	ssize_t got = read(fd, &byte, 1);
	SYSTEM(got);
	return got == 0 ? EOF : byte;
}

static int wait_byte_or_eof(int fd)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	EXPECT(poll(&ready, 1, WAIT_MS), 1);
	CHECK(ready.revents & (POLLIN | POLLHUP));
	return read_byte_or_eof(fd);
}

static void expect_empty_pipe(int fd)
{
	char byte;
	EXPECT(read(fd, &byte, 1), -1);
	EXPECT(errno, EAGAIN);
}

static void expect_closed(int fd)
{
	EXPECT(fcntl(fd, F_GETFD), -1);
	EXPECT(errno, EBADF);
}

static void close_pipe(const int ends[2])
{
	SYSTEM(close(ends[0]));
	SYSTEM(close(ends[1]));
}

static void *zero_worker(void *opaque)
{
	const int *data = opaque;
	SYSTEM(unshare(0));
	SYSTEM(fcntl(data[0], F_SETFD, FD_CLOEXEC));
	SYSTEM(close(data[1]));
	return opaque;
}

static void unshare_zero(void)
{
	int data[2];
	SYSTEM(pipe2(data, O_NONBLOCK));
	EXPECT(fcntl(data[0], F_GETFD), 0);
	join(start(zero_worker, data), data);
	EXPECT(fcntl(data[0], F_GETFD), FD_CLOEXEC);
	expect_closed(data[1]);
	EXPECT(read_byte_or_eof(data[0]), EOF);
	SYSTEM(close(data[0]));
	step(1, "unshare(0) kept the table shared, leader saw FD_CLOEXEC=1, EBADF and EOF");
}

struct offset_case {
	int file;
	int ready[2];
	int resume[2];
};

static int new_file(void)
{
	const char *directory = getenv("TMPDIR");
	char path[PATH_MAX];
	int length = snprintf(path, sizeof(path), "%s/keruba-thread-files.XXXXXX",
			      directory && *directory ? directory : "/tmp");
	CHECK(length > 0 && (size_t)length < sizeof(path));
	int fd = mkstemp(path);
	SYSTEM(fd);
	SYSTEM(unlink(path));
	EXPECT(write(fd, "abc", 3), 3);
	EXPECT(lseek(fd, 0, SEEK_SET), 0);
	return fd;
}

static void *offset_worker(void *opaque)
{
	const struct offset_case *state = opaque;
	const int fd = state->file;
	SYSTEM(unshare(CLONE_FILES));
	EXPECT(fcntl(fd, F_GETFD), 0);
	SYSTEM(fcntl(fd, F_SETFD, FD_CLOEXEC));
	int flags = fcntl(fd, F_GETFL);
	SYSTEM(flags);
	SYSTEM(fcntl(fd, F_SETFL, flags | O_APPEND));
	EXPECT(read_byte_or_eof(fd), 'a');
	EXPECT(lseek(fd, 0, SEEK_CUR), 1);
	send_byte(state->ready[1], 'A');
	EXPECT(wait_byte_or_eof(state->resume[0]), 'B');
	EXPECT(fcntl(fd, F_GETFD), FD_CLOEXEC);
	flags = fcntl(fd, F_GETFL);
	SYSTEM(flags);
	CHECK(!(flags & O_APPEND));
	EXPECT(lseek(fd, 0, SEEK_CUR), 2);
	EXPECT(read_byte_or_eof(fd), 'c');
	return opaque;
}

static void unshare_offset(void)
{
	struct offset_case state = { .file = new_file() };
	SYSTEM(pipe(state.ready));
	SYSTEM(pipe(state.resume));
	pthread_t worker = start(offset_worker, &state);
	EXPECT(wait_byte_or_eof(state.ready[0]), 'A');
	EXPECT(fcntl(state.file, F_GETFD), 0);
	int flags = fcntl(state.file, F_GETFL);
	SYSTEM(flags);
	CHECK(flags & O_APPEND);
	EXPECT(lseek(state.file, 0, SEEK_CUR), 1);
	EXPECT(read_byte_or_eof(state.file), 'b');
	SYSTEM(fcntl(state.file, F_SETFL, flags & ~O_APPEND));
	step(1, "worker read a, leader saw FD_CLOEXEC=0 and O_APPEND=1 and read b at offset 1");
	send_byte(state.resume[1], 'B');
	join(worker, &state);
	EXPECT(lseek(state.file, 0, SEEK_CUR), 3);
	step(2, "worker kept FD_CLOEXEC=1, saw O_APPEND=0 and read c at offset 2, leader saw offset 3");
	close_pipe(state.ready);
	close_pipe(state.resume);
	SYSTEM(close(state.file));
}

struct pthread_case {
	int original;
	int alias;
};

static void *inherited_worker(void *opaque)
{
	const struct pthread_case *state = opaque;
	EXPECT(fcntl(state->alias, F_GETFD), FD_CLOEXEC);
	SYSTEM(fcntl(state->original, F_SETFD, FD_CLOEXEC));
	SYSTEM(close(state->alias));
	return opaque;
}

static void *pthread_worker(void *opaque)
{
	struct pthread_case *state = opaque;
	SYSTEM(unshare(CLONE_FILES));
	state->alias = fcntl(state->original, F_DUPFD_CLOEXEC, 0);
	SYSTEM(state->alias);
	join(start(inherited_worker, state), state);
	expect_closed(state->alias);
	EXPECT(fcntl(state->original, F_GETFD), FD_CLOEXEC);
	return opaque;
}

static void unshare_pthread(void)
{
	int data[2];
	SYSTEM(pipe(data));
	struct pthread_case state = { .original = data[1] };
	join(start(pthread_worker, &state), &state);
	expect_closed(state.alias);
	EXPECT(fcntl(state.original, F_GETFD), 0);
	close_pipe(data);
	step(1, "new pthread inherited the worker alias, worker saw EBADF after close and FD_CLOEXEC=1");
	step(2, "leader saw EBADF for the alias and kept FD_CLOEXEC=0 on the original");
}

static void *fork_worker(void *opaque)
{
	const int writer = *(const int *)opaque;
	SYSTEM(unshare(CLONE_FILES));
	SYSTEM(fcntl(writer, F_SETFD, FD_CLOEXEC));
	const int alias = dup(writer);
	SYSTEM(alias);
	const pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		if (fcntl(writer, F_GETFD) != FD_CLOEXEC || fcntl(alias, F_GETFD) != 0)
			_Exit(41);
		if (close(writer) != 0 || write(alias, "F", 1) != 1 || close(alias) != 0)
			_Exit(42);
		_Exit(CHILD_STATUS);
	}
	int status;
	EXPECT(waitpid(child, &status, 0), child);
	CHECK(WIFEXITED(status));
	EXPECT(WEXITSTATUS(status), CHILD_STATUS);
	EXPECT(fcntl(writer, F_GETFD), FD_CLOEXEC);
	EXPECT(fcntl(alias, F_GETFD), 0);
	SYSTEM(close(alias));
	return opaque;
}

static void unshare_fork(void)
{
	int data[2];
	SYSTEM(pipe(data));
	join(start(fork_worker, &data[1]), &data[1]);
	EXPECT(wait_byte_or_eof(data[0]), 'F');
	EXPECT(fcntl(data[1], F_GETFD), 0);
	close_pipe(data);
	step(1, "fork child inherited the worker flags and alias, wrote F and exited 74");
	step(2, "child closes left worker descriptors open and leader kept FD_CLOEXEC=0");
}

struct pipe_case {
	int writer;
	int ready[2];
	int resume[2];
};

static void *pipe_worker(void *opaque)
{
	const struct pipe_case *state = opaque;
	SYSTEM(unshare(CLONE_FILES));
	send_byte(state->ready[1], 'S');
	EXPECT(wait_byte_or_eof(state->resume[0]), 'W');
	send_byte(state->writer, 'K');
	send_byte(state->ready[1], 'W');
	EXPECT(wait_byte_or_eof(state->resume[0]), 'X');
	// Return with the last copy of the writer open.
	return opaque;
}

static void unshare_eof(void)
{
	int data[2];
	SYSTEM(pipe2(data, O_NONBLOCK));
	struct pipe_case state = { .writer = data[1] };
	SYSTEM(pipe(state.ready));
	SYSTEM(pipe(state.resume));
	pthread_t worker = start(pipe_worker, &state);
	EXPECT(wait_byte_or_eof(state.ready[0]), 'S');
	SYSTEM(close(data[1]));
	expect_empty_pipe(data[0]);
	send_byte(state.resume[1], 'W');
	EXPECT(wait_byte_or_eof(state.ready[0]), 'W');
	EXPECT(read_byte_or_eof(data[0]), 'K');
	expect_empty_pipe(data[0]);
	step(1, "leader closed its writer, read EAGAIN, received K from the worker and read EAGAIN again");
	send_byte(state.resume[1], 'X');
	join(worker, &state);
	EXPECT(wait_byte_or_eof(data[0]), EOF);
	step(2, "worker return released the last writer and leader read EOF");
	close_pipe(state.ready);
	close_pipe(state.resume);
	SYSTEM(close(data[0]));
}

// The glibc clone wrapper accepts a private file table within one group.
// The stack stays live until process exit. The child needs no libc thread
// state, allocation or cancellation and sends a marker only on success.
struct clone_case {
	int data[2];
	pid_t parent;
};

static int private_worker(void *opaque)
{
	const struct clone_case *s = opaque;
	if (syscall(SYS_getpid) != s->parent || syscall(SYS_gettid) == s->parent)
		return 1;
	if (syscall(SYS_fcntl, s->data[0], F_GETFD, 0) != FD_CLOEXEC ||
	    syscall(SYS_fcntl, s->data[0], F_SETFD, 0) != 0 ||
	    syscall(SYS_close, s->data[0]) != 0)
		return 2;
	return syscall(SYS_write, s->data[1], "C", 1) == 1 ? 0 : 3;
}

static void clone_private(void)
{
	static _Alignas(16) unsigned char stack[STACK_BYTES];
	static struct clone_case state;
	state.parent = getpid();
	SYSTEM(pipe2(state.data, O_CLOEXEC));
	int flags = CLONE_VM | CLONE_FS | CLONE_SIGHAND | CLONE_THREAD;
	int tid = clone(private_worker, stack + sizeof(stack), flags, &state);
	CHECK(tid > 0 && tid != state.parent);
	SYSTEM(close(state.data[1]));
	EXPECT(wait_byte_or_eof(state.data[0]), 'C');
	EXPECT(wait_byte_or_eof(state.data[0]), EOF);
	EXPECT(fcntl(state.data[0], F_GETFD), FD_CLOEXEC);
	step(1, "clone worker shared the PID, closed its reader and wrote C from a private table");
	step(2, "leader read EOF after worker exit and kept FD_CLOEXEC=1 on its reader");
	SYSTEM(close(state.data[0]));
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "files-zero", unshare_zero },
	{ "files-offset", unshare_offset },
	{ "files-pthread", unshare_pthread },
	{ "files-fork", unshare_fork },
	{ "files-eof", unshare_eof },
	{ "files-clone", clone_private },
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
