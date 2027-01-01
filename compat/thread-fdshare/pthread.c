// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/close_range.h>
#include <poll.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { WAIT_SECONDS = 10, STACK_BYTES = 128 * 1024, LOW_FD = 32, HIGH_FD = 64 };
enum { SHARED_STATUS = 71, LIMIT_STATUS, UNSHARE_STATUS, EXEC_STATUS, FAILED_STATUS };
static _Alignas(16) unsigned char child_stack[STACK_BYTES];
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

static pid_t start(int (*routine)(void *), void *data, int flags)
{
	pid_t child = clone(routine, child_stack + sizeof(child_stack),
			    CLONE_FILES | SIGCHLD | flags, data);
	SYSTEM(child);
	CHECK(child > 0 && child != getpid());
	return child;
}

static void reap(pid_t child, int expected)
{
	int status;
	EXPECT(waitpid(child, &status, 0), child);
	CHECK(WIFEXITED(status));
	EXPECT(WEXITSTATUS(status), expected);
	EXPECT(waitpid(child, &status, WNOHANG), -1);
	EXPECT(errno, ECHILD);
}

static void expect_live(pid_t child)
{
	int status;
	EXPECT(waitpid(child, &status, WNOHANG), 0);
}

struct exchange {
	int ready[2];
	int release[2];
};

static void open_exchange(struct exchange *io)
{
	SYSTEM(pipe(io->ready));
	SYSTEM(pipe(io->release));
}

static void send_byte(int fd, char byte)
{
	EXPECT(write(fd, &byte, 1), 1);
}

static void wait_readable(int fd)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	EXPECT(poll(&ready, 1, WAIT_SECONDS * 1000), 1);
	CHECK(ready.revents & (POLLIN | POLLHUP));
}

static void receive(int fd, char expected)
{
	char byte;
	wait_readable(fd);
	EXPECT(read(fd, &byte, 1), 1);
	EXPECT(byte, expected);
}

static void expect_closed(int fd)
{
	EXPECT(fcntl(fd, F_GETFD), -1);
	EXPECT(errno, EBADF);
}

struct shared_case {
	struct exchange io;
	int data[2];
	int word;
	pid_t parent;
};

static int shared_child(void *opaque)
{
	struct shared_case *state = opaque;
	EXPECT(getppid(), state->parent);
	EXPECT(gettid(), getpid());
	EXPECT(__atomic_load_n(&state->word, __ATOMIC_ACQUIRE), 'P');
	__atomic_store_n(&state->word, 'C', __ATOMIC_RELEASE);
	SYSTEM(fcntl(state->data[0], F_SETFD, FD_CLOEXEC));
	int alias = dup(state->data[1]);
	SYSTEM(alias);
	SYSTEM(close(state->data[1]));
	EXPECT(write(state->io.ready[1], &alias, sizeof(alias)), sizeof(alias));
	receive(state->io.release[0], 'R');
	EXPECT(__atomic_load_n(&state->word, __ATOMIC_ACQUIRE), 'C');
	EXPECT(fcntl(alias, F_GETFD), FD_CLOEXEC);
	send_byte(alias, 'C');
	SYSTEM(close(alias));
	return SHARED_STATUS;
}

static void shared_table(void)
{
	struct shared_case state = { .word = 'P', .parent = getpid() };
	SYSTEM(pipe(state.data));
	open_exchange(&state.io);
	pid_t child = start(shared_child, &state, 0);
	int alias;
	wait_readable(state.io.ready[0]);
	EXPECT(read(state.io.ready[0], &alias, sizeof(alias)), sizeof(alias));
	expect_live(child);
	EXPECT(__atomic_load_n(&state.word, __ATOMIC_ACQUIRE), 'P');
	EXPECT(fcntl(state.data[0], F_GETFD), FD_CLOEXEC);
	expect_closed(state.data[1]);
	EXPECT(fcntl(alias, F_GETFD), 0);
	step(1, "live child had a private VM and shared its descriptor flags, dup and close with the parent");

	__atomic_store_n(&state.word, 'R', __ATOMIC_RELEASE);
	SYSTEM(fcntl(alias, F_SETFD, FD_CLOEXEC));
	send_byte(state.io.release[1], 'R');
	reap(child, SHARED_STATUS);
	receive(state.data[0], 'C');
	expect_closed(alias);
	char byte;
	wait_readable(state.data[0]);
	EXPECT(read(state.data[0], &byte, 1), 0);
	step(2, "child saw the parent's flag change, wrote C and closed the shared writer before exit");
}

struct limit_case {
	struct exchange io;
	int data[2];
	rlim_t original;
};

