/* SPDX-License-Identifier: MIT */
/* Freestanding init for a disposable, writable ext4 scheduling fixture. */
#ifdef __x86_64__
#include "../x86_64/smoke/raw-call.h"
#define NATIVE(arm, x86) x86
#define raw raw_call
#else
#include "../smoke/raw-call.h"
#define NATIVE(arm, x86) arm
#define raw call
#endif

#define SYS(arm, x86, a, b, c, d, e, f) \
    raw(NATIVE(arm, x86), (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), (long)(f))
#define READ(fd, data, size) SYS(63, 0, fd, data, size, 0, 0, 0)
#define WRITE(fd, data, size) SYS(64, 1, fd, data, size, 0, 0, 0)
#define REQUIRE(ok) do { if (!(ok)) fail(__LINE__); } while (0)

/* These constants also define the host-side evidence protocol. */
enum {
    PHASES = 4, EPOCHS = 8, SAMPLES = 16, PAGE = 4096, STAGE = 4 * PAGE,
    FSYNC_BYTES = 2 * 1024 * 1024, SHARED_BYTES = 1024 * 1024,
    EXEC_COUNT = 4, TIMER_NS = 2000000, MONOTONIC = 1, ABSTIME = 1,
    EINTR_NUM = 4, OPEN_FLAGS = 0xC2, SYNC_MAP = 4,
    FSYNC_TAG = 17, SHARED_TAG = 29,
};
enum phase { BASELINE, FSYNC, FORK_EXEC, SHARED };
struct time_pair { long seconds, fraction; };
struct time_setting { struct time_pair interval, value; };
struct message { unsigned long id, value, guard; };
struct receipt { unsigned long epoch, operations, bytes, entered, finished; };
struct ipc_sample { unsigned long sent, echoed; };
struct timer_sample { unsigned long scheduled, armed, due, woke, expirations; };
struct timer_ack { unsigned long epoch, scheduled, armed, due; };
struct channels { int commands, replies; };
struct epoch {
    unsigned long ready, released, collected;
    struct receipt work;
    struct ipc_sample pipe[SAMPLES];
    struct timer_sample timers[SAMPLES];
};

static const char *const names[PHASES] = {"baseline", "fsync", "fork_exec", "shared"};
static const char fsync_path[] = "/latency-fsync";
static const char shared_path[] = "/latency-shared";
static struct epoch readings[PHASES][EPOCHS];
static unsigned char stage[STAGE];
static unsigned long ready[PHASES];
static enum phase current;
static int is_child;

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

static unsigned append_text(char *dest, unsigned used, const char *text)
{
    while (*text) dest[used++] = *text++;
    return used;
}

static unsigned append_number(char *dest, unsigned used, unsigned long value)
{
    char digits[24];
    unsigned count = 0;
    dest[used++] = ' ';
    do {
        digits[count++] = (char)('0' + value % 10);
    } while ((value /= 10) != 0);
    while (count) dest[used++] = digits[--count];
    return used;
}

static void frame(const char *kind, const char *name, const unsigned long *words, unsigned count)
{
    char line[192];
    unsigned n = append_text(line, 0, "LATENCY v3 ");
    n = append_text(line, n, kind);
    if (name) {
        line[n++] = ' ';
        n = append_text(line, n, name);
    }
    for (unsigned at = 0; at < count; ++at) n = append_number(line, n, words[at]);
    line[n++] = '\n';
    if (WRITE(1, line, n) != n) stop(98);
}

static _Noreturn void fail(unsigned line)
{
    if (is_child) stop(1 + line % 126);
    unsigned long position[] = {line};
    frame("FAIL", names[current], position, 1);
    poweroff();
}

static void close_fd(int fd)
{
    REQUIRE(SYS(57, 3, fd, 0, 0, 0, 0, 0) == 0);
}

