// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <poll.h>
#include <sched.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { WAIT_SECONDS = 10, STACK_BYTES = 128 * 1024, ALT_BYTES = 64 * 1024 };
enum {
	IDENTITY_STATUS = 71, FILES_STATUS, CLEAR_TID_STATUS,
	PRIVATE_FUTEX_STATUS, EXEC_STATUS, ALTSTACK_STATUS,
};
static const uintptr_t exec_address = 0x22000000;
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

static pid_t start(int (*routine)(void *), void *data, int flags, int *tid)
{
	pid_t child = clone(routine, child_stack + sizeof(child_stack), CLONE_VM | SIGCHLD | flags,
			    data, tid, (void *)NULL, tid);
	SYSTEM(child);
	CHECK(child > 0);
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

// The callback shares the parent's TLS. Raw syscalls leave libc's errno alone.
static long raw_syscall(long number, long arg1, long arg2, long arg3, long arg4, long arg5)
{
#if defined(__aarch64__)
	register long syscall_number __asm__("x8") = number;
	register long result __asm__("x0") = arg1;
	register long second __asm__("x1") = arg2;
	register long third __asm__("x2") = arg3;
	register long fourth __asm__("x3") = arg4;
	register long fifth __asm__("x4") = arg5;
	__asm__ volatile("svc 0" : "+r"(result)
			 : "r"(syscall_number), "r"(second), "r"(third), "r"(fourth), "r"(fifth)
			 : "cc", "memory");
	return result;
#elif defined(__x86_64__)
	register long fourth __asm__("r10") = arg4;
	register long fifth __asm__("r8") = arg5;
	long result;
	__asm__ volatile("syscall" : "=a"(result)
			 : "0"(number), "D"(arg1), "S"(arg2), "d"(arg3), "r"(fourth), "r"(fifth)
			 : "rcx", "r11", "cc", "memory");
	return result;
#else
#error This probe supports Linux aarch64 and x86_64.
#endif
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

static void close_exchange(const struct exchange *io)
{
	SYSTEM(close(io->ready[0]));
	SYSTEM(close(io->ready[1]));
	SYSTEM(close(io->release[0]));
	SYSTEM(close(io->release[1]));
}

static void receive(int fd, char expected)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	EXPECT(poll(&ready, 1, WAIT_SECONDS * 1000), 1);
	CHECK(ready.revents & POLLIN);
	unsigned char byte;
	EXPECT(read(fd, &byte, 1), 1);
	EXPECT(byte, expected);
}

static bool child_send(int fd, char byte)
{
	return raw_syscall(SYS_write, fd, (long)&byte, 1, 0, 0) == 1;
}

static bool child_receive(int fd, char expected)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	struct timespec timeout = { .tv_sec = WAIT_SECONDS };
	char byte;
	return raw_syscall(SYS_ppoll, (long)&ready, 1, (long)&timeout, 0, 0) == 1
		&& (ready.revents & POLLIN)
		&& raw_syscall(SYS_read, fd, (long)&byte, 1, 0, 0) == 1
		&& byte == expected;
}

struct identity {
	struct exchange io;
	int marker;
	long pid;
	long tid;
	long ppid;
	uintptr_t stack_address;
};

static int identity_child(void *opaque)
{
	struct identity *state = opaque;
	char local = 0;
	state->stack_address = (uintptr_t)&local;
	state->pid = raw_syscall(SYS_getpid, 0, 0, 0, 0, 0);
	state->tid = raw_syscall(SYS_gettid, 0, 0, 0, 0, 0);
	state->ppid = raw_syscall(SYS_getppid, 0, 0, 0, 0, 0);
	if (__atomic_load_n(&state->marker, __ATOMIC_ACQUIRE) != 'P')
		return 11;
	__atomic_store_n(&state->marker, 'C', __ATOMIC_RELEASE);
	if (!child_send(state->io.ready[1], 'C') || !child_receive(state->io.release[0], 'R'))
		return 12;
	if (__atomic_load_n(&state->marker, __ATOMIC_ACQUIRE) != 'R')
		return 13;
	__atomic_store_n(&state->marker, 'D', __ATOMIC_RELEASE);
	return IDENTITY_STATUS;
}

static void vm_identity(void)
{
	struct identity state = { .marker = 'P' };
	open_exchange(&state.io);
	pid_t parent = getpid();
	EXPECT(gettid(), parent);
	pid_t child = start(identity_child, &state, 0, NULL);
	CHECK(child != parent);
	receive(state.io.ready[0], 'C');
	EXPECT(__atomic_load_n(&state.marker, __ATOMIC_ACQUIRE), 'C');
	EXPECT(state.pid, child);
	EXPECT(state.tid, child);
	EXPECT(state.ppid, parent);
	CHECK(state.stack_address >= (uintptr_t)child_stack
	      && state.stack_address < (uintptr_t)(child_stack + sizeof(child_stack)));
	int status;
	EXPECT(waitpid(child, &status, WNOHANG), 0);
	step(1, "live child reported its own PID and TID, its parent PID and a separate stack");

	__atomic_store_n(&state.marker, 'R', __ATOMIC_RELEASE);
	EXPECT(write(state.io.release[1], "R", 1), 1);
	reap(child, IDENTITY_STATUS);
	EXPECT(__atomic_load_n(&state.marker, __ATOMIC_ACQUIRE), 'D');
	close_exchange(&state.io);
	step(2, "both processes observed writes in the shared VM and waitpid reaped status 71");
}

