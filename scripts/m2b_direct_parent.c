/*
 * m2b_direct_parent.c: one small, disarm-by-default native direct parent.
 *
 * WHAT THIS IS
 *   The narrowest native direct-parent cut that still runs one literal child
 *   under real direct ownership. It forks exactly one literal child, gives it
 *   exactly three standard descriptors (fd 0 is /dev/null; fd 1 and fd 2 are
 *   two separate pipes this process created), detects an exec failure through
 *   a close-on-exec status pipe (EOF there means the child exec'd or died
 *   before exec), then drains both output pipes and the exact child's wait
 *   status without blocking. It accepts the result only when all five
 *   observations agree: the raw wait status is a clean exit 0, stdout is
 *   exactly the five bytes "pass\n", stdout reached EOF, stderr is empty and
 *   stderr reached EOF.
 *
 *   The child is one arbitrary literal executable, not a verifier: the fixture
 *   runs a benign stand-in, and no verifier, policy helper or collector exists
 *   in this cut.
 *
 * WHAT IT DELIBERATELY LACKS (this cut)
 *   No console, tty, termios or input descriptor. No STOP/ACCEPT frame
 *   parser, registration or veto. No operator, record, custody, UTC or clock
 *   source. No actual verifier, policy helper, collector, QEMU or capture
 *   session. No release table, no rewriter, no second child, no signal
 *   forwarding, no handoff target and no other process's pids. No eligibility
 *   object and no transferable token: the word "verified" is one
 *   process-local observation line, not a grant, and nothing reads it.
 *
 * CHILD CLEANUP
 *   After the fork, every refusal path, including a fault found before the
 *   drain loop starts, makes exactly one termination attempt before it prints
 *   its line: SIGTERM, then a wait of at most KBP_TERM_MS; only if the child
 *   is still unreaped when that window closes, one SIGKILL and a further wait
 *   of at most KBP_KILL_MS. SIGKILL is sent at most once and never before the
 *   TERM window has closed; a fault during the TERM wait stops cleanup before
 *   any SIGKILL. That attempt can fail -- a child that survives both signals,
 *   or a wait that never completes -- and a child still unreaped after it is
 *   reported as wait rather than as whatever fault came first. Nothing here
 *   can promise a child is gone.
 *
 *   No closefrom is called: descriptors this process inherits are left as they
 *   were, so a launcher must open its own descriptors close-on-exec.
 *
 * BUILD
 *   /usr/bin/clang -arch arm64 -std=c11 -Os -Wall -Wextra -Werror \
 *     -DKBP_VERIFIER=NULL -DKBP_BUDGET_MS=0 \
 *     -o kb-m2b-direct-parent m2b_direct_parent.c
 *   KBP_VERIFIER is the one literal path of the child to exec; NULL makes the
 *   production shape disarmed, which returns 2 before any open, fork or exec.
 *   KBP_BUDGET_MS bounds exec confirmation and observation only. It is not a
 *   bound on the run: cleanup may extend up to KBP_TERM_MS + KBP_KILL_MS
 *   (about 4 s) past the deadline, and the final line is a plain blocking
 *   write to stdout that is neither rechecked after it succeeds nor bounded
 *   above. Both are compile-time literals: there is no argument, environment,
 *   file or other runtime override. The fixture driver compiles this same
 *   source with a literal stand-in path and a small budget in its own scratch
 *   directory.
 *
 * OUTPUT
 *   Disarmed or extra argv: exit 2, no output, no effects.
 *   Otherwise exactly one bounded line on stdout and nothing on stderr:
 *     verified
 *     refuse:<reason>
 *   Reasons: case exec setup status output stderr io deadline wait cleanup.
 *   Exit 0 only for "verified"; every refusal exits 1. The line is bounded
 *   (<= KBP_LINE_CAP bytes) and a failed final write is itself a refusal.
 *
 * ORDER OF CHECKS
 *   The first fault observed wins, except that a failure to terminate and reap
 *   the owned child is reported as wait even when another fault came first.
 *   The case and budget checks run before any effect; the setup, exec,
 *   deadline and io faults after the fork all leave through the same teardown,
 *   which attempts the one termination and reap before the line is printed, so
 *   none of them can skip cleanup the way a refusal placed before the drain
 *   loop would.
 */

#define _DARWIN_C_SOURCE 1

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/types.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#ifndef KBP_VERIFIER
#error "define KBP_VERIFIER (NULL when disarmed)"
#endif
#ifndef KBP_BUDGET_MS
#error "define KBP_BUDGET_MS (0 when disarmed)"
#endif

