/* SPDX-License-Identifier: MIT */
/* Freestanding static PID 1, built without Linux or libc headers. */
typedef unsigned long usize;

/* Native syscall numbers and shared Linux UAPI values. */
enum {
#if defined(__x86_64__)
    SYS_dup3 = 292, SYS_ioctl = 16, SYS_openat = 257, SYS_close = 3,
    SYS_pipe2 = 293, SYS_read = 0, SYS_write = 1, SYS_ppoll = 271,
    SYS_readlinkat = 267, SYS_newfstatat = 262,
    SYS_exit = 60, SYS_reboot = 169, SYS_setsid = 112, SYS_clone = 56,
    SYS_execve = 59, SYS_wait4 = 61,
#else
    SYS_dup3 = 24, SYS_ioctl = 29, SYS_openat = 56, SYS_close = 57,
    SYS_pipe2 = 59, SYS_read = 63, SYS_write = 64, SYS_ppoll = 73,
    SYS_readlinkat = 78, SYS_newfstatat = 79,
#if defined(__aarch64__)
    SYS_sched_setaffinity = 122,
#endif
    SYS_exit = 93, SYS_reboot = 142, SYS_setsid = 157, SYS_clone = 220,
    SYS_execve = 221, SYS_wait4 = 260,
#endif
    AT_FDCWD = -100, AT_SYMLINK_NOFOLLOW = 0x100, ENOENT = 2, EINTR = 4,
    POLLIN = 1, SIGCHLD = 17,
    TIOCSCTTY = 0x540e, O_RDWR = 2,
    S_IFMT = 0170000, S_IFDIR = 0040000, S_IFREG = 0100000, S_IFLNK = 0120000,
};

static long syscall6(long number, long arg0, long arg1, long arg2, long arg3,
                    long arg4, long arg5)
{
#if defined(__x86_64__)
    register long r10 __asm__("r10") = arg3;
    register long r8 __asm__("r8") = arg4;
    register long r9 __asm__("r9") = arg5;
    __asm__ volatile("syscall" : "+a"(number) : "D"(arg0), "S"(arg1), "d"(arg2),
                     "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory", "cc");
    return number;
#else
    register long x0 __asm__("x0") = arg0;
    register long x1 __asm__("x1") = arg1;
    register long x2 __asm__("x2") = arg2;
    register long x3 __asm__("x3") = arg3;
    register long x4 __asm__("x4") = arg4;
    register long x5 __asm__("x5") = arg5;
    register long x8 __asm__("x8") = number;
    __asm__ volatile("svc #0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3),
                     "r"(x4), "r"(x5), "r"(x8) : "memory", "cc");
    return x0;
#endif
}

#define CALL0(n) syscall6(SYS_##n, 0, 0, 0, 0, 0, 0)
#define CALL1(n, a) syscall6(SYS_##n, (long)(a), 0, 0, 0, 0, 0)
#define CALL2(n, a, b) syscall6(SYS_##n, (long)(a), (long)(b), 0, 0, 0, 0)
#define CALL3(n, a, b, c) syscall6(SYS_##n, (long)(a), (long)(b), (long)(c), 0, 0, 0)
#define CALL4(n, a, b, c, d) syscall6(SYS_##n, (long)(a), (long)(b), (long)(c), (long)(d), 0, 0)
#define CALL5(n, a, b, c, d, e) syscall6(SYS_##n, (long)(a), (long)(b), (long)(c), (long)(d), (long)(e), 0)

#define PREFIX "KERUBA-M4 v1 "
#define CHUNK_SIZE 256
#define OUTPUT_LIMIT 65536

struct pollfd {
    int fd;
    short events;
    short revents;
};

struct test_case {
    const char *name;
    const char *path;
    const char *argv[8];
    const char *effects[6];
};