static void make_pipe(int pair[2])
{
    REQUIRE(SYS(59, 293, pair, 0, 0, 0, 0, 0) == 0);
}

static void receive(int fd, void *data, unsigned bytes)
{
    /* Every protocol record is smaller than PIPE_BUF and is written once. */
    REQUIRE(READ(fd, data, bytes) == bytes);
}

static void send(int fd, const void *data, unsigned bytes)
{
    REQUIRE(WRITE(fd, data, bytes) == bytes);
}

static void expect_eof(int fd)
{
    char extra;
    REQUIRE(READ(fd, &extra, 1) == 0);
}

static long spawn(void)
{
    long pid = SYS(220, 56, 17, 0, 0, 0, 0, 0);
    REQUIRE(pid >= 0);
    if (pid == 0) is_child = 1;
    return pid;
}

static void wait_for(long pid, unsigned code)
{
    int status = -1;
    long result;
    do {
        result = SYS(260, 61, pid, &status, 0, 0, 0, 0);
    } while (result == -EINTR_NUM);
    REQUIRE(result == pid && status == (int)(code << 8));
}

static unsigned long now(void)
{
    struct time_pair value;
    REQUIRE(SYS(113, 228, MONOTONIC, &value, 0, 0, 0, 0) == 0);
    REQUIRE(value.seconds >= 0 && value.fraction >= 0 && value.fraction < 1000000000);
    return (unsigned long)value.seconds * 1000000000 + (unsigned long)value.fraction;
}

static void alarm_until(unsigned long time)
{
    struct time_pair value = {(long)(time / 1000000000), (long)(time % 1000000000)};
    REQUIRE(SYS(115, 230, MONOTONIC, ABSTIME, &value, 0, 0, 0) == 0);
}

static void arm_timer(int fd, struct timer_sample *record)
{
    record->scheduled = now();
    record->due = record->scheduled + TIMER_NS;
    struct time_setting setting = {{0, 0}, {(long)(record->due / 1000000000), (long)(record->due % 1000000000)}};
    REQUIRE(SYS(86, 286, fd, ABSTIME, &setting, 0, 0, 0) == 0);
    record->armed = now();
}

static struct message ping(unsigned long id)
{
    unsigned long value = id * 0x01010101UL ^ 0x706970652d746963UL;
    return (struct message){id, value, ~value};
}

static void exact(struct message actual, struct message wanted)
{
    REQUIRE(actual.id == wanted.id && actual.value == wanted.value && actual.guard == wanted.guard);
}

static void echo_loop(int input, int output)
{
    for (unsigned id = 0; id < PHASES * EPOCHS * SAMPLES; ++id) {
        struct message ticket;
        receive(input, &ticket, sizeof(ticket));
        exact(ticket, ping(id));
        struct message response = {id, ~ticket.value, ticket.value};
        send(output, &response, sizeof(response));
    }
    expect_eof(input);
    close_fd(input);
    close_fd(output);
    stop(31);
}

static void timer_loop(int input, int output)
{
    int fd = (int)SYS(85, 283, MONOTONIC, 0, 0, 0, 0, 0);
    REQUIRE(fd >= 0);
    struct message started = ping(~0UL);
    send(output, &started, sizeof(started));
    for (unsigned epoch = 0; epoch < PHASES * EPOCHS; ++epoch) {
        struct message ticket;
        receive(input, &ticket, sizeof(ticket));
        exact(ticket, ping(epoch));
        struct timer_sample records[SAMPLES];
        for (unsigned i = 0; i < SAMPLES; ++i) {
            struct timer_sample *sample = &records[i];
            arm_timer(fd, sample);
            if (i == 0) {
                struct timer_ack ready = {epoch, sample->scheduled, sample->armed, sample->due};
                send(output, &ready, sizeof(ready));
            }
            receive(fd, &sample->expirations, sizeof(sample->expirations));
            sample->woke = now();
            REQUIRE(sample->expirations == 1 && sample->woke >= sample->due);
        }
        send(output, records, sizeof(records));
    }
    expect_eof(input);
    close_fd(input);
    close_fd(output);
    close_fd(fd);
    stop(30);
}

