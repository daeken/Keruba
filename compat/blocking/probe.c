/* SPDX-License-Identifier: MIT */
/* Standalone init for a disposable compatibility guest. No libc is required. */
#ifdef __x86_64__
#include "../x86_64/smoke/raw-call.h"
#define ABI(arm, x86) x86
#define native_call raw_call
#else
#include "../smoke/raw-call.h"
#define ABI(arm, x86) arm
#define native_call call
#endif

#define SYS(arm, x86, a, b, c, d, e, f) \
    native_call(ABI(arm, x86), (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f))
#define READ(fd, buf, size) SYS(63, 0, fd, buf, size, 0, 0, 0)
#define WRITE(fd, buf, size) SYS(64, 1, fd, buf, size, 0, 0, 0)
#define CHECK(expr) do { if (!(expr)) fail(__LINE__); } while (0)

enum {
    EINTR_NUM = 4, SIGALRM_NUM = 14, SIGUSR1_NUM = 10, SIGUSR2_NUM = 12,
    SETMASK = 2, ONSTACK = 0x08000000, RESTART = 0x10000000,
    POLLIN_BIT = 1, NONBLOCK = 0x800, GETPIPE_SZ = 1032, PAGE_SIZE = 4096,
};
enum operation { SCALAR, VECTOR, CURRENT };
struct time_pair { long seconds, fraction; };
struct iov { void *base; unsigned long length; };
struct poll_fd { int fd; short events, revents; };
struct sigmask_arg { const unsigned long *mask; unsigned long size; };
struct altstack { void *base; int flags; unsigned long length; };

static const char *case_id;
static unsigned char fill[PAGE_SIZE];
static unsigned char second_page[PAGE_SIZE];
static unsigned char scratch[PAGE_SIZE];
static unsigned char alternate[8 * PAGE_SIZE] __attribute__((aligned(16)));
static volatile int received;
static volatile long handler_result;
static volatile unsigned long handler_mask;
static int release_fd = -1;

static _Noreturn void stop(unsigned status)
{
    SYS(93, 60, status, 0, 0, 0, 0, 0);
    for (;;) {}
}

static _Noreturn void poweroff(void)
{
    SYS(142, 169, 0xfee1deadU, 672274793, 0x4321fedc, 0, 0, 0);
    stop(99);
}

static void emit(const char *kind, const char *id, long value)
{
    char text[112], digits[24];
    unsigned used = 0, count = 0;
    const char *prefix = "BLOCKING v1 ";
    while (*prefix) text[used++] = *prefix++;
    while (*kind) text[used++] = *kind++;
    if (id) {
        text[used++] = ' ';
        while (*id) text[used++] = *id++;
        text[used++] = ' ';
        unsigned long magnitude = (unsigned long)value;
        if (value < 0) {
            text[used++] = '-';
            magnitude = 0UL - magnitude;
        }
        do {
            digits[count++] = (char)('0' + magnitude % 10);
        } while ((magnitude /= 10) != 0);
        while (count) text[used++] = digits[--count];
    }
    text[used++] = '\n';
    if (WRITE(1, text, used) != used) stop(98);
}

static _Noreturn void fail(long line)
{
    emit("FAIL", case_id, line);
    poweroff();
}

static inline void result(const char *id, long value)
{
    emit("CASE", id, value);
}

static void close_fd(int fd)
{
    CHECK(SYS(57, 3, fd, 0, 0, 0, 0, 0) == 0);
}

static void pipe_pair(int pair[2], int flags)
{
    CHECK(SYS(59, 293, pair, flags, 0, 0, 0, 0) == 0);
}

static long fork_process(void)
{
    long pid = SYS(220, 56, 17, 0, 0, 0, 0, 0);
    CHECK(pid >= 0);
    return pid;
}

static void reap(long pid)
{
    int status = -1;
    long done;
    do {
        done = SYS(260, 61, pid, &status, 0, 0, 0, 0);
    } while (done == -EINTR_NUM);
    CHECK(done == pid && status == 0);
}

static unsigned long sigbit(unsigned signum)
{
    return 1UL << (signum - 1);
}

static void action(int signum, void (*handler)(int), unsigned long flags)
{
    unsigned long words[] = {(unsigned long)handler, flags, 0, 0};
#ifdef __x86_64__
    words[1] |= SA_RESTORER;
    words[2] = (unsigned long)smoke_sigreturn;
#endif
    CHECK(SYS(134, 13, signum, words, 0, 8, 0, 0) == 0);
}

static void alarm_handler(int signum)
{
    received = signum;
    unsigned long observed = 0;
    handler_result = SYS(135, 14, SETMASK, 0, &observed, 8, 0, 0);
    handler_mask = observed;
    if (release_fd >= 0 && WRITE(release_fd, "!", 1) != 1) handler_result = -1;
}