#define KBP_PASS "pass\n"
#define KBP_PASS_LEN 5u
#define KBP_OUT_CAP 32u
#define KBP_ERR_CAP 64u
#define KBP_LINE_CAP 64u
#define KBP_PATH_CAP 1024u
#define KBP_POLL_MS 10
#define KBP_TERM_MS 2000
#define KBP_KILL_MS 2000
#define KBP_MAX_ITER 1000000L
#define KBP_YIELD_NS 1000000L

struct kbp_child {
    pid_t pid;
    int reaped;
    int status;
    unsigned char out[KBP_OUT_CAP];
    size_t out_len;
    int out_eof;
    int out_over;
    int out_io;
    unsigned char err[KBP_ERR_CAP];
    size_t err_len;
    int err_eof;
    int err_over;
    int err_io;
};

static int64_t kbp_now_ns(void)
{
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0)
        return -1;
    return (int64_t)ts.tv_sec * 1000000000LL + (int64_t)ts.tv_nsec;
}

static int kbp_write_all(int fd, const char *buf, size_t len)
{
    while (len != 0u) {
        ssize_t n = write(fd, buf, len);
        if (n > 0) {
            buf += (size_t)n;
            len -= (size_t)n;
            continue;
        }
        if (n < 0 && errno == EINTR)
            continue;
        return -1;
    }
    return 0;
}

static int kbp_line(const char *text)
{
    char line[KBP_LINE_CAP + 1u];
    size_t n = strlen(text);
    if (n > KBP_LINE_CAP)
        return -1;
    memcpy(line, text, n);
    line[n] = '\n';
    return kbp_write_all(1, line, n + 1u);
}

static int kbp_refuse(const char *reason)
{
    char text[KBP_LINE_CAP + 1u];
    size_t r = strlen(reason);
    if (r > KBP_LINE_CAP - 8u)
        r = KBP_LINE_CAP - 8u;
    memcpy(text, "refuse:", 7u);
    memcpy(text + 7u, reason, r);
    text[7u + r] = '\0';
    (void)kbp_line(text);
    return 1;
}

static int kbp_path_ok(const char *path)
{
    size_t n, i;
    if (path == NULL)
        return 0;
    n = strlen(path);
    if (n == 0u || n >= KBP_PATH_CAP || path[0] != '/')
        return 0;
    for (i = 0; i < n; i++) {
        unsigned char c = (unsigned char)path[i];
        if (c < 0x20u || c == 0x7fu)
            return 0;
    }
    return 1;
}

static int kbp_set_flag(int fd, int get, int set, int value)
{
    int flags = fcntl(fd, get);
    if (flags < 0)
        return -1;
    if ((flags & value) == value)
        return 0;
    return fcntl(fd, set, flags | value);
}

static void kbp_drain(int fd, unsigned char *buf, size_t cap, size_t *len,
                      int *eof, int *over, int *io)
{
    unsigned char chunk[64];
    for (;;) {
        ssize_t n = read(fd, chunk, sizeof chunk);
        size_t take;
        if (n > 0) {
            take = (size_t)n;
            if (*len + take > cap) {
                *over = 1;
                take = cap - *len;
            }
            memcpy(buf + *len, chunk, take);
            *len += take;
            if (*over)
                return;
            continue;
        }
        if (n == 0) {
            *eof = 1;
            return;
        }
        if (errno == EINTR)
            continue;
        if (errno == EAGAIN || errno == EWOULDBLOCK)
            return;
        *io = 1;
        return;
    }
}

/* One bounded confirmation of the exec. Returns 1 when the close-on-exec
 * status pipe reached EOF (the child exec'd or died before exec), 0 when the
 * child reported an exec error through it, -1 on deadline, -2 on io fault. */
static int kbp_exec_stage(int fd, int64_t deadline, int *exec_errno)
{
    for (;;) {
        struct pollfd p;
        int64_t now = kbp_now_ns();
        int64_t left_ms;
        int timeout, n, e = 0;
        ssize_t r;
        if (now < 0)
            return -2;
        if (now >= deadline)
            return -1;
        left_ms = (deadline - now) / 1000000LL;
        timeout = left_ms <= 0 ? 0
                 : (left_ms < KBP_POLL_MS ? (int)left_ms : KBP_POLL_MS);
        p.fd = fd;
        p.events = POLLIN;
        p.revents = 0;
        n = poll(&p, 1, timeout);
        if (n < 0) {
            if (errno == EINTR)
                continue;
            return -2;
        }
        if (n == 0)
            continue;
        r = read(fd, &e, sizeof e);
        if (r == (ssize_t)sizeof e) {
            *exec_errno = e;
            return 0;
        }
        if (r == 0)
            return 1;
        if (r < 0 && (errno == EAGAIN || errno == EWOULDBLOCK ||
                      errno == EINTR))
            continue;
        return -2;
    }
}