static int files_child(void *opaque)
{
	int fd = *(const int *)opaque;
	if (raw_syscall(SYS_fcntl, fd, F_GETFD, 0, 0, 0) != 0
	    || raw_syscall(SYS_fcntl, fd, F_SETFD, FD_CLOEXEC, 0, 0) != 0
	    || raw_syscall(SYS_fcntl, fd, F_GETFD, 0, 0, 0) != FD_CLOEXEC)
		return 21;
	char byte;
	if (raw_syscall(SYS_read, fd, (long)&byte, 1, 0, 0) != 1 || byte != 'a')
		return 22;
	if (raw_syscall(SYS_close, fd, 0, 0, 0, 0) != 0
	    || raw_syscall(SYS_fcntl, fd, F_GETFD, 0, 0, 0) != -EBADF)
		return 23;
	return FILES_STATUS;
}

static void vm_files(void)
{
	const char *directory = getenv("TMPDIR");
	char path[4096];
	int length = snprintf(path, sizeof(path), "%s/keruba-thread-vm.XXXXXX",
			      directory && *directory ? directory : "/tmp");
	CHECK(length > 0 && (size_t)length < sizeof(path));
	int fd = mkstemp(path);
	SYSTEM(fd);
	SYSTEM(unlink(path));
	EXPECT(write(fd, "ab", 2), 2);
	EXPECT(lseek(fd, 0, SEEK_SET), 0);
	reap(start(files_child, &fd, 0, NULL), FILES_STATUS);
	EXPECT(fcntl(fd, F_GETFD), 0);
	EXPECT(lseek(fd, 0, SEEK_CUR), 1);
	unsigned char byte;
	EXPECT(read(fd, &byte, 1), 1);
	EXPECT(byte, 'b');
	SYSTEM(close(fd));
	step(1, "child set FD_CLOEXEC, read a and closed its copy, parent kept the descriptor and read b at offset 1");
}

// Retry until the parent has actually enrolled, with a deadline even if the
// parent never reaches FUTEX_WAIT.
static bool enrolled(int *word, int operation, int wake, int move, int *target)
{
	struct timespec deadline;
	if (raw_syscall(SYS_clock_gettime, CLOCK_MONOTONIC, (long)&deadline, 0, 0, 0) != 0)
		return false;
	deadline.tv_sec += WAIT_SECONDS;
	for (;;) {
		long result = raw_syscall(SYS_futex, (long)word, operation, wake, move, (long)target);
		if (result != 0)
			return result == 1;
		struct timespec now;
		if (raw_syscall(SYS_clock_gettime, CLOCK_MONOTONIC, (long)&now, 0, 0, 0) != 0
		    || now.tv_sec > deadline.tv_sec
		    || (now.tv_sec == deadline.tv_sec && now.tv_nsec >= deadline.tv_nsec))
			return false;
		raw_syscall(SYS_sched_yield, 0, 0, 0, 0, 0);
	}
}

struct exit_words {
	int gate;
	int tid;
};

static int clear_tid_child(void *opaque)
{
	struct exit_words *words = opaque;
	// No userspace call wakes the waiter once it moves onto the TID word.
	return enrolled(&words->gate, FUTEX_REQUEUE, 0, 1, &words->tid) ? CLEAR_TID_STATUS : 31;
}

static void vm_clear_tid(void)
{
	struct exit_words *words = mmap(NULL, sizeof(*words), PROT_READ | PROT_WRITE,
					MAP_SHARED | MAP_ANONYMOUS, -1, 0);
	CHECK(words != MAP_FAILED);
	pid_t child = start(clear_tid_child, words, CLONE_PARENT_SETTID | CLONE_CHILD_CLEARTID,
			    &words->tid);
	EXPECT(__atomic_load_n(&words->tid, __ATOMIC_ACQUIRE), child);
	// Keep serial I/O out of the interval between reading the live TID and waiting.
	const struct timespec timeout = { .tv_sec = WAIT_SECONDS };
	EXPECT(syscall(SYS_futex, &words->gate, FUTEX_WAIT, 0, &timeout, NULL, 0), 0);
	reap(child, CLEAR_TID_STATUS);
	EXPECT(__atomic_load_n(&words->tid, __ATOMIC_ACQUIRE), 0);
	SYSTEM(munmap(words, sizeof(*words)));
	step(1, "CLONE_PARENT_SETTID published the separately waitable child's live TID");
	step(2, "child exit cleared the TID word and woke the requeued waiter");
}

static int private_futex_child(void *opaque)
{
	return enrolled(opaque, FUTEX_WAKE_PRIVATE, 1, 0, NULL) ? PRIVATE_FUTEX_STATUS : 41;
}

