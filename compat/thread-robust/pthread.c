// SPDX-License-Identifier: MIT
// Run one native glibc process per case under the Ubuntu Base guest runner.
#define _GNU_SOURCE
#include <errno.h>
#include <limits.h>
#include <linux/futex.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

enum child_exit {
	EXIT_POSITIVE = 81,
	EXIT_NEGATIVE,
	EXIT_OWNER_FILTER,
	EXIT_PENDING,
	EXIT_LIMIT,
	EXIT_EXEC,
};

struct positive_node {
	struct robust_list link;
	uint32_t word;
};

struct negative_node {
	uint32_t word;
	struct robust_list link;
};

struct positive_list {
	struct robust_list_head head;
	struct positive_node nodes[2];
};

struct negative_list {
	struct robust_list_head head;
	struct negative_node node;
};

struct limit_list {
	struct robust_list_head head;
	struct positive_node nodes[ROBUST_LIST_LIMIT + 1];
	struct positive_node pending;
};

#define FUTEX_OFFSET(type) ((long)offsetof(type, word) - (long)offsetof(type, link))
_Static_assert(sizeof(struct robust_list_head) == 24, "native 64-bit robust list required");
_Static_assert(FUTEX_OFFSET(struct positive_node) == 8, "expected positive offset of eight bytes");
_Static_assert(FUTEX_OFFSET(struct negative_node) == -8, "expected negative offset of eight bytes");
_Static_assert(ROBUST_LIST_LIMIT == 2048, "expected the Linux traversal limit");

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

static void *shared(size_t bytes)
{
	void *mapping = mmap(NULL, bytes, PROT_READ | PROT_WRITE,
			     MAP_SHARED | MAP_ANONYMOUS, -1, 0);
	CHECK(mapping != MAP_FAILED);
	return mapping;
}

static void step(unsigned number, const char *message)
{
	printf("KERUBA-PTHREAD %02u STEP %02u %s\n", case_id, number, message);
}

static void positive_links(struct robust_list_head *head, struct positive_node *nodes, size_t count)
{
	head->futex_offset = FUTEX_OFFSET(struct positive_node);
	head->list.next = count ? &nodes[0].link : &head->list;
	for (size_t i = 0; i < count; ++i)
		nodes[i].link.next = i + 1 < count ? &nodes[i + 1].link : &head->list;
}

static void register_list(struct robust_list_head *head)
{
	struct robust_list_head *observed = NULL;
	size_t length = 0;
	EXPECT(syscall(SYS_set_robust_list, head, sizeof(*head)), 0);
	EXPECT(syscall(SYS_get_robust_list, 0, &observed, &length), 0);
	CHECK(observed == head);
	EXPECT(length, (long)sizeof(*head));
}

static uint32_t owner_tid(void)
{
	long tid = syscall(SYS_gettid);
	CHECK(tid > 0 && tid <= FUTEX_TID_MASK);
	return (uint32_t)tid;
}

static void set_word(uint32_t *word, uint32_t value)
{
	__atomic_store_n(word, value, __ATOMIC_RELEASE);
}

static uint32_t word_value(const uint32_t *word)
{
	return __atomic_load_n(word, __ATOMIC_ACQUIRE);
}

static void reap(pid_t child, int expected)
{
	int status;
	pid_t waited;
	do {
		waited = waitpid(child, &status, 0);
	} while (waited == -1 && errno == EINTR);
	EXPECT(waited, child);
	if (!WIFEXITED(status))
		fail(__LINE__, "child did not exit normally", status, 0);
	EXPECT(WEXITSTATUS(status), expected);
}

static void robust_positive(void)
{
	struct positive_list *state = shared(sizeof(*state));
	positive_links(&state->head, state->nodes, 1);
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		set_word(&state->nodes[0].word, owner_tid());
		register_list(&state->head);
		_exit(EXIT_POSITIVE);
	}

	reap(child, EXIT_POSITIVE);
	step(1, "native registration returned the positive-offset head and 24-byte length");
	EXPECT(word_value(&state->nodes[0].word), FUTEX_OWNER_DIED);
	SYSTEM(munmap(state, sizeof(*state)));
	step(2, "child exited 81 and the owned word became OWNER_DIED");
}

static void robust_negative(void)
{
	struct negative_list *state = shared(sizeof(*state));
	state->head.list.next = &state->node.link;
	state->head.futex_offset = FUTEX_OFFSET(struct negative_node);
	state->node.link.next = &state->head.list;
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		set_word(&state->node.word, owner_tid());
		register_list(&state->head);
		_exit(EXIT_NEGATIVE);
	}

	reap(child, EXIT_NEGATIVE);
	EXPECT(word_value(&state->node.word), FUTEX_OWNER_DIED);
	SYSTEM(munmap(state, sizeof(*state)));
	step(1, "child exited 82 and the negative-offset owned word became OWNER_DIED");
}

static void robust_owner_filter(void)
{
	struct positive_list *state = shared(sizeof(*state));
	positive_links(&state->head, state->nodes, 2);
	uint32_t parent_word = owner_tid() | FUTEX_WAITERS;
	set_word(&state->nodes[1].word, parent_word);
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		set_word(&state->nodes[0].word, owner_tid() | FUTEX_WAITERS);
		register_list(&state->head);
		_exit(EXIT_OWNER_FILTER);
	}

	reap(child, EXIT_OWNER_FILTER);
	EXPECT(word_value(&state->nodes[0].word), FUTEX_OWNER_DIED | FUTEX_WAITERS);
	EXPECT(word_value(&state->nodes[1].word), parent_word);
	SYSTEM(munmap(state, sizeof(*state)));
	step(1, "child exited 83, its owned word kept WAITERS with OWNER_DIED and the parent's word was unchanged");
}

