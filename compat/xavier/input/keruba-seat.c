/* SPDX-License-Identifier: MIT */
/* Local control of the foreground Xavier Sway session over its serial tty. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <glob.h>
#include <sys/stat.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/wait.h>
#include <termios.h>
#include <time.h>
#include <unistd.h>
#include "seat-events.h"
#include "uinput-devices.h"
#ifdef KERUBA_PIXEL_MOUSE
#include "virtual-pointer.h"
static struct pixel_pointer *pointer;
#endif

static volatile sig_atomic_t stopping;

static void stop(int sig)
{
    stopping = sig;
}

static void help(void)
{
    puts("Type in the focused window. Ctrl-] then a key controls the desktop.");
    puts("  Enter new terminal   arrows focus   h/v split   f fullscreen   q close");
    puts("  i/j/k/l move pointer   Space click   r right click   p save HDMI still");
    puts("  ? help   Ctrl-] literal Ctrl-]   x return to serial shell");
}

static bool write_all(int fd, const void *data, size_t remaining)
{
    const unsigned char *p = data;
    while (remaining) {
        ssize_t n = write(fd, p, remaining);
        if (n < 0 && errno == EINTR && !stopping) continue;
        if (n < 0) return system_failure("write HDMI still");
        if (!n) return false;
        p += n;
        remaining -= (size_t)n;
    }
    return true;
}

/* This capture card supplies one complete 1080p I420 frame per read. */
static bool snapshot(void)
{
    static const char header[] = "YUV4MPEG2 W1920 H1080 F60:1 Ip A1:1 C420mpeg2 XCOLORRANGE=LIMITED\nFRAME\n";
    const size_t bytes = 1920 * 1080 * 3 / 2;
    unsigned char *pixels = malloc(bytes);
    if (!pixels) return system_failure("HDMI buffer");
    bool ok = false;
    int input = open("/dev/video0", O_RDONLY | O_CLOEXEC);
    if (input < 0) {
        perror("open /dev/video0");
        goto done;
    }
    ssize_t n = read(input, pixels, bytes);
    if (n < 0) perror("HDMI capture");
    close(input);
    if (n != (ssize_t)bytes) {
        if (n >= 0) fprintf(stderr, "short HDMI frame (%zd)\n", n);
        goto done;
    }
    char file[] = "/opt/screen-XXXXXX.y4m";
    int fd = mkstemps(file, 4);
    if (fd < 0) {
        perror("create HDMI still");
        goto done;
    }
    ok = write_all(fd, header, sizeof(header) - 1) && write_all(fd, pixels, bytes);
    if (close(fd)) ok = false;
    if (ok) printf("Saved HDMI still %s\n", file);
    else {
        fputs("incomplete HDMI still\n", stderr);
        unlink(file);
    }
done:
    free(pixels);
    return ok;
}

static int wait_child(pid_t child, int flags, int *status)
{
    int rc;
    do rc = waitpid(child, status, flags); while (rc < 0 && errno == EINTR);
    return rc;
}

/* The guest has no udev daemon. Only claim an empty seat, so that the
 * matching coldplug cleanup can remove precisely this pair's records. */
static bool empty_seat(void)
{
    const char *patterns[] = {"/dev/input/event*", "/run/udev/data/c13:*"};
    for (size_t i = 0; i < COUNT(patterns); ++i) {
        glob_t gl = {0};
        int rc = glob(patterns[i], GLOB_NOSORT, NULL, &gl);
        globfree(&gl);
        if (rc != GLOB_NOMATCH) {
            fputs("keruba-seat requires an unused input seat\n", stderr);
            return false;
        }
    }
    return true;
}

static bool metadata(const char *script, const char *action)
{
    pid_t pid = fork();
    if (pid < 0) return system_failure("coldplug fork");
    if (pid == 0) {
        execl("/bin/sh", "sh", script, action, "/", (char *)NULL);
        _exit(127);
    }
    int status;
    return wait_child(pid, 0, &status) > 0 && WIFEXITED(status) && !WEXITSTATUS(status);
}

