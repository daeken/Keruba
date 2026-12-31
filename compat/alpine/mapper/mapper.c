/* SPDX-License-Identifier: MIT */
/* Raw AArch64 Linux mapping and synchronous fault probe. */
#include "raw-call.h"

enum {
    IOCTL = 29, TCGETS = 0x5401, TCSETSW = 0x5403,
    OPENAT = 56, CLOSE = 57, WRITE = 64, EXIT = 93, RT_SIGACTION = 134,
    MOUNT = 40, MUNMAP = 215, CLONE = 220, MMAP = 222, WAIT4 = 260,
    AT_FDCWD = -100, O_WRONLY = 1, O_PATH = 010000000, MS_NOEXEC = 8,
    READ = 1, EXECUTE = 4, READ_WRITE = 3,
    PRIVATE = 2, FIXED = 0x10, ANONYMOUS = 0x20, FIXED_NOREPLACE = 0x100000,
    CHLD = 17, BUS = 7, BUS_ADRERR = 2, SA_SIGINFO = 4,
    EPERM = 1, EBADF = 9, EACCES = 13, EEXIST = 17,
    PAGE = 4096, HANDLED = 42,
};

struct siginfo {
    int signal, error, code, padding;
    void *address;
};

struct action {
    void (*handler)(int, const struct siginfo *);
    unsigned long flags, restorer, mask;
};

static volatile unsigned char *expected;

static void on_bus(int signal, const struct siginfo *info) {
    int good = signal == BUS && info->signal == BUS && info->code == BUS_ADRERR &&
               info->address == (void *)expected;
    call(EXIT, good ? HANDLED : 99, 0, 0, 0, 0, 0);
    for (;;) {}
}

#define SAY(s) call(WRITE, 1, (long)(s), sizeof(s) - 1, 0, 0, 0)
#define REQUIRE(test, name) do { if (!(test)) { SAY("FAIL " name "\n"); return 1; } } while (0)

long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    long fd = call(OPENAT, AT_FDCWD, (long)"/code", 0, 0, 0, 0);
    REQUIRE(fd >= 0, "open mapping source");

    long path = call(OPENAT, AT_FDCWD, (long)"/code", O_PATH, 0, 0, 0);
    REQUIRE(path >= 0, "open O_PATH");
    REQUIRE(call(MMAP, 0, PAGE, EXECUTE | READ, PRIVATE, path, 0) == -EBADF, "O_PATH mmap");
    REQUIRE(call(CLOSE, path, 0, 0, 0, 0, 0) == 0, "close O_PATH");
    long writer = call(OPENAT, AT_FDCWD, (long)"/code", O_WRONLY, 0, 0, 0);
    REQUIRE(writer >= 0, "open O_WRONLY");
    REQUIRE(call(MMAP, 0, PAGE, EXECUTE | READ, PRIVATE, writer, 0) == -EACCES, "O_WRONLY mmap");
    REQUIRE(call(CLOSE, writer, 0, 0, 0, 0, 0) == 0, "close O_WRONLY");

    long addr = call(MMAP, 0, 3 * PAGE, EXECUTE | READ, PRIVATE, fd, 0);
    REQUIRE(addr >= 0, "reserve file range");
    volatile unsigned char *map = (void *)addr;
    long (*code)(void) = (void *)addr;
    REQUIRE(code() == 42 && map[8] == 0, "executable file bytes and partial EOF");
    REQUIRE(call(MMAP, addr + PAGE, PAGE, READ_WRITE, FIXED_NOREPLACE | ANONYMOUS | PRIVATE, -1, 0)
            == -EEXIST, "MAP_FIXED_NOREPLACE on past-EOF reservation");

    expected = map + PAGE;
    const struct action action = {on_bus, SA_SIGINFO, 0, 0};
    REQUIRE(call(RT_SIGACTION, BUS, (long)&action, 0, 8, 0, 0) == 0, "install SIGBUS handler");
    long pid = call(CLONE, CHLD, 0, 0, 0, 0, 0);
    int status = 0;
    REQUIRE(pid >= 0, "fork EOF mapping");
    if (!pid)
        return *expected;
    REQUIRE(call(WAIT4, pid, (long)&status, 0, 0, 0, 0) == pid &&
            status == (HANDLED << 8), "child siginfo signal, code, and address");

    REQUIRE(call(MMAP, addr + PAGE, PAGE, READ_WRITE, FIXED | ANONYMOUS | PRIVATE, -1, 0)
            == addr + PAGE && map[PAGE] == 0, "anonymous fixed overlay");
    REQUIRE(call(MMAP, addr + 2 * PAGE, PAGE, READ_WRITE, FIXED | PRIVATE, fd, 0)
            == addr + 2 * PAGE && map[2 * PAGE] == 0x40, "file private fixed overlay");
    map[2 * PAGE] = 0;
    REQUIRE(code() == 42 && map[0] == 0x40, "private overlay isolation");
    REQUIRE(call(MMAP, addr, PAGE, READ_WRITE, FIXED | PRIVATE, fd, 0) == addr &&
            map[0] == 0x40, "fixed replacement of resident executable page");
    map[0] = 0xff;
    REQUIRE(map[2 * PAGE] == 0, "replacement retains neighboring private page");
    REQUIRE(call(MUNMAP, addr, 3 * PAGE, 0, 0, 0, 0) == 0, "munmap overlays");
    REQUIRE(call(CLOSE, fd, 0, 0, 0, 0, 0) == 0, "close mapping source");

    REQUIRE(call(MOUNT, (long)"proc", (long)"/proc", (long)"proc", MS_NOEXEC, 0, 0)
            == 0, "mount noexec");
    long proc = call(OPENAT, AT_FDCWD, (long)"/proc/self/status", 0, 0, 0, 0);
    REQUIRE(proc >= 0, "open file on noexec mount");
    REQUIRE(call(MMAP, 0, PAGE, EXECUTE | READ, PRIVATE, proc, 0) == -EPERM, "noexec mmap");
    REQUIRE(call(CLOSE, proc, 0, 0, 0, 0, 0) == 0, "close noexec file");
    // Linux announces the end of PID 1 on this same UART immediately.
    // Reapply the unchanged termios with drain so the final CRLF reaches
    // the host before the kernel starts printing the exit status.
    unsigned terminal[9];
    REQUIRE(call(IOCTL, 1, TCGETS, (long)terminal, 0, 0, 0) == 0, "console attributes");
    REQUIRE(SAY("file-mmap-ok\n") == sizeof("file-mmap-ok\n") - 1, "console write");
    REQUIRE(call(IOCTL, 1, TCSETSW, (long)terminal, 0, 0, 0) == 0, "console drain");
    return 0;
}
