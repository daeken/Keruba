/* SPDX-License-Identifier: MIT */
/* Guest-driven UNIX98 PTY lifecycle and line discipline regression. */
#include "raw-call.h"

struct pollfd {
    int fd;
    short events;
    short revents;
};
struct action {
    void (*handler)(int);
    unsigned long flags, restorer, mask;
};
static char slave_path[] = "/dev/pts/0";
static unsigned ptyno, lock, seen, available;
static unsigned char old[36], raw[36], buffer[128];
static unsigned char line[5001];
static int syncpipe[2], status;
static const long pause_time[2] = {0, 100000000};
static const long no_timeout[2] = {0, 0};
static void got_int(int sig) {
    if (sig == 2)
        seen = 1;
}
static const struct action action = {got_int, 0, 0, 0};
static long fail(int stage) {
    char digits[3];
    digits[0] = (char)('0' + stage / 10);
    digits[1] = (char)('0' + stage % 10);
    digits[2] = '\n';
    call(64, 1, (long)"pty-guest-fail ", 15, 0, 0, 0);
    call(64, 1, (long)digits, 3, 0, 0, 0);
    return 1;
}
#define CHECK(x, n)                                                                            \
    do {                                                                                       \
        if (!(x))                                                                              \
            return fail(n);                                                                    \
    } while (0)