static void alarm_start(void)
{
    received = 0;
    handler_result = -1;
    long timer[] = {0, 0, 0, 100000};
    CHECK(SYS(103, 38, 0, timer, 0, 0, 0, 0) == 0);
}

static void alarm_stop(void)
{
    long timer[] = {0, 0, 0, 0};
    CHECK(SYS(103, 38, 0, timer, 0, 0, 0, 0) == 0);
}

static long transfer(enum operation op, int writing, int fd, struct iov *vec, unsigned count)
{
    if (op == SCALAR) {
        return writing ? WRITE(fd, vec[0].base, vec[0].length) : READ(fd, vec[0].base, vec[0].length);
    }
    if (op == VECTOR) {
        return writing ? SYS(66, 20, fd, vec, count, 0, 0, 0) : SYS(65, 19, fd, vec, count, 0, 0, 0);
    }
    return writing ? SYS(287, 328, fd, vec, count, -1L, -1L, 0) : SYS(286, 327, fd, vec, count, -1L, -1L, 0);
}

static long pipe_capacity(int fd)
{
    long bytes = SYS(25, 72, fd, GETPIPE_SZ, 0, 0, 0, 0);
    CHECK(bytes >= PAGE_SIZE && bytes <= 1024 * 1024 && bytes % PAGE_SIZE == 0);
    return bytes;
}

static void fill_pipe(int fd, long bytes)
{
    while (bytes > 0) {
        CHECK(WRITE(fd, fill, PAGE_SIZE) == PAGE_SIZE);
        bytes -= PAGE_SIZE;
    }
}

static int drain_fill(int fd, long bytes)
{
    while (bytes > 0) {
        unsigned count = bytes < PAGE_SIZE ? (unsigned)bytes : PAGE_SIZE;
        long got = READ(fd, scratch, count);
        if (got <= 0 || got > count) return 0;
        for (long at = 0; at < got; ++at) if (scratch[at] != 'f') return 0;
        bytes -= got;
    }
    return 1;
}

static void remaining_bytes(int fd, char bytes[2], long consumed)
{
    CHECK(consumed >= 0 && consumed <= 2);
    for (long at = consumed; at < 2; ++at) CHECK(READ(fd, bytes + at, 1) == 1);
    char extra;
    CHECK(READ(fd, &extra, 1) == 0);
    CHECK(bytes[0] == 'a' && bytes[1] == 'b');
}

static void interrupted_transfer(const char *id, enum operation op, int writing, int restart)
{
    case_id = id;
    int data[2], gate[2];
    pipe_pair(data, 0);
    pipe_pair(gate, 0);
    long capacity = writing ? pipe_capacity(data[1]) : 0;
    if (writing) fill_pipe(data[1], capacity);
    long pid = fork_process();
    if (pid == 0) {
        char token;
        if (READ(gate[0], &token, 1) != 1 || token != '!') stop(10);
        if (writing) stop(drain_fill(data[0], PAGE_SIZE) ? 0 : 11);
        stop(WRITE(data[1], "ab", 2) == 2 ? 0 : 12);
    }
    close_fd(gate[0]);
    release_fd = gate[1];
    action(SIGALRM_NUM, alarm_handler, restart ? RESTART : 0);
    char bytes[2] = {0, 0};
    if (writing) {
        bytes[0] = 'a';
        bytes[1] = 'b';
    }
    unsigned size = op == SCALAR ? 2 : 1;
    struct iov vec[] = {{bytes, size}, {bytes + 1, 1}};
    alarm_start();
    long observed = transfer(op, writing, data[writing], vec, 2);
    CHECK(received == SIGALRM_NUM && handler_result == 0);
    alarm_stop();
    release_fd = -1;
    close_fd(gate[1]);
    reap(pid);
    close_fd(data[1]);
    CHECK(observed <= 2);
    long done = observed < 0 ? 0 : observed;
    if (writing) {
        CHECK(drain_fill(data[0], capacity - PAGE_SIZE));
        for (long at = 0; at < done; ++at) {
            char byte;
            CHECK(READ(data[0], &byte, 1) == 1 && byte == bytes[at]);
        }
        char extra;
        CHECK(READ(data[0], &extra, 1) == 0);
    } else {
        remaining_bytes(data[0], bytes, done);
    }
    close_fd(data[0]);
    result(id, observed);
}

static void short_read(const char *id, enum operation op)
{
    case_id = id;
    int data[2];
    pipe_pair(data, 0);
    CHECK(WRITE(data[1], "abc", 3) == 3);
    close_fd(data[1]);
    char bytes[] = {'?', '?', '?', '?'};
    struct iov vec[] = {{bytes, op == SCALAR ? 4 : 2}, {bytes + 2, 2}};
    long observed = transfer(op, 0, data[0], vec, 2);
    CHECK(observed == 3 && bytes[0] == 'a' && bytes[1] == 'b' && bytes[2] == 'c' && bytes[3] == '?');
    CHECK(READ(data[0], bytes, 1) == 0);
    close_fd(data[0]);
    result(id, observed);
}