static unsigned char data_byte(unsigned tag, unsigned epoch, unsigned position)
{
    unsigned page = position / PAGE;
    unsigned at = position % PAGE;
    if (at < 4) {
        unsigned identity = (tag << 24) | (epoch << 16) | page;
        return (unsigned char)(identity >> (8 * at));
    }
    return (unsigned char)(tag + 17 * epoch + 7 * page + 13 * at);
}

static void prepare_fsync(int fd, unsigned epoch)
{
    for (unsigned position = 0; position < FSYNC_BYTES; position += STAGE) {
        for (unsigned at = 0; at < STAGE; ++at) stage[at] = data_byte(FSYNC_TAG, epoch, position + at);
        unsigned long offset = (unsigned long)epoch * FSYNC_BYTES + position;
        REQUIRE(SYS(68, 18, fd, stage, STAGE, offset, 0, 0) == STAGE);
    }
}

static void shared_work(int fd, unsigned epoch)
{
    unsigned long offset = (unsigned long)epoch * SHARED_BYTES;
    long mapping = SYS(222, 9, 0, SHARED_BYTES, 3, 1, fd, offset);
    REQUIRE(mapping > 0);
    volatile unsigned char *bytes = (volatile unsigned char *)mapping;
    for (unsigned i = 0; i < SHARED_BYTES; ++i) bytes[i] = data_byte(SHARED_TAG, epoch, i);
    REQUIRE(SYS(227, 26, mapping, SHARED_BYTES, SYNC_MAP, 0, 0, 0) == 0);
    REQUIRE(SYS(215, 11, mapping, SHARED_BYTES, 0, 0, 0, 0) == 0);
}

static void exec_work(unsigned epoch)
{
    for (unsigned n = 0; n < EXEC_COUNT; ++n) {
        unsigned status = 40 + epoch * EXEC_COUNT + n;
        long pid = spawn();
        if (pid == 0) {
            char code[] = {(char)('0' + status / 10), (char)('0' + status % 10), 0};
            const char *const args[] = {"/sbin/init", "latency-exit", code, 0};
            const char *const env[] = {0};
            SYS(221, 59, args[0], args, env, 0, 0, 0);
            stop(127);
        }
        wait_for(pid, status);
    }
}

static void worker_loop(enum phase active, int input, int output, int fd)
{
    struct receipt report = {~0UL, 0, 0, now(), 0};
    send(output, &report, sizeof(report));
    for (unsigned i = 0; i < EPOCHS; ++i) {
        struct message ticket;
        receive(input, &ticket, sizeof(ticket));
        exact(ticket, ping(2 * i));
        if (active == FSYNC) prepare_fsync(fd, i);
        report = (struct receipt){i, 0, active == FSYNC ? FSYNC_BYTES : 0, now(), 0};
        send(output, &report, sizeof(report));

        receive(input, &ticket, sizeof(ticket));
        exact(ticket, ping(2 * i + 1));
        report = (struct receipt){i, 1, 0, now(), 0};
        if (active == FSYNC) {
            REQUIRE(SYS(82, 74, fd, 0, 0, 0, 0, 0) == 0);
            report.bytes = FSYNC_BYTES;
        } else if (active == FORK_EXEC) {
            exec_work(i);
            report.operations = EXEC_COUNT;
        } else {
            shared_work(fd, i);
            report.bytes = SHARED_BYTES;
        }
        report.finished = now();
        send(output, &report, sizeof(report));
    }
    expect_eof(input);
    close_fd(input);
    close_fd(output);
    if (fd >= 0) close_fd(fd);
    stop(32 + active);
}

