// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <pthread.h>
#include <sched.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

enum { WAIT_SECONDS = 10, STACK_BYTES = 128 * 1024, CHILD_STATUS = 74 };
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

static int new_file(void)
{
	int fd = memfd_create("keruba-thread-locks", MFD_CLOEXEC);
	SYSTEM(fd);
	EXPECT(write(fd, "x", 1), 1);
	return fd;
}

static struct flock record(short type)
{
	return (struct flock){ .l_type = type, .l_whence = SEEK_SET, .l_start = 0, .l_len = 1 };
}

static void set_lock(int fd, short type)
{
	struct flock lock = record(type);
	EXPECT(fcntl(fd, F_SETLK, &lock), 0);
}

static void expect_conflict(int fd)
{
	struct flock lock = record(F_WRLCK);
	EXPECT(fcntl(fd, F_SETLK, &lock), -1);
	CHECK(errno == EAGAIN || errno == EACCES);
}

static void expect_lock(int fd, pid_t owner)
{
	struct flock lock = record(F_WRLCK);
	EXPECT(fcntl(fd, F_GETLK, &lock), 0);
	EXPECT(lock.l_type, owner ? F_WRLCK : F_UNLCK);
	if (owner) {
		EXPECT(lock.l_pid, owner);
		EXPECT(lock.l_whence, SEEK_SET);
		EXPECT(lock.l_start, 0);
		EXPECT(lock.l_len, 1);
	}
}

static void reap(pid_t child)
{
	int status;
	EXPECT(waitpid(child, &status, 0), child);
	CHECK(WIFEXITED(status));
	EXPECT(WEXITSTATUS(status), CHILD_STATUS);
}

static pid_t start(int (*routine)(void *), void *data)
{
	pid_t child = clone(routine, child_stack + sizeof(child_stack), CLONE_FILES | SIGCHLD, data);
	SYSTEM(child);
	CHECK(child > 0 && child != getpid());
	return child;
}

// The observer inherits the same open file description through a separate
// table. Keep the post-fork path async-signal-safe for the pthread case.
static void observe(int fd, pid_t owner)
{
	pid_t parent = getpid();
	pid_t observer = fork();
	SYSTEM(observer);
	if (observer == 0) {
		struct flock lock = record(F_WRLCK);
		if (getpid() == parent || fcntl(fd, F_GETLK, &lock) != 0)
			_Exit(41);
		if (lock.l_type != (owner ? F_WRLCK : F_UNLCK))
			_Exit(42);
		if (owner && (lock.l_pid != owner || lock.l_whence != SEEK_SET ||
			      lock.l_start != 0 || lock.l_len != 1))
			_Exit(43);
		lock = record(F_WRLCK);
		int result = fcntl(fd, F_SETLK, &lock);
		if (owner && (result != -1 || (errno != EAGAIN && errno != EACCES)))
			_Exit(44);
		if (!owner && result != 0)
			_Exit(45);
		_Exit(CHILD_STATUS);
	}
	reap(observer);
}

struct exchange {
	int ready[2];
	int resume[2];
};

static void open_exchange(struct exchange *io)
{
	SYSTEM(pipe2(io->ready, O_NONBLOCK | O_CLOEXEC));
	SYSTEM(pipe2(io->resume, O_NONBLOCK | O_CLOEXEC));
}

static void close_exchange(const struct exchange *io)
{
	SYSTEM(close(io->ready[0]));
	SYSTEM(close(io->ready[1]));
	SYSTEM(close(io->resume[0]));
	SYSTEM(close(io->resume[1]));
}

static void send(int fd, char message)
{
	EXPECT(write(fd, &message, 1), 1);
}

static void receive(int fd, char expected)
{
	struct pollfd ready = { .fd = fd, .events = POLLIN };
	EXPECT(poll(&ready, 1, WAIT_SECONDS * 1000), 1);
	CHECK(ready.revents & POLLIN);
	char message;
	EXPECT(read(fd, &message, 1), 1);
	EXPECT(message, expected);
}

struct lock_case {
	struct exchange io;
	int fd;
	int alias;
	pid_t parent;
};

static int shared_worker(void *opaque)
{
	const struct lock_case *state = opaque;
	CHECK(getpid() != state->parent);
	EXPECT(getppid(), state->parent);
	expect_lock(state->fd, 0);
	set_lock(state->fd, F_UNLCK);
	send(state->io.ready[1], 'U');
	receive(state->io.resume[0], 'W');
	set_lock(state->fd, F_WRLCK);
	send(state->io.ready[1], 'W');
	receive(state->io.resume[0], 'X');
	return CHILD_STATUS;
}