/* Copy the kernel's native stat layout. Only st_mode is read. */
struct stat_buffer {
    unsigned long device;
    unsigned long inode;
#if defined(__x86_64__)
    unsigned long nlink;
#endif
    unsigned mode;
#if defined(__x86_64__)
    unsigned char unused[116];
#else
    unsigned char unused[108];
#endif
};
#if defined(__x86_64__)
_Static_assert(sizeof(struct stat_buffer) == 144, "native stat buffer size");
_Static_assert(__builtin_offsetof(struct stat_buffer, mode) == 24, "native st_mode offset");
#define SERIAL_TERMINAL "/dev/ttyS0"
#else
_Static_assert(sizeof(struct stat_buffer) == 128, "native stat buffer size");
_Static_assert(__builtin_offsetof(struct stat_buffer, mode) == 16, "native st_mode offset");
#define SERIAL_TERMINAL "/dev/ttyAMA0"
#endif

static const char *const environment[] = {
    "HOME=/", "PATH=/bin", "TERM=dumb", "LC_ALL=C", "TZ=UTC0",
    "PS1=keruba$ ", "PS2=keruba> ", "HISTFILE=/dev/null", 0,
};

#define TEST(name, path, ...) {name, path, {__VA_ARGS__}, {0}}
#define BUSYBOX(name, ...) TEST(name, "/bin/busybox", "busybox", __VA_ARGS__)
#define SHELL(name, ...) TEST(name, "/bin/sh", "sh", __VA_ARGS__)
#define RAW(name, selector) TEST(name, "/m3/abi-probe", "abi-probe", selector)

static const struct test_case cases[] = {
    BUSYBOX("busybox-true", "true"),
    BUSYBOX("busybox-false", "false"),
    BUSYBOX("busybox-echo", "echo", "Keruba BusyBox"),
    RAW("m3-static-entry", "0"),
    TEST("m3-write-exit", "/m3/fixture", "fixture"),
    RAW("m3-bad-fd", "1"),
    RAW("m3-bad-range", "2"),
    RAW("m3-unknown-number", "3"),
    RAW("m3-deferred-call", "4"),
    {"busybox-files", "/bin/sh", {"sh", "/cases/files.sh"},
        {"/tmp/m4", "/tmp/m4/sub", "/tmp/m4/sub/payload", "/tmp/m4/link", "/tmp/m4/missing"}},
    BUSYBOX("busybox-missing", "cat", "/tmp/m4/missing"),
    SHELL("busybox-pipeline", "/cases/pipeline.sh"),
    {"busybox-descriptors", "/bin/sh", {"sh", "/cases/descriptors.sh"}, {"/tmp/m4-fd"}},
    TEST("busybox-shebang", "/cases/script-exec.sh", "script-exec.sh", "two words"),
    SHELL("busybox-signal", "-c", "kill -TERM $$"),
    SHELL("upstream-pipefail", "/cases/upstream-pipefail.sh"),
    SHELL("upstream-if-status", "/cases/upstream-if-status.sh"),
    SHELL("upstream-background-pipe", "/cases/upstream-background-pipe.sh"),
    SHELL("generated-17", "/cases/generated-17.sh"),
    SHELL("generated-93", "/cases/generated-93.sh"),
    SHELL("generated-513", "/cases/generated-513.sh"),
};

__attribute__((noreturn)) static void poweroff(void)
{
    CALL4(reboot, 0xfee1dead, 672274793, 0x4321fedc, 0);
    CALL1(exit, 125);
    __builtin_trap();
}

static void emit_bytes(const char *data, usize size)
{
    while (size != 0) {
        long count = CALL3(write, 1, data, size);
        if (count == -EINTR)
            continue;
        if (count <= 0)
            poweroff();
        data += count;
        size -= (usize)count;
    }
}

static void emit(const char *data)
{
    usize length = 0;
    while (data[length])
        ++length;
    emit_bytes(data, length);
}

static void number(unsigned value)
{
    char digits[10];
    usize index = sizeof(digits);
    do {
        digits[--index] = '0' + value % 10;
        value /= 10;
    } while (value != 0);
    emit_bytes(digits + index, sizeof(digits) - index);
}