static void vm_private_futex(void)
{
	int word = 0;
	pid_t child = start(private_futex_child, &word, 0, NULL);
	const struct timespec timeout = { .tv_sec = WAIT_SECONDS };
	EXPECT(syscall(SYS_futex, &word, FUTEX_WAIT_PRIVATE, 0, &timeout, NULL, 0), 0);
	reap(child, PRIVATE_FUTEX_STATUS);
	step(1, "child's FUTEX_WAKE_PRIVATE woke the parent's queued FUTEX_WAIT_PRIVATE");
}

struct exec_state {
	struct exchange io;
	int *word;
	char ready[16];
	char release[16];
};

static int exec_child(void *opaque)
{
	struct exec_state *state = opaque;
	__atomic_store_n(state->word, 17, __ATOMIC_RELEASE);
	char *args[] = { "pthread", "--after-vm-exec", state->ready, state->release, NULL };
	raw_syscall(SYS_execve, (long)"/proc/self/exe", (long)args, (long)environ, 0, 0);
	return 51;
}

static int *exec_page(void)
{
	// This address is in the Keruba mmap arena and away from the guest image.
	void *page = mmap((void *)exec_address, sizeof(int), PROT_READ | PROT_WRITE,
			  MAP_FIXED_NOREPLACE | MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
	CHECK(page != MAP_FAILED);
	CHECK((uintptr_t)page == exec_address);
	return page;
}

static void format_fd(char *buffer, size_t size, int fd)
{
	int length = snprintf(buffer, size, "%d", fd);
	CHECK(length > 0 && (size_t)length < size);
}

static int descriptor(const char *text)
{
	char *end;
	long fd = strtol(text, &end, 10);
	CHECK(end != text && *end == '\0' && fd >= 0 && fd <= INT32_MAX);
	return (int)fd;
}

static int after_exec(const char *ready, const char *release)
{
	alarm(WAIT_SECONDS * 2);
	int *word = exec_page();
	EXPECT(__atomic_load_n(word, __ATOMIC_ACQUIRE), 0);
	__atomic_store_n(word, 31, __ATOMIC_RELEASE);
	EXPECT(write(descriptor(ready), "E", 1), 1);
	receive(descriptor(release), 'R');
	EXPECT(__atomic_load_n(word, __ATOMIC_ACQUIRE), 31);
	return EXEC_STATUS;
}

static void vm_exec(void)
{
	struct exec_state state = { .word = exec_page() };
	open_exchange(&state.io);
	format_fd(state.ready, sizeof(state.ready), state.io.ready[1]);
	format_fd(state.release, sizeof(state.release), state.io.release[0]);
	pid_t child = start(exec_child, &state, 0, NULL);
	receive(state.io.ready[0], 'E');
	int status;
	EXPECT(waitpid(child, &status, WNOHANG), 0);
	EXPECT(__atomic_load_n(state.word, __ATOMIC_ACQUIRE), 17);
	step(1, "replacement child mapped a zeroed page at the address where the parent retained the old page");

	__atomic_store_n(state.word, 23, __ATOMIC_RELEASE);
	EXPECT(write(state.io.release[1], "R", 1), 1);
	reap(child, EXEC_STATUS);
	EXPECT(__atomic_load_n(state.word, __ATOMIC_ACQUIRE), 23);
	SYSTEM(munmap(state.word, sizeof(*state.word)));
	close_exchange(&state.io);
	step(2, "both processes kept independent writes at the same address and waitpid reaped the exec child");
}

static int altstack_child(void *unused)
{
	(void)unused;
	stack_t current;
	if (raw_syscall(SYS_sigaltstack, 0, (long)&current, 0, 0, 0) != 0)
		return 61;
	return current.ss_flags == SS_DISABLE ? ALTSTACK_STATUS : 62;
}

static void vm_altstack(void)
{
	static _Alignas(16) unsigned char alternate[ALT_BYTES];
	stack_t configured = { .ss_sp = alternate, .ss_size = sizeof(alternate) };
	EXPECT(sigaltstack(&configured, NULL), 0);
	reap(start(altstack_child, NULL, 0, NULL), ALTSTACK_STATUS);

	stack_t current;
	EXPECT(sigaltstack(NULL, &current), 0);
	EXPECT(current.ss_flags, 0);
	CHECK(current.ss_sp == alternate);
	EXPECT(current.ss_size, sizeof(alternate));
	stack_t disable = { .ss_flags = SS_DISABLE };
	EXPECT(sigaltstack(&disable, NULL), 0);
	step(1, "child reported SS_DISABLE and the parent retained its alternate stack registration");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "vm-identity", vm_identity },
	{ "vm-files", vm_files },
	{ "vm-clear-tid", vm_clear_tid },
	{ "vm-private-futex", vm_private_futex },
	{ "vm-exec", vm_exec },
	{ "vm-altstack", vm_altstack },
};

int main(int argc, char **argv)
{
	if (argc == 4 && strcmp(argv[1], "--after-vm-exec") == 0) {
		case_id = 5;
		return after_exec(argv[2], argv[3]);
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