static void measured(struct ipc_sample *record, unsigned long id, struct channels echo)
{
    struct message wanted = ping(id), answer;
    record->sent = now();
    send(echo.commands, &wanted, sizeof(wanted));
    receive(echo.replies, &answer, sizeof(answer));
    record->echoed = now();
    exact(answer, (struct message){id, ~wanted.value, wanted.value});
}

static void run_phase(enum phase active, struct channels echo, struct channels timer, int fd)
{
    current = active;
    int command[2] = {-1, -1}, ack[2] = {-1, -1};
    long pid = 0;
    if (active != BASELINE) {
        make_pipe(command);
        make_pipe(ack);
        pid = spawn();
        if (pid == 0) {
            close_fd(echo.commands);
            close_fd(echo.replies);
            close_fd(timer.commands);
            close_fd(timer.replies);
            close_fd(command[1]);
            close_fd(ack[0]);
            worker_loop(active, command[0], ack[1], fd);
        }
        close_fd(command[0]);
        close_fd(ack[1]);
        struct receipt initial;
        receive(ack[0], &initial, sizeof(initial));
        REQUIRE(initial.epoch == ~0UL && initial.operations == 0 && initial.bytes == 0 && initial.finished == 0);
        ready[active] = initial.entered;
    }
    for (unsigned e = 0; e < EPOCHS; ++e) {
        struct epoch *data = &readings[active][e];
        if (pid) {
            struct message prepare = ping(2 * e);
            struct receipt prepared;
            send(command[1], &prepare, sizeof(prepare));
            receive(ack[0], &prepared, sizeof(prepared));
            REQUIRE(prepared.epoch == e && prepared.operations == 0 && prepared.finished == 0);
            REQUIRE(prepared.bytes == (active == FSYNC ? FSYNC_BYTES : 0));
            data->ready = prepared.entered;
        }
        unsigned long epoch_id = (unsigned)active * EPOCHS + e;
        struct message start_timer = ping(epoch_id);
        send(timer.commands, &start_timer, sizeof(start_timer));
        struct timer_ack first;
        receive(timer.replies, &first, sizeof(first));
        REQUIRE(first.epoch == epoch_id && first.due == first.scheduled + TIMER_NS);
        data->released = now();
        REQUIRE(data->released >= first.armed);
        if (pid) {
            struct message start = ping(2 * e + 1);
            send(command[1], &start, sizeof(start));
        }
        for (unsigned n = 0; n < SAMPLES; ++n) {
            if (n > 0) alarm_until(data->pipe[n - 1].echoed + TIMER_NS);
            measured(&data->pipe[n], epoch_id * SAMPLES + n, echo);
        }
        if (pid) receive(ack[0], &data->work, sizeof(data->work));
        receive(timer.replies, data->timers, sizeof(data->timers));
        REQUIRE(data->timers[0].scheduled == first.scheduled && data->timers[0].due == first.due
                && data->timers[0].armed == first.armed);
        data->collected = now();
        REQUIRE(data->work.epoch == (pid ? e : 0));
    }
    if (pid) {
        close_fd(command[1]);
        expect_eof(ack[0]);
        close_fd(ack[0]);
        wait_for(pid, 32 + active);
    }
}

static void report(void)
{
    for (unsigned phase = 0; phase < PHASES; ++phase) {
        unsigned long initialized[] = {ready[phase]};
        frame("PHASE", names[phase], initialized, 1);
        for (unsigned e = 0; e < EPOCHS; ++e) {
            const struct epoch *data = &readings[phase][e];
            const struct receipt *work = &data->work;
            unsigned long interval[] = {e, data->ready, data->released, work->entered, work->finished,
                                        data->collected, work->operations, work->bytes};
            frame("EPOCH", 0, interval, 8);
            for (unsigned n = 0; n < SAMPLES; ++n) {
                const struct ipc_sample *sample = &data->pipe[n];
                unsigned long timestamps[] = {e * SAMPLES + n, sample->sent, sample->echoed};
                frame("PIPE", 0, timestamps, 3);
            }
            for (unsigned n = 0; n < SAMPLES; ++n) {
                const struct timer_sample *sample = &data->timers[n];
                unsigned long timestamps[] = {e * SAMPLES + n, sample->scheduled, sample->armed,
                                              sample->due, sample->woke, sample->expirations};
                frame("TIMER", 0, timestamps, 6);
            }
        }
        unsigned long count[] = {EPOCHS * SAMPLES};
        frame("DONE", names[phase], count, 1);
    }
}