static void short_write(const char *id, enum operation op)
{
    case_id = id;
    int data[2];
    pipe_pair(data, NONBLOCK);
    long prefix = pipe_capacity(data[1]) - PAGE_SIZE;
    fill_pipe(data[1], prefix);
    struct iov vec[] = {{fill, PAGE_SIZE}, {second_page, PAGE_SIZE}};
    long observed = transfer(op, 1, data[1], vec, 2);
    CHECK(observed == PAGE_SIZE);
    close_fd(data[1]);
    CHECK(drain_fill(data[0], prefix + PAGE_SIZE));
    CHECK(READ(data[0], scratch, 1) == 0);
    close_fd(data[0]);
    result(id, observed);
}

static void zero_byte(void)
{
    case_id = "zero_byte_pipe";
    int data[2];
    pipe_pair(data, 0);
    char byte = '?';
    struct iov vec[] = {{&byte, 0}};
    result("read_pipe_zero", READ(data[0], &byte, 0));
    result("write_pipe_zero", WRITE(data[1], &byte, 0));
    result("pread_pipe_zero", SYS(67, 17, data[0], &byte, 0, 0, 0, 0));
    result("pwrite_pipe_zero", SYS(68, 18, data[1], &byte, 0, 0, 0, 0));
    result("preadv_pipe_zero", SYS(69, 295, data[0], vec, 1, 0, 0, 0));
    result("pwritev_pipe_zero", SYS(70, 296, data[1], vec, 1, 0, 0, 0));
    result("preadv2_current_pipe_zero", transfer(CURRENT, 0, data[0], vec, 1));
    result("pwritev2_current_pipe_zero", transfer(CURRENT, 1, data[1], vec, 1));
    CHECK(byte == '?');
    close_fd(data[1]);
    CHECK(READ(data[0], &byte, 1) == 0);
    close_fd(data[0]);
}

static long poll_call(int select, int fd, struct time_pair *timeout, const unsigned long *mask)
{
    if (select) {
        CHECK(fd < 64);
        unsigned long bits = fd < 0 ? 0 : 1UL << fd;
        struct sigmask_arg argument = {mask, 8};
        long count = SYS(72, 270, fd + 1, fd < 0 ? 0 : &bits, 0, 0, timeout, &argument);
        if (count == 1 && fd >= 0) CHECK(bits == (1UL << fd));
        return count;
    }
    struct poll_fd descriptor = {fd, POLLIN_BIT, 0};
    long count = SYS(73, 271, fd < 0 ? 0 : &descriptor, fd < 0 ? 0 : 1, timeout, mask, 8, 0);
    if (count == 1 && fd >= 0) CHECK(descriptor.revents == POLLIN_BIT);
    return count;
}

static void set_mask(unsigned long mask)
{
    CHECK(SYS(135, 14, SETMASK, &mask, 0, 8, 0, 0) == 0);
}

static unsigned long current_mask(void)
{
    unsigned long mask = 0;
    CHECK(SYS(135, 14, SETMASK, 0, &mask, 8, 0, 0) == 0);
    return mask;
}

static long ns(struct time_pair value)
{
    CHECK(value.seconds >= 0 && value.seconds < 20 && value.fraction >= 0 && value.fraction < 1000000000);
    return value.seconds * 1000000000 + value.fraction;
}

static void poll_cases(int select)
{
    unsigned long original = sigbit(SIGALRM_NUM) | sigbit(SIGUSR1_NUM);
    unsigned long temporary = sigbit(SIGUSR2_NUM);
    set_mask(original);
    case_id = select ? "pselect6_timeout" : "ppoll_timeout";
    struct time_pair timeout = {0, 5000000};
    CHECK(poll_call(select, -1, &timeout, &temporary) == 0);
    CHECK(current_mask() == original);
    result(case_id, ns(timeout));

    case_id = select ? "pselect6_ready" : "ppoll_ready";
    int data[2];
    pipe_pair(data, 0);
    long pid = fork_process();
    if (pid == 0) {
        struct time_pair delay = {0, 50000000};
        if (SYS(101, 35, &delay, 0, 0, 0, 0, 0) != 0) stop(20);
        stop(WRITE(data[1], "r", 1) == 1 ? 0 : 21);
    }
    timeout = (struct time_pair){3, 0};
    long ready = poll_call(select, data[0], &timeout, &temporary);
    long left = ns(timeout);
    CHECK(current_mask() == original);
    reap(pid);
    char byte;
    CHECK(READ(data[0], &byte, 1) == 1 && byte == 'r');
    close_fd(data[0]);
    close_fd(data[1]);
    result(case_id, ready == 1 && left > 0 && left < 3000000000L ? 1 : 0);

    case_id = select ? "pselect6_eintr" : "ppoll_eintr";
    action(SIGALRM_NUM, alarm_handler, RESTART);
    timeout = (struct time_pair){3, 0};
    alarm_start();
    long interrupted = poll_call(select, -1, &timeout, &temporary);
    alarm_stop();
    left = ns(timeout);
    CHECK(received == SIGALRM_NUM && handler_result == 0);
    CHECK(handler_mask == (temporary | sigbit(SIGALRM_NUM)) && current_mask() == original);
    CHECK(left > 0 && left < 3000000000L);
    result(case_id, interrupted);
    set_mask(0);
}