static int limit_child(void *opaque)
{
	const struct limit_case *state = opaque;
	receive(state->io.release[0], 'L');
	struct rlimit limit;
	SYSTEM(getrlimit(RLIMIT_NOFILE, &limit));
	CHECK(limit.rlim_cur == state->original);
	EXPECT(dup2(state->data[1], HIGH_FD), HIGH_FD);
	int alias = fcntl(state->data[1], F_DUPFD_CLOEXEC, HIGH_FD + 1);
	SYSTEM(alias);
	EXPECT(write(state->io.ready[1], &alias, sizeof(alias)), sizeof(alias));
	receive(state->io.release[0], 'R');
	expect_closed(HIGH_FD);
	expect_closed(alias);
	return LIMIT_STATUS;
}

static void independent_limits(void)
{
	struct rlimit original;
	SYSTEM(getrlimit(RLIMIT_NOFILE, &original));
	CHECK(original.rlim_cur > HIGH_FD + 1);
	struct limit_case state = { .original = original.rlim_cur };
	SYSTEM(pipe(state.data));
	open_exchange(&state.io);
	expect_closed(HIGH_FD);
	pid_t child = start(limit_child, &state, 0);
	struct rlimit limited = { .rlim_cur = LOW_FD, .rlim_max = original.rlim_max };
	SYSTEM(setrlimit(RLIMIT_NOFILE, &limited));
	EXPECT(dup2(state.data[1], HIGH_FD), -1);
	EXPECT(errno, EBADF);
	EXPECT(fcntl(state.data[1], F_DUPFD_CLOEXEC, HIGH_FD + 1), -1);
	EXPECT(errno, EINVAL);
	send_byte(state.io.release[1], 'L');

	int alias;
	wait_readable(state.io.ready[0]);
	EXPECT(read(state.io.ready[0], &alias, sizeof(alias)), sizeof(alias));
	CHECK(alias > HIGH_FD);
	EXPECT(fcntl(HIGH_FD, F_GETFD), 0);
	EXPECT(fcntl(alias, F_GETFD), FD_CLOEXEC);
	send_byte(HIGH_FD, 'D');
	send_byte(alias, 'F');
	receive(state.data[0], 'D');
	receive(state.data[0], 'F');
	SYSTEM(close(HIGH_FD));
	SYSTEM(close(alias));
	send_byte(state.io.release[1], 'R');
	reap(child, LIMIT_STATUS);
	step(1, "parent lowered RLIMIT_NOFILE, child kept its limit and installed high descriptors with dup2 and fcntl");
	step(2, "parent used and closed both high descriptors despite its own lower limit");
}

struct split_case {
	struct exchange io;
	int data[2];
	int via_range;
};

static int split_child(void *opaque)
{
	const struct split_case *state = opaque;
	if (state->via_range) {
		EXPECT(syscall(SYS_close_range, state->data[1], state->data[1], CLOSE_RANGE_UNSHARE), 0);
	} else {
		EXPECT(unshare(CLONE_FILES), 0);
		SYSTEM(close(state->data[1]));
	}
	expect_closed(state->data[1]);
	SYSTEM(fcntl(state->data[0], F_SETFD, FD_CLOEXEC));
	int flags = fcntl(state->data[0], F_GETFL);
	SYSTEM(flags);
	SYSTEM(fcntl(state->data[0], F_SETFL, flags | O_NONBLOCK));
	send_byte(state->io.ready[1], 'S');
	receive(state->io.release[0], 'R');
	EXPECT(fcntl(state->data[0], F_GETFD), FD_CLOEXEC);
	receive(state->data[0], 'P');
	return UNSHARE_STATUS;
}

static void check_split(int via_range)
{
	struct split_case state = { .via_range = via_range };
	SYSTEM(pipe(state.data));
	open_exchange(&state.io);
	pid_t child = start(split_child, &state, 0);
	receive(state.io.ready[0], 'S');
	EXPECT(fcntl(state.data[0], F_GETFD), 0);
	int flags = fcntl(state.data[0], F_GETFL);
	SYSTEM(flags);
	CHECK(flags & O_NONBLOCK);
	send_byte(state.data[1], 'P');
	send_byte(state.io.release[1], 'R');
	reap(child, UNSHARE_STATUS);
	EXPECT(fcntl(state.data[1], F_GETFD), 0);
	SYSTEM(close(state.data[0]));
	SYSTEM(close(state.data[1]));
	SYSTEM(close(state.io.ready[0]));
	SYSTEM(close(state.io.ready[1]));
	SYSTEM(close(state.io.release[0]));
	SYSTEM(close(state.io.release[1]));
}