/*
 * Wait until pid is reaped or deadline passes. Returns 0 once reaped
 * (ch->status holds the raw wait status), 1 when the deadline passes with the
 * child still unreaped, and -1 on a fault (waitpid failed with anything but
 * EINTR, or the monotonic clock failed). The values stay distinct so the
 * caller can tell a closed window from a reason to stop asking.
 */
static int kbp_wait_until(pid_t pid, struct kbp_child *ch, int64_t deadline)
{
    for (;;) {
        int st = 0;
        pid_t r = waitpid(pid, &st, WNOHANG);
        int64_t now;
        struct timespec ts;
        if (r == pid) {
            ch->reaped = 1;
            ch->status = st;
            return 0;
        }
        if (r < 0 && errno != EINTR)
            return -1;
        now = kbp_now_ns();
        if (now < 0)
            return -1;
        if (now >= deadline)
            return ch->reaped != 0 ? 0 : 1;
        ts.tv_sec = 0;
        ts.tv_nsec = KBP_YIELD_NS;
        (void)nanosleep(&ts, NULL);
    }
}

static int kbp_reap(pid_t pid, struct kbp_child *ch)
{
    int64_t start = kbp_now_ns();
    int r;
    if (start < 0)
        return -1;
    if (kill(pid, SIGTERM) != 0 && errno != ESRCH)
        return -1;
    r = kbp_wait_until(pid, ch, start + (int64_t)KBP_TERM_MS * 1000000LL);
    if (r < 0)
        return -1;
    if (r == 0)
        return 0;
    /* The TERM window closed with the child still unreaped: escalate once.
       This is the only SIGKILL this file sends, and never more than once. */
    if (kill(pid, SIGKILL) != 0 && errno != ESRCH)
        return -1;
    r = kbp_wait_until(pid, ch,
                       start + (int64_t)(KBP_TERM_MS + KBP_KILL_MS) *
                                   1000000LL);
    return r == 0 ? 0 : -1;
}