static int file(const char *path)
{
    long fd = SYS(56, 257, -100, path, OPEN_FLAGS, 0600, 0, 0);
    REQUIRE(fd >= 0);
    return (int)fd;
}

static int equals(const char *a, const char *b)
{
    while (*a && *a == *b) { ++a; ++b; }
    return *a == *b;
}

int guest_main(long argc, char **argv)
{
    if (argc == 3 && equals(argv[1], "latency-exit")) {
        const char *code = argv[2];
        if (code[0] >= '0' && code[0] <= '9' && code[1] >= '0' && code[1] <= '9' && code[2] == 0) {
            stop((unsigned)(code[0] - '0') * 10 + (unsigned)(code[1] - '0'));
        }
        stop(126);
    }

    int buffered = file(fsync_path), mapped = file(shared_path);
    REQUIRE(SYS(46, 77, mapped, EPOCHS * SHARED_BYTES, 0, 0, 0, 0) == 0);
    REQUIRE(SYS(82, 74, mapped, 0, 0, 0, 0, 0) == 0);
    int request[2], response[2];
    make_pipe(request);
    make_pipe(response);
    long echo = spawn();
    if (echo == 0) {
        close_fd(buffered);
        close_fd(mapped);
        close_fd(request[1]);
        close_fd(response[0]);
        echo_loop(request[0], response[1]);
    }
    close_fd(request[0]);
    close_fd(response[1]);
    int timer_request[2], timer_response[2];
    make_pipe(timer_request);
    make_pipe(timer_response);
    long clock = spawn();
    if (clock == 0) {
        close_fd(buffered);
        close_fd(mapped);
        close_fd(request[1]);
        close_fd(response[0]);
        close_fd(timer_request[1]);
        close_fd(timer_response[0]);
        timer_loop(timer_request[0], timer_response[1]);
    }
    close_fd(timer_request[0]);
    close_fd(timer_response[1]);
    struct channels echo_pipe = {request[1], response[0]};
    struct channels timer_pipe = {timer_request[1], timer_response[0]};
    struct message started;
    receive(timer_pipe.replies, &started, sizeof(started));
    exact(started, ping(~0UL));

    run_phase(BASELINE, echo_pipe, timer_pipe, -1);
    run_phase(FSYNC, echo_pipe, timer_pipe, buffered);
    close_fd(buffered);
    run_phase(FORK_EXEC, echo_pipe, timer_pipe, -1);
    run_phase(SHARED, echo_pipe, timer_pipe, mapped);
    close_fd(mapped);
    close_fd(request[1]);
    expect_eof(response[0]);
    close_fd(response[0]);
    wait_for(echo, 31);
    close_fd(timer_pipe.commands);
    expect_eof(timer_pipe.replies);
    close_fd(timer_pipe.replies);
    wait_for(clock, 30);

    REQUIRE(SYS(81, 162, 0, 0, 0, 0, 0, 0) == 0);
    REQUIRE(SYS(40, 165, 0, "/", 0, 33, 0, 0) == 0); /* MS_REMOUNT | MS_RDONLY */
    frame("BEGIN", 0, 0, 0);
    report();
    unsigned long completed[] = {PHASES * EPOCHS * SAMPLES, PHASES * EPOCHS * SAMPLES};
    frame("END", 0, completed, 2);
    poweroff();
}