static void split_table(void)
{
	check_split(0);
	step(1, "unshare kept the child's close and FD_CLOEXEC private while O_NONBLOCK remained shared");
	check_split(1);
	step(2, "close_range with CLOSE_RANGE_UNSHARE closed only the child's writer and left the parent able to write");
}

struct exec_case {
	struct exchange io;
	int data[2];
	char ready[16];
	char release[16];
	char reader[16];
	char writer[16];
};

static void format_fd(char *buffer, size_t size, int fd)
{
	int length = snprintf(buffer, size, "%d", fd);
	CHECK(length > 0 && (size_t)length < size);
}

static int descriptor(const char *text)
{
	char *end;
	long fd = strtol(text, &end, 10);
	CHECK(end != text && *end == '\0' && fd >= 0 && fd <= INT_MAX);
	return (int)fd;
}

static int exec_child(void *opaque)
{
	struct exec_case *state = opaque;
	SYSTEM(fcntl(state->data[1], F_SETFD, FD_CLOEXEC));
	send_byte(state->io.ready[1], 'B');
	receive(state->io.release[0], 'E');
	char *args[] = { "pthread", "--after-fdshare-exec", state->ready, state->release,
			 state->reader, state->writer, NULL };
	SYSTEM(execve("/proc/self/exe", args, environ));
	return 1;
}

static int after_exec(char **argv)
{
	alarm(WAIT_SECONDS * 2);
	expect_closed(descriptor(argv[5]));
	int reader = descriptor(argv[4]);
	EXPECT(fcntl(reader, F_GETFD), 0);
	SYSTEM(close(reader));
	send_byte(descriptor(argv[2]), 'A');
	receive(descriptor(argv[3]), 'R');
	return EXEC_STATUS;
}

static void exec_split(void)
{
	struct exec_case state;
	SYSTEM(pipe(state.data));
	open_exchange(&state.io);
	format_fd(state.ready, sizeof(state.ready), state.io.ready[1]);
	format_fd(state.release, sizeof(state.release), state.io.release[0]);
	format_fd(state.reader, sizeof(state.reader), state.data[0]);
	format_fd(state.writer, sizeof(state.writer), state.data[1]);
	pid_t child = start(exec_child, &state, 0);
	receive(state.io.ready[0], 'B');
	EXPECT(fcntl(state.data[1], F_GETFD), FD_CLOEXEC);
	send_byte(state.io.release[1], 'E');
	receive(state.io.ready[0], 'A');
	expect_live(child);
	EXPECT(fcntl(state.data[1], F_GETFD), FD_CLOEXEC);
	EXPECT(fcntl(state.data[0], F_GETFD), 0);
	send_byte(state.data[1], 'P');
	receive(state.data[0], 'P');
	send_byte(state.io.release[1], 'R');
	reap(child, EXEC_STATUS);
	step(1, "exec closed the marked writer in the replacement and both parent descriptors stayed open");
	step(2, "parent exchanged data on its pipe after the replacement closed its surviving reader");
}

struct failed_case {
	struct exchange io;
	int data[2];
	char path[sizeof("./keruba-fdshare.XXXXXX")];
};

static int failed_child(void *opaque)
{
	struct failed_case *state = opaque;
	char *args[] = { state->path, NULL };
	EXPECT(execve(state->path, args, environ), -1);
	EXPECT(errno, ENOEXEC);
	EXPECT(fcntl(state->data[1], F_GETFD), FD_CLOEXEC);
	SYSTEM(fcntl(state->data[1], F_SETFD, 0));
	send_byte(state->data[1], 'F');
	send_byte(state->io.ready[1], 'F');
	receive(state->io.release[0], 'R');
	expect_closed(state->data[1]);
	return FAILED_STATUS;
}

static void failed_exec(void)
{
	struct failed_case state = { .path = "./keruba-fdshare.XXXXXX" };
	static const char invalid_image[] = "invalid executable\n";
	int invalid = mkstemp(state.path);
	SYSTEM(invalid);
	SYSTEM(fchmod(invalid, 0700));
	EXPECT(write(invalid, invalid_image, sizeof(invalid_image) - 1), sizeof(invalid_image) - 1);
	SYSTEM(close(invalid));

	SYSTEM(pipe(state.data));
	open_exchange(&state.io);
	SYSTEM(fcntl(state.data[1], F_SETFD, FD_CLOEXEC));
	pid_t child = start(failed_child, &state, 0);
	receive(state.io.ready[0], 'F');
	SYSTEM(unlink(state.path));
	EXPECT(fcntl(state.data[1], F_GETFD), 0);
	receive(state.data[0], 'F');
	SYSTEM(close(state.data[1]));
	send_byte(state.io.release[1], 'R');
	reap(child, FAILED_STATUS);
	step(1, "exec returned ENOEXEC and left the marked writer usable in the child");
	step(2, "parent saw the child's flag change and the child saw the parent's close");
}