static void emit_hex(const unsigned char *data, usize size)
{
    const char alphabet[] = "0123456789abcdef";
    char hex[2 * CHUNK_SIZE];
    for (usize i = 0; i < size; ++i) {
        hex[2 * i] = alphabet[data[i] >> 4];
        hex[2 * i + 1] = alphabet[data[i] & 15];
    }
    emit_bytes(hex, 2 * size);
}

__attribute__((noreturn)) static void fail(const char *operation)
{
    emit(PREFIX "error ");
    emit(operation);
    emit("\n");
    poweroff();
}

__attribute__((noreturn)) static void child_error(const char *operation)
{
    usize size = 0;
    while (operation[size])
        ++size;
    CALL3(write, 2, operation, size);
    CALL1(exit, 126);
    __builtin_trap();
}

static void dup_or_fail(int oldfd, int newfd)
{
    if (oldfd != newfd && CALL3(dup3, oldfd, newfd, 0) != newfd)
        child_error("collector: dup3 failed\n");
}

static unsigned wait_for(long pid)
{
    unsigned status = 0;
    long result;
    do {
        result = CALL4(wait4, pid, &status, 0, 0);
    } while (result == -EINTR);
    if (result != pid)
        fail("wait4");
    return status;
}

static void report_wait(unsigned status)
{
    unsigned signal = status & 0x7f;
    if (signal == 0) {
        emit(PREFIX "wait exit ");
        number((status >> 8) & 0xff);
    } else if (signal != 0x7f) {
        emit(PREFIX "wait signal ");
        number(signal);
        emit((status & 0x80) ? " core" : " no-core");
    } else {
        fail("unexpected wait status");
    }
    emit("\n");
}

static void collect(int stdout_fd, int stderr_fd)
{
    struct pollfd streams[] = {{stdout_fd, POLLIN, 0}, {stderr_fd, POLLIN, 0}};
    const char *const names[] = {"stdout", "stderr"};
    unsigned lengths[] = {0, 0};
    unsigned remaining = 2;

    while (remaining != 0) {
        long ready = CALL5(ppoll, streams, 2, 0, 0, 0);
        if (ready == -EINTR)
            continue;
        if (ready <= 0)
            fail("ppoll");
        for (int i = 0; i < 2; ++i) {
            if (streams[i].fd < 0 || streams[i].revents == 0)
                continue;
            unsigned char data[CHUNK_SIZE];
            long size = CALL3(read, streams[i].fd, data, sizeof(data));
            if (size == -EINTR)
                continue;
            if (size < 0 || size > (long)sizeof(data))
                fail("stream read");
            if (size == 0) {
                CALL1(close, streams[i].fd);
                streams[i].fd = -1;
                --remaining;
                emit(PREFIX "eof ");
                emit(names[i]);
                emit(" ");
                number(lengths[i]);
                emit("\n");
                continue;
            }
            if (lengths[i] > OUTPUT_LIMIT - (unsigned)size)
                fail("stream limit");
            lengths[i] += (unsigned)size;
            emit(PREFIX "data ");
            emit(names[i]);
            emit(" ");
            emit_hex(data, (usize)size);
            emit("\n");
        }
    }
}

static usize read_file(const char *path, unsigned char buffer[CHUNK_SIZE + 1])
{
    long fd = CALL4(openat, AT_FDCWD, path, 0, 0);
    if (fd < 0)
        fail("effect openat");
    usize size = 0;
    while (size < CHUNK_SIZE + 1) {
        long count = CALL3(read, fd, buffer + size, CHUNK_SIZE + 1 - size);
        if (count == -EINTR)
            continue;
        if (count < 0 || (usize)count > CHUNK_SIZE + 1 - size)
            fail("effect read");
        if (count == 0)
            break;
        size += (usize)count;
    }
    CALL1(close, fd);
    if (size > CHUNK_SIZE)
        fail("effect file limit");
    return size;
}