static void usage(const char *id, int who)
{
    case_id = id;
    long data[18];
    for (unsigned i = 0; i < 18; ++i) data[i] = -1;
    long status = SYS(165, 98, who, data, 0, 0, 0, 0);
    if (status == 0) {
        CHECK(data[0] >= 0 && data[1] >= 0 && data[1] < 1000000);
        CHECK(data[2] >= 0 && data[3] >= 0 && data[3] < 1000000);
    }
    result(id, status);
}

static void alternate_handler(int signum)
{
    volatile char stack_byte = 0;
    unsigned long address = (unsigned long)&stack_byte;
    unsigned long base = (unsigned long)alternate;
    struct altstack current;
    received = signum;
    handler_result = (address >= base && address < base + sizeof(alternate)
        && SYS(132, 131, 0, &current, 0, 0, 0, 0) == 0 && current.flags == 1) ? 0 : -1;
}

static void alternate_stack(void)
{
    case_id = "sigaltstack_delivery";
    struct altstack setting = {alternate, 0, sizeof(alternate)};
    long status = SYS(132, 131, &setting, 0, 0, 0, 0, 0);
    if (status == 0) {
        action(SIGUSR2_NUM, alternate_handler, ONSTACK);
        received = 0;
        handler_result = -1;
        long pid = SYS(172, 39, 0, 0, 0, 0, 0, 0);
        CHECK(pid == 1 && SYS(129, 62, pid, SIGUSR2_NUM, 0, 0, 0, 0) == 0);
        CHECK(received == SIGUSR2_NUM);
        status = handler_result;
        setting.flags = 2;
        CHECK(SYS(132, 131, &setting, 0, 0, 0, 0, 0) == 0);
    }
    result(case_id, status);
}

static void shared_page(void)
{
    case_id = "shared_anon";
    long mapping = SYS(222, 9, 0, PAGE_SIZE, 3, 0x21, -1, 0);
    if (mapping < 0) {
        result(case_id, mapping);
        return;
    }
    volatile char *byte = (volatile char *)mapping;
    *byte = 'p';
    long pid = fork_process();
    if (pid == 0) {
        if (*byte != 'p') stop(30);
        *byte = 'c';
        stop(0);
    }
    reap(pid);
    CHECK(*byte == 'c');
    CHECK(SYS(215, 11, mapping, PAGE_SIZE, 0, 0, 0, 0) == 0);
    result(case_id, 0);
}

int guest_main(void)
{
    emit("BEGIN", 0, 0);
    for (unsigned at = 0; at < PAGE_SIZE; ++at) fill[at] = 'f';
    for (unsigned at = 0; at < PAGE_SIZE; ++at) second_page[at] = 's';
    interrupted_transfer("read_no_restart", SCALAR, 0, 0);
    interrupted_transfer("read_restart", SCALAR, 0, 1);
    interrupted_transfer("readv_no_restart", VECTOR, 0, 0);
    interrupted_transfer("readv_restart", VECTOR, 0, 1);
    interrupted_transfer("preadv2_current_no_restart", CURRENT, 0, 0);
    interrupted_transfer("preadv2_current_restart", CURRENT, 0, 1);
    interrupted_transfer("writev_no_restart", VECTOR, 1, 0);
    interrupted_transfer("writev_restart", VECTOR, 1, 1);
    interrupted_transfer("pwritev2_current_no_restart", CURRENT, 1, 0);
    interrupted_transfer("pwritev2_current_restart", CURRENT, 1, 1);
    short_read("read_short", SCALAR);
    short_read("readv_short", VECTOR);
    short_read("preadv2_current_short", CURRENT);
    short_write("writev_short", VECTOR);
    short_write("pwritev2_current_short", CURRENT);
    zero_byte();
    poll_cases(0);
    poll_cases(1);
    usage("getrusage_self", 0);
    usage("getrusage_thread", 1);
    usage("getrusage_children", -1);
    alternate_stack();
    shared_page();
    emit("END", 0, 0);
    poweroff();
}
