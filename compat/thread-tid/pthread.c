// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <linux/futex.h>
#include <sched.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

enum { WAIT_SECONDS = 10, STACK_BYTES = 128 * 1024, MARKER = 0x12345678 };
enum { EXIT_FORK = 74, EXIT_EXEC = 75, EXIT_REGISTER_FAILED = 76, EXIT_EXEC_FAILED = 77 };
static unsigned case_id;

static _Noreturn void fail(unsigned line, const char *operation, long value, int error)
{
	dprintf(STDERR_FILENO, "KERUBA-PTHREAD %02u FAIL line=%u value=%ld errno=%d %s\n",
		case_id, line, value, error, operation);
	_exit(1);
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

struct shared_words {
	int tid;
	int release;
	int worker_tid;
	bool register_explicitly;
};

static struct shared_words *shared_words(void)
{
	struct shared_words *words = mmap(NULL, sizeof(*words), PROT_READ | PROT_WRITE,
					 MAP_SHARED | MAP_ANONYMOUS, -1, 0);
	CHECK(words != MAP_FAILED);
	return words;
}

static void step(unsigned number, const char *message)
{
	printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message);
}

static void fork_and_wait(bool exec_child)
{
	struct shared_words *words = shared_words();
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		if (syscall(SYS_set_tid_address, &words->tid) != getpid())
			_exit(EXIT_REGISTER_FAILED);
		__atomic_store_n(&words->tid, MARKER, __ATOMIC_RELEASE);
		if (exec_child) {
			execl("/proc/self/exe", "pthread", "--tid-after-exec", (char *)NULL);
			_exit(EXIT_EXEC_FAILED);
		}
		_exit(EXIT_FORK);
	}

	int status;
	pid_t waited;
	do {
		waited = waitpid(child, &status, 0);
	} while (waited == -1 && errno == EINTR);
	EXPECT(waited, child);
	CHECK(WIFEXITED(status));
	EXPECT(WEXITSTATUS(status), exec_child ? EXIT_EXEC : EXIT_FORK);
	EXPECT(__atomic_load_n(&words->tid, __ATOMIC_ACQUIRE), MARKER);
	SYSTEM(munmap(words, sizeof(*words)));
}

static void fork_exit(void)
{
	fork_and_wait(false);
	step(1, "fork child registered a marker and exited 74, parent saw the marker preserved");
}

static void fork_exec(void)
{
	fork_and_wait(true);
	step(1, "fork child registered a marker and execed itself, parent saw exit 75 and the marker preserved");
}

// clone() leaves the parent's TLS in place. Use raw syscalls in the callback
// so even a failed call cannot touch libc's errno or any other TLS state.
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

static int worker(void *opaque)
{
	struct shared_words *words = opaque;
	const struct timespec timeout = { .tv_sec = WAIT_SECONDS };
	while (!__atomic_load_n(&words->release, __ATOMIC_ACQUIRE)) {
		long result = raw_syscall(SYS_futex, (long)&words->release, FUTEX_WAIT, 0, (long)&timeout, 0);
		if (result != 0 && result != -EAGAIN && result != -EINTR)
			return 1;
	}
	long tid = words->register_explicitly
		? raw_syscall(SYS_set_tid_address, (long)&words->tid, 0, 0, 0, 0)
		: raw_syscall(SYS_gettid, 0, 0, 0, 0, 0);
	__atomic_store_n(&words->worker_tid, tid, __ATOMIC_RELEASE);
	// The glibc clone trampoline exits just this thread when the callback returns.
	return 0;
}