static int kbp_run(const char *path)
{
    struct kbp_child ch;
    int nullfd = -1, outp[2] = {-1, -1}, errp[2] = {-1, -1};
    int execp[2] = {-1, -1};
    int64_t start, deadline;
    const char *fault = NULL;
    int exec_errno = 0;
    long iter;

    memset(&ch, 0, sizeof ch);
    ch.pid = -1;

    if (!kbp_path_ok(path))
        return kbp_refuse("case");
    if ((int64_t)KBP_BUDGET_MS <= 0)
        return kbp_refuse("case");
    start = kbp_now_ns();
    if (start < 0)
        return kbp_refuse("setup");
    deadline = start + (int64_t)KBP_BUDGET_MS * 1000000LL;

    nullfd = open("/dev/null", O_RDONLY | O_CLOEXEC);
    if (nullfd < 0) {
        fault = "setup";
        goto done;
    }
    if (pipe(outp) != 0 || pipe(errp) != 0 || pipe(execp) != 0) {
        fault = "setup";
        goto done;
    }
    if (kbp_set_flag(outp[0], F_GETFD, F_SETFD, FD_CLOEXEC) != 0 ||
        kbp_set_flag(errp[0], F_GETFD, F_SETFD, FD_CLOEXEC) != 0 ||
        kbp_set_flag(execp[0], F_GETFD, F_SETFD, FD_CLOEXEC) != 0 ||
        kbp_set_flag(outp[1], F_GETFD, F_SETFD, FD_CLOEXEC) != 0 ||
        kbp_set_flag(errp[1], F_GETFD, F_SETFD, FD_CLOEXEC) != 0 ||
        kbp_set_flag(execp[1], F_GETFD, F_SETFD, FD_CLOEXEC) != 0) {
        fault = "setup";
        goto done;
    }

    ch.pid = fork();
    if (ch.pid < 0) {
        ch.pid = -1;
        fault = "setup";
        goto done;
    }
    if (ch.pid == 0) {
        if (dup2(nullfd, 0) < 0 || dup2(outp[1], 1) < 0 ||
            dup2(errp[1], 2) < 0)
            _exit(125);
        if (nullfd > 2)
            close(nullfd);
        if (outp[0] > 2)
            close(outp[0]);
        if (outp[1] > 2)
            close(outp[1]);
        if (errp[0] > 2)
            close(errp[0]);
        if (errp[1] > 2)
            close(errp[1]);
        if (execp[0] > 2)
            close(execp[0]);
        {
            char *const args[] = {(char *)path, NULL};
            char *const envv[] = {(char *)"LC_ALL=C", NULL};
            execve(path, args, envv);
        }
        {
            int e = errno;
            (void)write(execp[1], &e, sizeof e);
        }
        _exit(127);
    }

    (void)close(nullfd);
    nullfd = -1;
    (void)close(outp[1]);
    outp[1] = -1;
    (void)close(errp[1]);
    errp[1] = -1;
    (void)close(execp[1]);
    execp[1] = -1;
    if (kbp_set_flag(outp[0], F_GETFL, F_SETFL, O_NONBLOCK) != 0 ||
        kbp_set_flag(errp[0], F_GETFL, F_SETFL, O_NONBLOCK) != 0 ||
        kbp_set_flag(execp[0], F_GETFL, F_SETFL, O_NONBLOCK) != 0) {
        fault = "setup";
        goto done;
    }
    {
        int r = kbp_exec_stage(execp[0], deadline, &exec_errno);
        (void)close(execp[0]);
        execp[0] = -1;
        if (r == 0) {
            fault = "exec";
            goto done;
        }
        if (r == -1) {
            fault = "deadline";
            goto done;
        }
        if (r == -2) {
            fault = "io";
            goto done;
        }
    }

    for (iter = 0;; iter++) {
        int64_t now;
        long timeout;
        if (iter > KBP_MAX_ITER) {
            fault = "io";
            break;
        }
        now = kbp_now_ns();
        if (now < 0) {
            fault = "io";
            break;
        }
        if (now >= deadline) {
            fault = "deadline";
            break;
        }
        if (ch.reaped == 0) {
            int st = 0;
            pid_t r = waitpid(ch.pid, &st, WNOHANG);
            if (r == ch.pid) {
                ch.reaped = 1;
                ch.status = st;
            } else if (r < 0 && errno != EINTR) {
                fault = "wait";
                break;
            }
        }
        if (ch.out_io != 0 || ch.err_io != 0) {
            fault = "io";
            break;
        }
        if (ch.err_over != 0 || ch.err_len != 0u) {
            fault = "stderr";
            break;
        }
        if (ch.out_over != 0 || ch.out_len > KBP_PASS_LEN) {
            fault = "output";
            break;
        }
        if (ch.out_len != 0u && memcmp(ch.out, KBP_PASS, ch.out_len) != 0) {
            fault = "output";
            break;
        }
        if (ch.reaped != 0 && ch.out_eof != 0 && ch.err_eof != 0)
            break;
        {
            int64_t left_ms = (deadline - now) / 1000000LL;
            struct pollfd pf[2];
            int n;
            timeout = left_ms <= 0 ? 0
                      : (left_ms < KBP_POLL_MS ? (int)left_ms : KBP_POLL_MS);
            pf[0].fd = ch.out_eof != 0 ? -1 : outp[0];
            pf[0].events = POLLIN;
            pf[0].revents = 0;
            pf[1].fd = ch.err_eof != 0 ? -1 : errp[0];
            pf[1].events = POLLIN;
            pf[1].revents = 0;
            n = poll(pf, 2, (int)timeout);
            if (n < 0) {
                if (errno == EINTR)
                    continue;
                fault = "io";
                break;
            }
            if (n > 0) {
                if (pf[0].revents != 0)
                    kbp_drain(outp[0], ch.out, KBP_OUT_CAP, &ch.out_len,
                              &ch.out_eof, &ch.out_over, &ch.out_io);
                if (pf[1].revents != 0)
                    kbp_drain(errp[0], ch.err, KBP_ERR_CAP, &ch.err_len,
                              &ch.err_eof, &ch.err_over, &ch.err_io);
            }
        }
    }

done:
    if (ch.pid > 0 && ch.reaped == 0) {
        if (kbp_reap(ch.pid, &ch) != 0)
            fault = "wait";
    }
    if (outp[0] >= 0)
        (void)close(outp[0]);
    if (outp[1] >= 0)
        (void)close(outp[1]);
    if (errp[0] >= 0)
        (void)close(errp[0]);
    if (errp[1] >= 0)
        (void)close(errp[1]);
    if (execp[0] >= 0)
        (void)close(execp[0]);
    if (execp[1] >= 0)
        (void)close(execp[1]);
    if (nullfd >= 0)
        (void)close(nullfd);
    if (fault != NULL)
        return kbp_refuse(fault);
    if (ch.reaped == 0)
        return kbp_refuse("wait");
    if (!WIFEXITED(ch.status) || WEXITSTATUS(ch.status) != 0)
        return kbp_refuse("status");
    if (ch.out_len != KBP_PASS_LEN || ch.out_eof == 0)
        return kbp_refuse("output");
    if (memcmp(ch.out, KBP_PASS, KBP_PASS_LEN) != 0)
        return kbp_refuse("output");
    if (ch.err_len != 0u || ch.err_eof == 0)
        return kbp_refuse("stderr");
    if (kbp_line("verified") != 0)
        return kbp_refuse("cleanup");
    return 0;
}

int main(int argc, char **argv)
{
    static const char *const kbp_case = KBP_VERIFIER;
    (void)argv;
    if (argc != 1)
        return 2;
    if (kbp_case == NULL)
        return 2;
    return kbp_run(kbp_case);
}