static void report_effect(const char *path)
{
    struct stat_buffer metadata;
    long result = CALL4(newfstatat, AT_FDCWD, path, &metadata, AT_SYMLINK_NOFOLLOW);
    if (result != 0 && result != -ENOENT)
        fail("effect newfstatat");

    unsigned char buffer[CHUNK_SIZE + 1];
    usize size = 0;
    if (result == 0) {
        switch (metadata.mode & S_IFMT) {
        case S_IFREG:
            size = read_file(path, buffer);
            break;
        case S_IFLNK:
            result = CALL4(readlinkat, AT_FDCWD, path, buffer, sizeof(buffer));
            if (result < 0 || result > CHUNK_SIZE)
                fail("effect readlinkat");
            size = (usize)result;
            break;
        case S_IFDIR:
            break;
        default:
            fail("effect unexpected file type");
        }
    }
    emit(PREFIX "effect ");
    emit(path);
    if (result == -ENOENT) {
        emit(" missing\n");
        return;
    }
    emit(" ");
    number(metadata.mode);
    emit(" ");
    if (size == 0)
        emit("-");
    else
        emit_hex(buffer, size);
    emit("\n");
}

static void run(const struct test_case *test)
{
    int out[2], err[2];
    emit(PREFIX "case ");
    emit(test->name);
    emit("\n");
    if (CALL2(pipe2, out, 0) != 0 || CALL2(pipe2, err, 0) != 0)
        fail("pipe2");
    long pid = CALL5(clone, SIGCHLD, 0, 0, 0, 0);
    if (pid < 0)
        fail("clone");
    if (pid == 0) {
        CALL1(close, out[0]);
        CALL1(close, err[0]);
        dup_or_fail(out[1], 1);
        dup_or_fail(err[1], 2);
        CALL1(close, out[1]);
        CALL1(close, err[1]);
        CALL3(execve, test->path, test->argv, environment);
        child_error("collector: execve failed\n");
    }
    CALL1(close, out[1]);
    CALL1(close, err[1]);
    collect(out[0], err[0]);
    report_wait(wait_for(pid));
    for (usize i = 0; test->effects[i]; ++i)
        report_effect(test->effects[i]);
    emit(PREFIX "case-end\n");
}

static void interactive(void)
{
    emit(PREFIX "interactive\n");
    long pid = CALL5(clone, SIGCHLD, 0, 0, 0, 0);
    if (pid < 0)
        fail("interactive clone");
    if (pid == 0) {
        if (CALL0(setsid) < 0)
            child_error("collector: setsid failed\n");
        long tty = CALL4(openat, AT_FDCWD, SERIAL_TERMINAL, O_RDWR, 0);
        if (tty < 0 || CALL3(ioctl, tty, TIOCSCTTY, 0) != 0)
            child_error("collector: controlling terminal failed\n");
        dup_or_fail((int)tty, 0);
        dup_or_fail((int)tty, 1);
        dup_or_fail((int)tty, 2);
        if (tty >= 3)
            CALL1(close, tty);
#if defined(__aarch64__)
        const usize cpu0 = 1;
        if (CALL3(sched_setaffinity, 0, sizeof(cpu0), &cpu0) != 0)
            child_error("collector: sched_setaffinity CPU 0 failed\n");
#endif
        const char *const argv[] = {"sh", "-i", 0};
        CALL3(execve, "/bin/sh", argv, environment);
        child_error("collector: interactive execve failed\n");
    }
    unsigned status = wait_for(pid);
    emit("\n" PREFIX "interactive-end\n");
    report_wait(status);
}

__attribute__((noreturn)) void collector_main(void)
{
    emit(PREFIX "begin\n");
    for (usize i = 0; i < sizeof(cases) / sizeof(cases[0]); ++i)
        run(&cases[i]);
    interactive();
    emit(PREFIX "end\n");
    poweroff();
}