// With CLONE_VM the callback shares libc TLS with its parent.
static long raw_syscall(long number, long first, long second, long third, long fourth, long fifth)
{
#if defined(__aarch64__)
	register long syscall_number __asm__("x8") = number;
	register long result __asm__("x0") = first;
	register long arg2 __asm__("x1") = second;
	register long arg3 __asm__("x2") = third;
	register long arg4 __asm__("x3") = fourth;
	register long arg5 __asm__("x4") = fifth;
	__asm__ volatile("svc 0" : "+r"(result)
			 : "r"(syscall_number), "r"(arg2), "r"(arg3), "r"(arg4), "r"(arg5)
			 : "cc", "memory");
	return result;
#elif defined(__x86_64__)
	register long arg4 __asm__("r10") = fourth;
	register long arg5 __asm__("r8") = fifth;
	long result;
	__asm__ volatile("syscall" : "=a"(result)
			 : "0"(number), "D"(first), "S"(second), "d"(third), "r"(arg4), "r"(arg5)
			 : "rcx", "r11", "cc", "memory");
	return result;
#else
#error This probe supports Linux aarch64 and x86_64.
#endif
}

struct lifetime_case {
	struct exchange io;
	int data[2];
	int word;
};

static int last_holder(void *opaque)
{
	struct lifetime_case *state = opaque;
	if (raw_syscall(SYS_fcntl, state->data[1], F_SETFD, FD_CLOEXEC, 0, 0) != 0)
		return 61;
	__atomic_store_n(&state->word, 'C', __ATOMIC_RELEASE);
	if (raw_syscall(SYS_write, state->io.ready[1], (long)"C", 1, 0, 0) != 1)
		return 62;

	struct pollfd ready = { .fd = state->io.release[0], .events = POLLIN };
	struct timespec timeout = { .tv_sec = WAIT_SECONDS };
	char byte;
	if (raw_syscall(SYS_ppoll, (long)&ready, 1, (long)&timeout, 0, 0) != 1
	    || !(ready.revents & POLLIN)
	    || raw_syscall(SYS_read, ready.fd, (long)&byte, 1, 0, 0) != 1 || byte != 'R'
	    || __atomic_load_n(&state->word, __ATOMIC_ACQUIRE) != 'X')
		return 63;
	return raw_syscall(SYS_write, state->data[1], (long)"W", 1, 0, 0) == 1 ? 0 : 64;
}

static void table_lifetime(void)
{
	struct lifetime_case state = { .word = 'P' };
	SYSTEM(pipe2(state.data, O_NONBLOCK));
	open_exchange(&state.io);
	pid_t parent = fork();
	SYSTEM(parent);
	if (parent == 0) {
		SYSTEM(close(state.data[0]));
		SYSTEM(close(state.io.release[1]));
		pid_t child = start(last_holder, &state, CLONE_VM);
		receive(state.io.ready[0], 'C');
		expect_live(child);
		EXPECT(__atomic_load_n(&state.word, __ATOMIC_ACQUIRE), 'C');
		EXPECT(fcntl(state.data[1], F_GETFD), FD_CLOEXEC);
		__atomic_store_n(&state.word, 'X', __ATOMIC_RELEASE);
		_Exit(76);
	}

	SYSTEM(close(state.data[1]));
	SYSTEM(close(state.io.release[0]));
	reap(parent, 76);
	char byte;
	EXPECT(read(state.data[0], &byte, 1), -1);
	EXPECT(errno, EAGAIN);
	send_byte(state.io.release[1], 'R');
	receive(state.data[0], 'W');
	wait_readable(state.data[0]);
	EXPECT(read(state.data[0], &byte, 1), 0);
	step(1, "parent observed the CLONE_VM child's memory and descriptor flag changes while the child was live");
	step(2, "child retained the writer after parent exit, wrote W and released the last writer on exit");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "fdshare-table", shared_table },
	{ "fdshare-limits", independent_limits },
	{ "fdshare-unshare", split_table },
	{ "fdshare-exec", exec_split },
	{ "fdshare-exec-failure", failed_exec },
	{ "fdshare-lifetime", table_lifetime },
};

int main(int argc, char **argv)
{
	if (argc == 6 && strcmp(argv[1], "--after-fdshare-exec") == 0) {
		case_id = 4;
		return after_exec(argv);
	}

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
			alarm(WAIT_SECONDS * 2);
			test->run();
			alarm(0);
			printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, test->name);
			return 0;
		}
	}
	fprintf(stderr, "Usage: %s --list | 01..%02u\n", argv[0], count);
	return 2;
}