/* The child owns seatd, Sway and the terminal. Start it only after both
 * devices are registered, so the normal coldplug scan can find them. */
static bool start_session(pid_t *child)
{
    int pipefd[2];
    if (pipe2(pipefd, O_CLOEXEC)) return system_failure("pipe");
    *child = fork();
    if (*child == 0) {
        int null = open("/dev/null", O_RDONLY);
        if (null < 0 || dup2(null, STDIN_FILENO) < 0 || dup2(pipefd[1], STDOUT_FILENO) < 0)
            _exit(126);
        close(null);
        execl("/opt/sway/start-desktop", "start-desktop", "--require-input", (char *)NULL);
        perror("start-desktop");
        _exit(127);
    }
    close(pipefd[1]);
    if (*child < 0) {
        close(pipefd[0]);
        return system_failure("fork");
    }
    FILE *messages = fdopen(pipefd[0], "r");
    if (!messages) {
        close(pipefd[0]);
        return system_failure("launcher messages");
    }
    char line[512];
    bool ready = false;
    while (!stopping && fgets(line, sizeof(line), messages)) {
        fputs(line, stdout);
        if (!strcmp(line, "Sway desktop ready on wayland-1 with Zink on NVK GV11B\n")) {
            ready = true;
            break;
        }
    }
    fclose(messages);
    if (!ready) fputs("Sway ended before the keyboard and pointer were ready\n", stderr);
    return ready;
}

static bool send_action(const int *fds, struct seat_action action)
{
    struct seat_batch b = seat_events(action);
    if (!b.count) return false;
    size_t bytes = b.count * sizeof(b.events[0]);
    ssize_t sent = write(fds[b.pointer], b.events, bytes);
    if (sent < 0) return system_failure("uinput write");
    if (sent != (ssize_t)bytes) {
        fputs("short uinput write\n", stderr);
        return false;
    }
    /* Pace pastes to leave room in the 128-event evdev queue. */
    struct timespec delay = {.tv_nsec = 20000000};
    while (nanosleep(&delay, &delay) && errno == EINTR && !stopping) {}
    return true;
}

static bool interact(pid_t *child, const int *fds)
{
    struct seat_decoder keys = {0};
#ifdef KERUBA_PIXEL_MOUSE
    keys.pixel_mouse = pointer != NULL;
#endif
    struct pollfd tty = {.fd = STDIN_FILENO, .events = POLLIN};
    unsigned keys_sent = 0, pointer_sent = 0, saved = 0;
    help();
    puts("Keruba console ready");
    while (!stopping) {
        int status;
        int ended = wait_child(*child, WNOHANG, &status);
        if (ended < 0) return system_failure("waitpid");
        if (ended) {
            *child = 0;
            return WIFEXITED(status) && WEXITSTATUS(status) == 0;
        }
        /* Wait for a human after Ctrl-]. Only escape sequences need a short timeout. */
        bool escape = keys.state != SEAT_IDLE;
        int rc = poll(&tty, 1, escape ? SEAT_TIMEOUT_MS : 250);
        if (rc < 0 && errno == EINTR) continue;
        if (rc < 0) return system_failure("poll tty");
        struct seat_action a;
        if (rc == 0) {
            if (!escape || !seat_flush(&keys, &a)) continue;
        } else {
            unsigned char c;
            ssize_t n = read(tty.fd, &c, 1);
            if (n < 0 && errno == EINTR) continue;
            if (n < 0) return system_failure("read tty");
            if (!n) break;
            if (!seat_byte(&keys, c, &a)) continue;
        }
        if (a.kind == SEAT_EXIT) break;
#ifdef KERUBA_PIXEL_MOUSE
        if (a.kind == SEAT_PIXEL) {
            if (!pixel_send(pointer, &a)) {
                fputs("Wayland pointer disconnected. Keyboard still available.\n", stderr);
                pixel_close(pointer);
                pointer = NULL;
                keys.pixel_mouse = false;
            }
            continue;
        }
#endif
        if (a.kind == SEAT_HELP) help();
        else if (a.kind == SEAT_SNAPSHOT) saved += snapshot();
        else if (a.kind == SEAT_UNKNOWN) fputc('\a', stderr);
        else {
            if (!send_action(fds, a)) return false;
            if (a.kind == SEAT_KEY) ++keys_sent;
            else ++pointer_sent;
        }
    }
    printf("Keruba console keys=%u pointer=%u stills=%u\n", keys_sent, pointer_sent, saved);
    return true;
}