static void wait_clear(int *word, int expected)
{
	struct timespec deadline;
	SYSTEM(clock_gettime(CLOCK_MONOTONIC, &deadline));
	deadline.tv_sec += WAIT_SECONDS;
	for (;;) {
		struct timespec now;
		SYSTEM(clock_gettime(CLOCK_MONOTONIC, &now));
		struct timespec remaining = {
			.tv_sec = deadline.tv_sec - now.tv_sec,
			.tv_nsec = deadline.tv_nsec - now.tv_nsec,
		};
		if (remaining.tv_nsec < 0) {
			--remaining.tv_sec;
			remaining.tv_nsec += 1000000000L;
		}
		if (remaining.tv_sec < 0)
			fail(__LINE__, "waiting for exit to clear the TID word",
			     __atomic_load_n(word, __ATOMIC_ACQUIRE), ETIMEDOUT);
		long result = syscall(SYS_futex, word, FUTEX_WAIT, expected, &remaining, NULL, 0);
		if (result == -1 && errno != EAGAIN && errno != EINTR)
			fail(__LINE__, "FUTEX_WAIT for exit to clear the TID word", result, errno);
		int observed = __atomic_load_n(word, __ATOMIC_ACQUIRE);
		if (observed == 0)
			return;
		EXPECT(observed, expected);
	}
}

static void thread_exit(bool register_explicitly)
{
	static _Alignas(16) unsigned char stack[STACK_BYTES];
	struct shared_words *words = shared_words();
	words->register_explicitly = register_explicitly;
	words->tid = register_explicitly ? MARKER : 0;
	int flags = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD;
	if (!register_explicitly)
		flags |= CLONE_PARENT_SETTID | CLONE_CHILD_CLEARTID;
	int tid = clone(worker, stack + sizeof(stack), flags, words,
			&words->tid, (void *)NULL, &words->tid);
	CHECK(tid > 0 && tid != getpid());
	int expected = register_explicitly ? MARKER : tid;
	EXPECT(__atomic_load_n(&words->tid, __ATOMIC_ACQUIRE), expected);
	if (!register_explicitly)
		step(1, "CLONE_PARENT_SETTID published the live worker TID");

	__atomic_store_n(&words->release, 1, __ATOMIC_RELEASE);
	SYSTEM(syscall(SYS_futex, &words->release, FUTEX_WAKE, 1, NULL, NULL, 0));
	wait_clear(&words->tid, expected);
	EXPECT(__atomic_load_n(&words->worker_tid, __ATOMIC_ACQUIRE), tid);
	// Keep the worker stack and shared mapping live through process exit.
}

static void clone_tid(void)
{
	thread_exit(false);
	step(2, "CLONE_CHILD_CLEARTID cleared the word on worker exit");
}

static void set_tid(void)
{
	thread_exit(true);
	step(1, "set_tid_address returned the worker TID and its exit cleared the word");
}

// Transferring a real waiter makes the wake observable even though the
// word on this shared, read-only page must keep its original value.
static int move_waiter(void *opaque)
{
	struct shared_words *words = opaque;
	for (;;) {
		long moved = raw_syscall(SYS_futex, (long)&words->release, FUTEX_REQUEUE,
					 0, 1, (long)&words->tid);
		if (moved != 0)
			return moved != 1;
		raw_syscall(SYS_sched_yield, 0, 0, 0, 0, 0);
	}
}

static void read_only_tid(void)
{
	static _Alignas(16) unsigned char stack[STACK_BYTES];
	struct shared_words *words = shared_words();
	words->tid = MARKER;
	SYSTEM(mprotect(words, sizeof(*words), PROT_READ));
	int flags = CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD
		| CLONE_CHILD_CLEARTID;
	int tid = clone(move_waiter, stack + sizeof(stack), flags, words,
			(void *)NULL, (void *)NULL, &words->tid);
	CHECK(tid > 0 && tid != getpid());
	const struct timespec timeout = { .tv_sec = WAIT_SECONDS };
	EXPECT(syscall(SYS_futex, &words->release, FUTEX_WAIT, 0, &timeout, NULL, 0), 0);
	EXPECT(__atomic_load_n(&words->tid, __ATOMIC_ACQUIRE), MARKER);
	step(1, "worker exit woke a requeued waiter and preserved the read-only shared word");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "tid-fork", fork_exit },
	{ "tid-exec", fork_exec },
	{ "tid-clone", clone_tid },
	{ "tid-set", set_tid },
	{ "tid-readonly", read_only_tid },
};

int main(int argc, char **argv)
{
	if (argc == 2 && strcmp(argv[1], "--tid-after-exec") == 0)
		_exit(EXIT_EXEC);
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