static void pending_exit(bool linked)
{
	struct positive_list *state = shared(sizeof(*state));
	positive_links(&state->head, state->nodes, linked ? 2 : 0);
	state->head.list_op_pending = &state->nodes[0].link;
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		uint32_t tid = owner_tid();
		set_word(&state->nodes[0].word, tid);
		if (linked)
			set_word(&state->nodes[1].word, tid);
		register_list(&state->head);
		_exit(EXIT_PENDING);
	}

	reap(child, EXIT_PENDING);
	EXPECT(word_value(&state->nodes[0].word), FUTEX_OWNER_DIED);
	if (linked)
		EXPECT(word_value(&state->nodes[1].word), FUTEX_OWNER_DIED);
	SYSTEM(munmap(state, sizeof(*state)));
}

static void robust_pending(void)
{
	pending_exit(false);
	step(1, "child exited 84 and the unlinked pending word became OWNER_DIED");
	pending_exit(true);
	step(2, "child exited 84 and both the linked pending word and its successor became OWNER_DIED");
}

static void robust_limit(void)
{
	struct limit_list *state = shared(sizeof(*state));
	positive_links(&state->head, state->nodes, ROBUST_LIST_LIMIT + 1);
	state->head.list_op_pending = &state->pending.link;
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		uint32_t tid = owner_tid();
		CHECK(tid == (uint32_t)getpid());
		for (size_t i = 0; i <= ROBUST_LIST_LIMIT; ++i)
			set_word(&state->nodes[i].word, tid);
		set_word(&state->pending.word, tid);
		register_list(&state->head);
		_exit(EXIT_LIMIT);
	}

	reap(child, EXIT_LIMIT);
	for (size_t i = 0; i < ROBUST_LIST_LIMIT; ++i) {
		if (word_value(&state->nodes[i].word) != FUTEX_OWNER_DIED)
			fail(__LINE__, "list node did not become OWNER_DIED", (long)i + 1, 0);
	}
	EXPECT(word_value(&state->nodes[ROBUST_LIST_LIMIT].word), child);
	step(1, "child exited 85, nodes 1 through 2048 became OWNER_DIED and node 2049 kept its owner");
	EXPECT(word_value(&state->pending.word), FUTEX_OWNER_DIED);
	SYSTEM(munmap(state, sizeof(*state)));
	step(2, "unlinked pending word also became OWNER_DIED at the traversal limit");
}

static void send_byte(int fd, char byte)
{
	ssize_t count;
	do {
		count = write(fd, &byte, 1);
	} while (count == -1 && errno == EINTR);
	EXPECT(count, 1);
}

static void receive_byte(int fd, char expected)
{
	char byte;
	ssize_t count;
	do {
		count = read(fd, &byte, 1);
	} while (count == -1 && errno == EINTR);
	EXPECT(count, 1);
	EXPECT(byte, expected);
}

static int inherited_fd(const char *arg)
{
	char *end;
	errno = 0;
	long fd = strtol(arg, &end, 10);
	CHECK(!errno && end != arg && *end == '\0' && fd >= 0 && fd <= INT_MAX);
	return (int)fd;
}

static _Noreturn void after_exec(const char *ready_arg, const char *release_arg)
{
	case_id = 6;
	int ready = inherited_fd(ready_arg);
	int release = inherited_fd(release_arg);
	send_byte(ready, 'R');
	receive_byte(release, 'G');
	_exit(EXIT_EXEC);
}

static void robust_exec(void)
{
	struct positive_list *state = shared(sizeof(*state));
	positive_links(&state->head, state->nodes, 1);
	int ready[2], release[2];
	SYSTEM(pipe(ready));
	SYSTEM(pipe(release));
	pid_t child = fork();
	SYSTEM(child);
	if (child == 0) {
		SYSTEM(close(ready[0]));
		SYSTEM(close(release[1]));
		char ready_arg[32], release_arg[32];
		snprintf(ready_arg, sizeof(ready_arg), "%d", ready[1]);
		snprintf(release_arg, sizeof(release_arg), "%d", release[0]);
		set_word(&state->nodes[0].word, owner_tid() | FUTEX_WAITERS);
		register_list(&state->head);
		execl("/proc/self/exe", "pthread", "--robust-after-exec", ready_arg, release_arg, (char *)NULL);
		fail(__LINE__, "exec /proc/self/exe", -1, errno);
	}

	SYSTEM(close(ready[1]));
	SYSTEM(close(release[0]));
	receive_byte(ready[0], 'R');
	// The new image has reached main and cannot exit normally until released.
	EXPECT(word_value(&state->nodes[0].word), FUTEX_OWNER_DIED | FUTEX_WAITERS);
	pid_t waited;
	do {
		waited = waitpid(child, NULL, WNOHANG);
	} while (waited == -1 && errno == EINTR);
	EXPECT(waited, 0);
	step(1, "replacement image was live and the old shared word was OWNER_DIED with WAITERS");
	send_byte(release[1], 'G');
	reap(child, EXIT_EXEC);
	SYSTEM(close(ready[0]));
	SYSTEM(close(release[1]));
	SYSTEM(munmap(state, sizeof(*state)));
	step(2, "parent released the replacement image and reaped exit 86");
}

static const struct testcase {
	const char *name;
	void (*run)(void);
} cases[] = {
	{ "robust-positive", robust_positive },
	{ "robust-negative", robust_negative },
	{ "robust-owner-filter", robust_owner_filter },
	{ "robust-pending", robust_pending },
	{ "robust-limit", robust_limit },
	{ "robust-exec", robust_exec },
};

int main(int argc, char **argv)
{
	if (argc == 4 && strcmp(argv[1], "--robust-after-exec") == 0)
		after_exec(argv[2], argv[3]);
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