int main(int argc, char **argv)
{
    if (argc == 2 && !strcmp(argv[1], "--help")) {
        help();
        return 0;
    }
    if (argc != 2 || argv[1][0] != '/') {
        fputs("usage: keruba-seat /path/to/coldplug.sh\n", stderr);
        return 2;
    }
    struct termios original;
    if (tcgetattr(STDIN_FILENO, &original)) {
        perror("keruba-seat needs a local tty");
        return 1;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct sigaction sa = {.sa_handler = stop};
    sigemptyset(&sa.sa_mask);
    if (sigaction(SIGINT, &sa, NULL) || sigaction(SIGHUP, &sa, NULL) ||
        sigaction(SIGTERM, &sa, NULL) || sigaction(SIGQUIT, &sa, NULL)) return 1;
    int fds[DEVICES] = {-1, -1};
    pid_t child = 0;
    const char *lock = "/run/keruba-console.lock";
    if (mkdir(lock, 0700)) {
        perror("keruba-console lock");
        return 1;
    }
    bool ok = false, publishing = false;
    if (!empty_seat()) goto out;
    for (size_t i = 0; i < DEVICES; ++i) {
        int fd = open("/dev/uinput", O_WRONLY | O_NONBLOCK | O_CLOEXEC);
        if (fd < 0) {
            perror("/dev/uinput");
            goto out;
        }
        if (!configure_device(fd, &specs[i])) {
            close(fd);
            goto out;
        }
        fds[i] = fd;
    }
    publishing = true;
    if (!metadata(argv[1], "publish") || stopping || !start_session(&child)) goto out;
#ifdef KERUBA_PIXEL_MOUSE
    pointer = pixel_open("/opt/xdg/wayland-1");
    if (!pointer) fputs("No Wayland virtual pointer. Use the serial shortcuts.\n", stderr);
#endif
    struct termios raw = original;
    cfmakeraw(&raw);
    raw.c_oflag = original.c_oflag;
    if (tcsetattr(STDIN_FILENO, TCSAFLUSH, &raw)) {
        perror("tty raw mode");
        goto out;
    }
    ok = interact(&child, fds);
    int restored;
    do restored = tcsetattr(STDIN_FILENO, TCSAFLUSH, &original);
    while (restored && errno == EINTR);
    if (restored) ok = system_failure("restore tty");
out:
#ifdef KERUBA_PIXEL_MOUSE
    pixel_close(pointer);
#endif
    if (child > 0) {
        int status;
        bool requested = kill(child, SIGTERM) == 0;
        if (wait_child(child, 0, &status) < 0 || !WIFEXITED(status) ||
            (WEXITSTATUS(status) != 0 && !(requested && WEXITSTATUS(status) == 143))) {
            fputs("Sway launcher did not shut down cleanly\n", stderr);
            ok = false;
        }
    }
    if (publishing && !metadata(argv[1], "clean")) ok = false;
    for (size_t i = 0; i < DEVICES; ++i) {
        if (fds[i] < 0) continue;
        if (ioctl(fds[i], UI_DEV_DESTROY)) ok = system_failure("UI_DEV_DESTROY");
        close(fds[i]);
    }
    if (rmdir(lock)) ok = system_failure("release console lock");
    if (stopping) return 128 + stopping;
    return ok ? 0 : 1;
}