static long openpath(const char *path, long flags) {
    return call(56, -100, (long)path, flags, 0, 0, 0);
}
static long closefd(long fd) { return call(57, fd, 0, 0, 0, 0, 0); }
static long ioctl(long fd, long req, void *arg) {
    return call(29, fd, req, (long)arg, 0, 0, 0);
}
static long poll_input(int fd) {
    struct pollfd p;
    p.fd = fd;
    p.events = 1;
    p.revents = 0;
    long n = call(73, (long)&p, 1, 0, 0, 0, 0);
    return n == 1 && (p.revents & 1) != 0;
}
static long poll_hup(int fd) {
    struct pollfd p;
    p.fd = fd;
    p.events = 1;
    p.revents = 0;
    long n = call(73, (long)&p, 1, (long)no_timeout, 0, 0, 0);
    return n == 1 && (p.revents & 0x10) != 0;
}
long guest_main(long argc, char **argv) {
    (void)argc;
    (void)argv;
    long m = openpath("/dev/ptmx", 0x102);
    CHECK(m >= 0, 1); /* O_RDWR|O_NOCTTY */
    CHECK(ioctl(m, 0x80045430, &ptyno) == 0 && ptyno < 4, 2);
    slave_path[9] = (char)('0' + ptyno);
    lock = 0;
    CHECK(ioctl(m, 0x80045439, &lock) == 0 && lock == 1, 3);
    CHECK(openpath(slave_path, 0x102) == -5, 4);
    lock = 0;
    CHECK(ioctl(m, 0x40045431, &lock) == 0, 5);
    CHECK(ioctl(m, 0x80045439, &lock) == 0 && lock == 0, 6);
    long s = openpath(slave_path, 0x102);
    CHECK(s >= 0, 7);
    CHECK(call(64, m, (long)"ab\177c\r", 5, 0, 0, 0) == 5, 8);
    CHECK(poll_input((int)s), 52);
    CHECK(ioctl(m, 0x541b, &available) == 0 && available == 8, 48); /* FIONREAD */
    CHECK(ioctl(s, 0x541b, &available) == 0 && available == 3, 49);
    CHECK(call(63, m, (long)buffer, 8, 0, 0, 0) == 8, 9);
    const char *echo = "ab\b \bc\r\n";
    for (int i = 0; i < 8; i++)
        CHECK(buffer[i] == (unsigned char)echo[i], 10);
    CHECK(call(63, s, (long)buffer, 8, 0, 0, 0) == 3 && buffer[0] == 'a' && buffer[1] == 'c' &&
              buffer[2] == '\n',
          11);
    CHECK(ioctl(s, 0x5401, old) == 0, 12);
    for (int i = 0; i < 36; i++) {
        raw[i] = old[i];
    }
    /* Canonical input keeps 4095 data bytes and consumes through newline.
       The next record must arrive without an intervening read of junk. */
    raw[12] &= (unsigned char)~8;
    CHECK(ioctl(s, 0x5402, raw) == 0, 54);
    for (usize i = 0; i < 5000; i++)
        line[i] = 'x';
    line[5000] = '\n';
    CHECK(call(64, m, (long)line, sizeof(line), 0, 0, 0) == sizeof(line), 55);
    CHECK(poll_input((int)s), 56);
    CHECK(call(63, s, (long)line, sizeof(line), 0, 0, 0) == 4096 && line[4095] == '\n', 57);
    for (usize i = 0; i < 4095; i++)
        CHECK(line[i] == 'x', 58);
    CHECK(call(64, m, (long)"z\n", 2, 0, 0, 0) == 2, 59);
    CHECK(call(63, s, (long)buffer, 8, 0, 0, 0) == 2 && buffer[0] == 'z' && buffer[1] == '\n',
          60);
    raw[12] &= (unsigned char)~11;
    raw[23] = 2;
    CHECK(ioctl(s, 0x5402, raw) == 0, 13);
    CHECK(call(64, m, (long)"Q\003", 2, 0, 0, 0) == 2, 14);
    CHECK(poll_input((int)s), 53);
    CHECK(ioctl(s, 0x541b, &available) == 0 && available == 2, 50);
    CHECK(ioctl(m, 0x541b, &available) == 0 && available == 0, 51);
    CHECK(call(63, s, (long)buffer, 2, 0, 0, 0) == 2 && buffer[0] == 'Q' && buffer[1] == 3, 15);
    CHECK(ioctl(s, 0x5402, old) == 0, 16);
    CHECK(call(24, m, 10, 0, 0, 0, 0) == 10, 17); /* dup3 master */
    CHECK(call(59, (long)syncpipe, 0, 0, 0, 0, 0) == 0, 18);
    long pid = call(220, 17, 0, 0, 0, 0, 0);
    CHECK(pid >= 0, 19);
    if (pid == 0) {
        closefd(m);
        closefd(10);
        closefd(s);
        closefd(syncpipe[0]);
        long leader = call(157, 0, 0, 0, 0, 0, 0); /* setsid */
        CHECK(leader > 0, 20);
        s = openpath(slave_path, 2);
        CHECK(s >= 0, 21);
        CHECK(ioctl(s, 0x540e, 0) == 0, 22); /* TIOCSCTTY */

        /* A nonleader can detach without clearing the session's foreground PTY. */
        long detached = call(220, 17, 0, 0, 0, 0, 0);
        CHECK(detached >= 0, 61);
        int foreground = 0;
        if (detached == 0) {
            closefd(syncpipe[1]);
            long tty = openpath("/dev/tty", 0x102);
            CHECK(tty >= 0 && closefd(tty) == 0, 62);
            CHECK(ioctl(s, 0x540f, &foreground) == 0 && foreground == leader, 63); /* TIOCGPGRP */
            CHECK(ioctl(s, 0x5422, 0) == 0, 64); /* TIOCNOTTY */
            CHECK(openpath("/dev/tty", 0x102) == -6, 65); /* ENXIO */
            CHECK(ioctl(s, 0x540f, &foreground) == -25, 66); /* ENOTTY */
            CHECK(ioctl(s, 0x5422, 0) == -25, 67);
            return 0;
        }
        CHECK(call(260, detached, (long)&status, 0, 0, 0, 0) == detached && status == 0, 68);
        CHECK(ioctl(s, 0x540f, &foreground) == 0 && foreground == leader, 69);

        CHECK(call(134, 2, (long)&action, 0, 8, 0, 0) == 0, 23);
        CHECK(call(64, syncpipe[1], (long)"R", 1, 0, 0, 0) == 1, 24);
        long n = call(63, s, (long)buffer, 1, 0, 0, 0);
        CHECK(n == -4 && seen == 1, 25);
        CHECK(call(64, syncpipe[1], (long)"A", 1, 0, 0, 0) == 1, 26);
        return 0;
    }
    CHECK(closefd(s) == 0 && closefd(m) == 0 && closefd(syncpipe[1]) == 0, 27);
    CHECK(call(63, syncpipe[0], (long)buffer, 1, 0, 0, 0) == 1 && buffer[0] == 'R', 28);
    CHECK(call(101, (long)pause_time, 0, 0, 0, 0, 0) == 0, 29);
    CHECK(call(64, 10, (long)"\003", 1, 0, 0, 0) == 1, 30);
    CHECK(call(63, syncpipe[0], (long)buffer, 1, 0, 0, 0) == 1 && buffer[0] == 'A', 31);
    CHECK(call(260, pid, (long)&status, 0, 0, 0, 0) == pid && status == 0, 32);
    CHECK(poll_hup(10), 33);
    CHECK(call(63, 10, (long)buffer, 2, 0, 0, 0) == 2 && buffer[0] == '^' && buffer[1] == 'C',
          34);
    CHECK(call(63, 10, (long)buffer, 1, 0, 0, 0) == -5, 35);
    CHECK(closefd(10) == 0 && closefd(syncpipe[0]) == 0, 36);
    CHECK(openpath(slave_path, 0x102) == -2, 37);
    m = openpath("/dev/ptmx", 0x102);
    CHECK(m >= 0, 38);
    CHECK(ioctl(m, 0x80045430, &ptyno) == 0 && ptyno < 4, 39);
    slave_path[9] = (char)('0' + ptyno);
    lock = 0;
    CHECK(ioctl(m, 0x40045431, &lock) == 0, 40);
    s = openpath(slave_path, 0x102);
    CHECK(s >= 0, 41);
    CHECK(closefd(m) == 0, 42);
    CHECK(poll_hup((int)s), 43);
    CHECK(call(63, s, (long)buffer, 1, 0, 0, 0) == 0, 44);
    CHECK(call(64, s, (long)"x", 1, 0, 0, 0) == -5, 45);
    CHECK(closefd(s) == 0, 46);
    CHECK(call(64, 1, (long)"pty-guest-ok\n", 13, 0, 0, 0) == 13, 47);
    return 0;
}