static void shared_owner(void)
{
	struct lock_case state = { .fd = new_file(), .parent = getpid() };
	open_exchange(&state.io);
	set_lock(state.fd, F_WRLCK);
	observe(state.fd, state.parent);
	pid_t child = start(shared_worker, &state);
	receive(state.io.ready[0], 'U');
	observe(state.fd, 0);
	step(1, "observer saw the parent PID, then the shared child unlocked the byte");
	send(state.io.resume[1], 'W');
	receive(state.io.ready[0], 'W');
	observe(state.fd, child);
	expect_lock(state.fd, 0);
	set_lock(state.fd, F_UNLCK);
	observe(state.fd, 0);
	send(state.io.resume[1], 'X');
	reap(child);
	step(2, "observer saw the child PID, then the parent unlocked the byte");
	close_exchange(&state.io);
	SYSTEM(close(state.fd));
}

static int exit_worker(void *opaque)
{
	const int fd = *(const int *)opaque;
	expect_lock(fd, 0);
	return CHILD_STATUS;
}

static void final_table_exit(void)
{
	int fd = new_file();
	struct exchange io;
	open_exchange(&io);
	pid_t owner = fork();
	SYSTEM(owner);
	if (owner == 0) {
		alarm(WAIT_SECONDS * 2);
		set_lock(fd, F_WRLCK);
		reap(start(exit_worker, &fd));
		send(io.ready[1], 'E');
		receive(io.resume[0], 'X');
		// Let the last task using the owner table exit with the descriptor open.
		_Exit(CHILD_STATUS);
	}
	receive(io.ready[0], 'E');
	expect_lock(fd, owner);
	expect_conflict(fd);
	step(1, "observer saw the owner PID and a conflict after its shared child exited");
	send(io.resume[1], 'X');
	reap(owner);
	expect_lock(fd, 0);
	set_lock(fd, F_WRLCK);
	step(2, "observer acquired the byte after the last user of the owner table exited");
	close_exchange(&io);
	SYSTEM(close(fd));
}

static int close_worker(void *opaque)
{
	const struct lock_case *state = opaque;
	SYSTEM(close(state->alias));
	send(state->io.ready[1], 'C');
	receive(state->io.resume[0], 'X');
	return CHILD_STATUS;
}

static void shared_close(void)
{
	struct lock_case state = { .fd = new_file() };
	state.alias = dup(state.fd);
	SYSTEM(state.alias);
	open_exchange(&state.io);
	set_lock(state.fd, F_WRLCK);
	observe(state.fd, getpid());
	pid_t child = start(close_worker, &state);
	receive(state.io.ready[0], 'C');
	EXPECT(fcntl(state.alias, F_GETFD), -1);
	EXPECT(errno, EBADF);
	EXPECT(fcntl(state.fd, F_GETFD), FD_CLOEXEC);
	observe(state.fd, 0);
	send(state.io.resume[1], 'X');
	reap(child);
	step(1, "shared child closed an alias and released the lock while the original descriptor stayed open");
	close_exchange(&state.io);
	SYSTEM(close(state.fd));
}

static int unshare_worker(void *opaque)
{
	const struct lock_case *state = opaque;
	expect_lock(state->fd, 0);
	SYSTEM(unshare(CLONE_FILES));
	expect_lock(state->fd, state->parent);
	expect_conflict(state->fd);
	set_lock(state->fd, F_UNLCK);
	SYSTEM(close(state->fd));
	return CHILD_STATUS;
}

static void unshare_owner(void)
{
	struct lock_case state = { .fd = new_file(), .parent = getpid() };
	set_lock(state.fd, F_WRLCK);
	reap(start(unshare_worker, &state));
	EXPECT(fcntl(state.fd, F_GETFD), FD_CLOEXEC);
	observe(state.fd, state.parent);
	step(1, "after unshare the child saw the parent PID and a conflict, then unlocked and closed its copy");
	step(2, "observer still saw the parent lock and the parent kept its descriptor");
	SYSTEM(close(state.fd));
}

