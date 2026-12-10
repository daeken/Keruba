/* SPDX-License-Identifier: MIT */
/*
 * Keruba Linux reference collector: trusted initramfs /init (PID 1).
 *
 * Runs /fixture as its one ordinary child with a pipe on fd 1, drains it to
 * EOF, waits for that child, and prints four framed lines on the console:
 *
 *   KERUBA-ORACLE v1 begin uid=0
 *   KERUBA-ORACLE v1 stdout len=11 eof=1 hex=4b4552554241204d33000a overflow=0
 *   KERUBA-ORACLE v1 exit kind=exited code=42
 *   KERUBA-ORACLE v1 end
 *
 * The frames carry facts, not a verdict: compat/run-linux-reference.py decides
 * whether they match the m3-write-exit observation. The collector never
 * interprets the fixture, never scrapes serial text, and never uses the
 * emulator's exit status.
 *
 * It assumes exactly one trusted, project-owned fixture as its only child. It
 * is not a sandbox: it does not defend against hostile children, extra
 * processes, fd attacks or output designed to confuse the frames.
 *
 * Bounds: a 512-byte capture with a saturating byte counter, and a 30-second
 * deadline enforced by polling the pipe and by a non-blocking reap in short
 * slices, so a child that closes stdout but never exits is still bounded. On
 * expiry (or a read or clock error) the child is SIGKILLed before it is
 * reaped, so no PID can be reused under the kill; the blocking reap that
 * follows a kill is safe because the child is already dead. The collector
 * then powers the guest off. The host runner enforces its own, separate
 * deadline.
 *
 * This program is Linux reference tooling, not Keruba code.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <string.h>
#include <sys/reboot.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define STORE_MAX 512
#define GUEST_DEADLINE_MS 30000

static long now_ms(void)
{
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0)
        return -1; /* errno is still the clock's; callers must check */
    return (long)ts.tv_sec * 1000L + ts.tv_nsec / 1000000L;
}

static void emit(const char *fmt, ...)
{
    char buf[2048];
    va_list ap;
    va_start(ap, fmt);
    int n = vsnprintf(buf, sizeof buf, fmt, ap);
    va_end(ap);
    if (n <= 0)
        return;
    if ((size_t)n >= sizeof buf)
        n = (int)sizeof buf - 1;
    const char *p = buf;
    size_t left = (size_t)n;
    while (left) {
        ssize_t w = write(1, p, left);
        if (w > 0) {
            p += w;
            left -= (size_t)w;
            continue;
        }
        if (w < 0 && errno == EINTR)
            continue;
        return; /* a zero-length write cannot make progress */
    }
}

static void infra(const char *stage, int err)
{
    emit("KERUBA-ORACLE v1 exit kind=infra stage=%s errno=%d\n", stage, err);
    emit("KERUBA-ORACLE v1 end\n");
}

int main(void)
{
    emit("KERUBA-ORACLE v1 begin uid=%ld\n", (long)getuid());

    int p[2];
    if (pipe(p) != 0) {
        infra("pipe", errno);
        return 100;
    }
    pid_t c = fork();
    if (c < 0) {
        infra("fork", errno);
        return 100;
    }
    if (c == 0) {
        close(p[0]);
        if (dup2(p[1], 1) < 0)
            _exit(102);
        if (p[1] != 1)
            close(p[1]);
        char *const argv[] = { "/fixture", NULL };
        char *const envp[] = { NULL };
        execve("/fixture", argv, envp);
        _exit(103);
    }
    close(p[1]);

    unsigned char store[STORE_MAX];
    size_t stored = 0;
    long observed = 0;
    int eof = 0;
    int timed_out = 0;
    int read_errno = 0;
    int clock_errno = 0;
    long start = now_ms();
    if (start < 0)
        clock_errno = errno;
    long deadline = start + GUEST_DEADLINE_MS;

    while (!clock_errno) {
        long now = now_ms();
        if (now < 0) {
            clock_errno = errno;
            break;
        }
        long left = deadline - now;
        if (left <= 0) {
            timed_out = 1;
            break;
        }
        struct pollfd pfd = { .fd = p[0], .events = POLLIN };
        int ready = poll(&pfd, 1, (int)(left < 1000 ? left : 1000));
        if (ready < 0) {
            if (errno == EINTR)
                continue;
            read_errno = errno;
            break;
        }
        if (ready == 0)
            continue;
        unsigned char tmp[128];
        ssize_t n = read(p[0], tmp, sizeof tmp);
        if (n > 0) {
            if (observed <= STORE_MAX) {
                observed += (long)n;
                if (observed > STORE_MAX)
                    observed = STORE_MAX + 1;
            }
            for (ssize_t i = 0; i < n; i++)
                if (stored < STORE_MAX)
                    store[stored++] = tmp[i];
            continue;
        }
        if (n == 0) {
            eof = 1;
            break;
        }
        if (errno == EINTR)
            continue;
        read_errno = errno;
        break;
    }
    close(p[0]);
    if (!eof || clock_errno)
        kill(c, SIGKILL); /* child is still unreaped, so this PID is ours */

    /* Reap under the same deadline: a child that closed stdout and then hung
     * cannot hold PID 1 in a blocking wait past the guest bound. */
    int status = 0;
    int wait_errno = 0;
    pid_t w = 0;
    for (;;) {
        w = waitpid(c, &status, WNOHANG);
        if (w == c)
            break;
        if (w < 0) {
            if (errno == EINTR)
                continue;
            wait_errno = errno;
            break;
        }
        long now = now_ms();
        if (now < 0) {
            clock_errno = errno;
            kill(c, SIGKILL);
            do {
                w = waitpid(c, &status, 0);
            } while (w < 0 && errno == EINTR);
            break;
        }
        if (now >= deadline) {
            timed_out = 1;
            kill(c, SIGKILL); /* still unreaped: the PID cannot be reused */
            do {
                w = waitpid(c, &status, 0);
            } while (w < 0 && errno == EINTR);
            break;
        }
        struct timespec slice = { .tv_sec = 0, .tv_nsec = 5 * 1000 * 1000 };
        nanosleep(&slice, NULL);
    }

    char hex[2 * STORE_MAX + 1];
    size_t k = 0;
    for (size_t i = 0; i < stored; i++)
        k += (size_t)snprintf(hex + k, sizeof hex - k, "%02x", store[i]);
    hex[k] = '\0';
    emit("KERUBA-ORACLE v1 stdout len=%ld eof=%d hex=%s overflow=%d\n",
         observed, eof, hex, observed > (long)stored);

    if (timed_out)
        emit("KERUBA-ORACLE v1 exit kind=timeout\n");
    else if (clock_errno)
        infra("clock", clock_errno);
    else if (read_errno)
        infra("read", read_errno);
    else if (w != c)
        infra("wait", wait_errno);
    else if (WIFEXITED(status))
        emit("KERUBA-ORACLE v1 exit kind=exited code=%d\n", WEXITSTATUS(status));
    else if (WIFSIGNALED(status))
        emit("KERUBA-ORACLE v1 exit kind=signaled sig=%d\n", WTERMSIG(status));
    else
        emit("KERUBA-ORACLE v1 exit kind=other status=%d\n", status);

    emit("KERUBA-ORACLE v1 end\n");
    sync();
    reboot(RB_POWER_OFF);
    for (;;)
        pause();
}