static void *private_worker(void *opaque)
{
	const struct lock_case *state = opaque;
	EXPECT(getpid(), state->parent);
	expect_lock(state->fd, 0);
	SYSTEM(close_range((unsigned)state->alias, (unsigned)state->alias, CLOSE_RANGE_UNSHARE));
	EXPECT(fcntl(state->alias, F_GETFD), -1);
	EXPECT(errno, EBADF);
	expect_lock(state->fd, state->parent);
	expect_conflict(state->fd);
	set_lock(state->fd, F_UNLCK);
	send(state->io.ready[1], 'C');
	receive(state->io.resume[0], 'W');
	set_lock(state->fd, F_WRLCK);
	send(state->io.ready[1], 'W');
	receive(state->io.resume[0], 'X');
	SYSTEM(close(state->fd));
	return opaque;
}

static void private_pthread(void)
{
	struct lock_case state = { .fd = new_file(), .parent = getpid() };
	state.alias = dup(state.fd);
	SYSTEM(state.alias);
	open_exchange(&state.io);
	set_lock(state.fd, F_WRLCK);
	pthread_attr_t attr;
	pthread_t worker;
	EXPECT(pthread_attr_init(&attr), 0);
	EXPECT(pthread_attr_setstacksize(&attr, STACK_BYTES), 0);
	EXPECT(pthread_create(&worker, &attr, private_worker, &state), 0);
	EXPECT(pthread_attr_destroy(&attr), 0);

	receive(state.io.ready[0], 'C');
	EXPECT(fcntl(state.alias, F_GETFD), 0);
	observe(state.fd, state.parent);
	step(1, "private pthread saw a conflict with the leader PID and its alias close left the leader lock held");
	set_lock(state.fd, F_UNLCK);
	send(state.io.resume[1], 'W');
	receive(state.io.ready[0], 'W');
	SYSTEM(close(state.alias));
	expect_lock(state.fd, state.parent);
	expect_conflict(state.fd);
	observe(state.fd, state.parent);
	step(2, "leader and observer saw the private pthread lock with the process PID after the leader closed its alias");
	send(state.io.resume[1], 'X');
	void *result;
	EXPECT(pthread_join(worker, &result), 0);
	CHECK(result == &state);
	observe(state.fd, 0);
	step(3, "observer acquired the byte after the private pthread closed its descriptor");
	close_exchange(&state.io);
	SYSTEM(close(state.fd));
}

static void change_range(int fd, short type, off_t start, off_t length)
{
	struct flock lock = record(type);
	lock.l_start = start;
	lock.l_len = length;
	EXPECT(fcntl(fd, F_SETLK, &lock), 0);
}

static int claim_first(void *data)
{
	change_range(*(const int *)data, F_WRLCK, 0, 2);
	return CHILD_STATUS;
}

static void check_range(int fd, short type, off_t start, off_t length, pid_t pid)
{
	struct flock lock = record(F_WRLCK);
	lock.l_start = start;
	if (fcntl(fd, F_GETLK, &lock) != 0 || lock.l_type != type ||
	    lock.l_whence != SEEK_SET || lock.l_start != start ||
	    lock.l_len != length || lock.l_pid != pid)
		_Exit(46);
}

static void joined_ranges(void)
{
	int fd = new_file();
	pid_t parent = getpid();
	change_range(fd, F_WRLCK, 4, 3);
	pid_t child = start(claim_first, &fd);
	reap(child);
	change_range(fd, F_WRLCK, 2, 2);
	pid_t observer = fork();
	SYSTEM(observer);
	if (observer == 0) {
		check_range(fd, F_WRLCK, 0, 7, child);
		_Exit(CHILD_STATUS);
	}
	reap(observer);
	step(1, "joining the two write locks kept the leftmost holder PID after the child exited");

	change_range(fd, F_RDLCK, 2, 2);
	observer = fork();
	SYSTEM(observer);
	if (observer == 0) {
		check_range(fd, F_WRLCK, 0, 2, child);
		check_range(fd, F_RDLCK, 2, 2, parent);
		check_range(fd, F_WRLCK, 4, 3, child);
		_Exit(CHILD_STATUS);
	}
	reap(observer);
	step(2, "a read lock split the write range and both outside pieces kept the child PID");
	SYSTEM(close(fd));
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "locks-shared", shared_owner },
	{ "locks-exit", final_table_exit },
	{ "locks-close", shared_close },
	{ "locks-unshare", unshare_owner },
	{ "locks-pthread", private_pthread },
	{ "locks-ranges", joined_ranges },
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
		alarm(WAIT_SECONDS * 2);
		test->run();
		alarm(0);
		printf("KERUBA-PTHREAD %02u PASS %s\n", case_id, test->name);
		return 0;
	}
	fprintf(stderr, "Usage: %s --list | 01..%02u\n", argv[0], count);
	return 2;
}
