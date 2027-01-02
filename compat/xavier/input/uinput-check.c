/* SPDX-License-Identifier: MIT */
#define _POSIX_C_SOURCE 200809L
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <linux/input.h>
#include <linux/uinput.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <time.h>
#include <unistd.h>

#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
enum { DEVICES = 2, TIMEOUT_MS = 3000, VENDOR = 0x4b52, VERSION = 1 };
static const unsigned keyboard_keys[] = {
    KEY_ESC, KEY_GRAVE, KEY_1, KEY_2, KEY_3, KEY_4, KEY_5, KEY_6, KEY_7, KEY_8, KEY_9, KEY_0,
    KEY_MINUS, KEY_EQUAL, KEY_BACKSPACE, KEY_TAB, KEY_Q, KEY_W, KEY_E, KEY_R, KEY_T, KEY_Y,
    KEY_U, KEY_I, KEY_O, KEY_P, KEY_LEFTBRACE, KEY_RIGHTBRACE, KEY_BACKSLASH, KEY_CAPSLOCK,
    KEY_A, KEY_S, KEY_D, KEY_F, KEY_G, KEY_H, KEY_J, KEY_K, KEY_L, KEY_SEMICOLON,
    KEY_APOSTROPHE, KEY_ENTER, KEY_LEFTSHIFT, KEY_Z, KEY_X, KEY_C, KEY_V, KEY_B, KEY_N, KEY_M,
    KEY_COMMA, KEY_DOT, KEY_SLASH, KEY_RIGHTSHIFT, KEY_LEFTCTRL, KEY_LEFTMETA, KEY_LEFTALT,
    KEY_SPACE, KEY_RIGHTALT, KEY_RIGHTMETA, KEY_RIGHTCTRL, KEY_LEFT, KEY_RIGHT, KEY_UP, KEY_DOWN,
    KEY_INSERT, KEY_DELETE, KEY_HOME, KEY_END, KEY_PAGEUP, KEY_PAGEDOWN,
    KEY_F1, KEY_F2, KEY_F3, KEY_F4, KEY_F5, KEY_F6, KEY_F7, KEY_F8, KEY_F9, KEY_F10, KEY_F11, KEY_F12,
};
static const unsigned mouse_keys[] = {BTN_LEFT, BTN_RIGHT, BTN_MIDDLE};
static const unsigned mouse_rel[] = {REL_X, REL_Y, REL_WHEEL};

struct spec {
    const char *name;
    unsigned product;
    const unsigned *keys;
    size_t key_count;
    const unsigned *rel;
    size_t rel_count;
};
static const struct spec specs[] = {
    {"Keruba Test Keyboard", 1, keyboard_keys, COUNT(keyboard_keys), NULL, 0},
    {"Keruba Test Mouse", 2, mouse_keys, COUNT(mouse_keys), mouse_rel, COUNT(mouse_rel)},
};

struct device {
    int uinput, event, alias;
    bool created;
    char sysname[32], eventname[32];
    int64_t last_us;
};
static volatile sig_atomic_t stopping;
static volatile sig_atomic_t desktop_armed, desktop_cued;

static void stop(int signal_number)
{
    (void)signal_number;
    stopping = 1;
}

static void desktop_cue(int signal_number)
{
    (void)signal_number;
    if (desktop_armed)
        desktop_cued = 1;
}

static bool system_failure(const char *operation)
{
    perror(operation);
    return false;
}

static int64_t now_us(void)
{
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        perror("clock_gettime CLOCK_MONOTONIC");
        return -1;
    }
    return (int64_t)ts.tv_sec * 1000000 + ts.tv_nsec / 1000;
}

static bool numbered(const char *name, const char *prefix)
{
    size_t len = strlen(prefix);
    if (strncmp(name, prefix, len) != 0)
        return false;
    const char *digits = name + len;
    size_t n = strspn(digits, "0123456789");
    return n > 0 && digits[n] == '\0';
}

static bool capabilities(int fd, unsigned type, unsigned long request,
                         const unsigned *bits, size_t count)
{
    if (ioctl(fd, UI_SET_EVBIT, type) < 0)
        return system_failure("UI_SET_EVBIT");
    for (size_t i = 0; i < count; ++i) {
        if (ioctl(fd, request, bits[i]) < 0) {
            fprintf(stderr, "FAIL set uinput capability type=%u code=%u (%s)\n", type, bits[i], strerror(errno));
            return false;
        }
    }
    return true;
}

static bool create(struct device *device, const struct spec *spec)
{
    device->uinput = open("/dev/uinput", O_WRONLY | O_NONBLOCK | O_CLOEXEC);
    int fd = device->uinput, version = 0;
    if (fd < 0)
        return system_failure("open /dev/uinput");
    if (ioctl(fd, UI_GET_VERSION, &version) < 0)
        return system_failure("UI_GET_VERSION");
    if (version < 5) {
        fprintf(stderr, "FAIL uinput version %d, need UI_DEV_SETUP support\n", version);
        return false;
    }
    struct uinput_setup setup = {.id = {BUS_VIRTUAL, VENDOR, spec->product, VERSION}};
    snprintf(setup.name, sizeof(setup.name), "%s", spec->name);
    if (!capabilities(fd, EV_KEY, UI_SET_KEYBIT, spec->keys, spec->key_count) ||
        (spec->rel_count && !capabilities(fd, EV_REL, UI_SET_RELBIT, spec->rel, spec->rel_count)))
        return false;
    if (ioctl(fd, UI_DEV_SETUP, &setup) < 0)
        return system_failure("UI_DEV_SETUP");
    if (ioctl(fd, UI_DEV_CREATE) < 0)
        return system_failure("UI_DEV_CREATE");
    device->created = true;
    if (ioctl(fd, UI_GET_SYSNAME(sizeof(device->sysname)), device->sysname) < 0)
        return system_failure("UI_GET_SYSNAME");
    if (!memchr(device->sysname, '\0', sizeof(device->sysname)) || !numbered(device->sysname, "input")) {
        fputs("FAIL UI_GET_SYSNAME did not return an inputN name\n", stderr);
        return false;
    }
    return true;
}

/* A new sysfs directory or devnode can become visible after the create ioctl. */
static int find_event(struct device *device)
{
    char path[96];
    snprintf(path, sizeof(path), "/sys/class/input/%s", device->sysname);
    DIR *dir = opendir(path);
    if (!dir) {
        if (errno == ENOENT)
            return 0;
        perror(path);
        return -1;
    }
    int result = 0;
    struct dirent *entry;
    errno = 0;
    while ((entry = readdir(dir))) {
        if (!numbered(entry->d_name, "event"))
            continue;
        size_t len = strlen(entry->d_name);
        if (result || len >= sizeof(device->eventname)) {
            fprintf(stderr, "FAIL expected one eventN child under %s\n", path);
            result = -1;
            break;
        }
        memcpy(device->eventname, entry->d_name, len + 1);
        result = 1;
    }
    if (!entry && errno) {
        perror("readdir input sysfs");
        result = -1;
    }
    if (closedir(dir) < 0) {
        perror("closedir input sysfs");
        result = -1;
    }
    return result;
}

static bool open_event(struct device *device)
{
    int64_t start = now_us();
    if (start < 0)
        return false;
    while (!stopping) {
        int found = find_event(device);
        if (found < 0)
            return false;
        if (found) {
            char path[96];
            snprintf(path, sizeof(path), "/dev/input/%s", device->eventname);
            device->event = open(path, O_RDONLY | O_NONBLOCK | O_CLOEXEC);
            if (device->event >= 0)
                return true;
            if (errno != ENOENT)
                return system_failure(path);
        }
        int64_t now = now_us();
        if (now < 0)
            return false;
        if (now - start >= TIMEOUT_MS * 1000)
            break;
        const struct timespec nap = {.tv_nsec = 10000000L};
        (void)nanosleep(&nap, NULL);
    }
    fprintf(stderr, "FAIL %s event discovery %s\n", device->sysname, stopping ? "interrupted" : "timed out");
    return false;
}

static bool read_sysfs(const char *node, const char *attribute, char *text, size_t bytes)
{
    char path[128];
    snprintf(path, sizeof(path), "/sys/class/input/%s/%s", node, attribute);
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0)
        return system_failure(path);
    size_t used = 0;
    bool ok = true;
    while (used < bytes - 1) {
        ssize_t n = read(fd, text + used, bytes - 1 - used);
        if (n < 0 && errno == EINTR)
            continue;
        if (n < 0) {
            ok = system_failure(path);
            break;
        }
        if (!n)
            break;
        used += (size_t)n;
    }
    if (close(fd) < 0)
        ok = system_failure("close input sysfs attribute");
    text[used] = '\0';
    if (used == bytes - 1) {
        fprintf(stderr, "FAIL oversized input sysfs attribute %s\n", attribute);
        return false;
    }
    return ok;
}

static bool sysfs_hex(const char *node, const char *attribute, unsigned expected)
{
    char text[64], *end;
    if (!read_sysfs(node, attribute, text, sizeof(text)))
        return false;
    errno = 0;
    unsigned long value = strtoul(text, &end, 16);
    if (errno || end == text || strcmp(end, "\n") != 0 || value != expected) {
        fprintf(stderr, "FAIL %s %s expected %04x\n", node, attribute, expected);
        return false;
    }
    return true;
}

/* Linux prints capability words in descending order, highest word first. */
static bool check_bits(const struct device *device, unsigned type, const char *attribute,
                       const unsigned *codes, size_t count)
{
    enum { WORD_BITS = sizeof(unsigned long) * CHAR_BIT, WORDS = KEY_MAX / WORD_BITS + 1 };
    unsigned long evdev[WORDS] = {0}, sysfs[WORDS];
    if (ioctl(device->event, EVIOCGBIT(type, sizeof(evdev)), evdev) < 0)
        return system_failure("EVIOCGBIT");
    char text[512];
    if (!read_sysfs(device->sysname, attribute, text, sizeof(text)))
        return false;
    size_t used = 0;
    for (char *p = text; *p && *p != '\n';) {
        char *end;
        errno = 0;
        unsigned long word = strtoul(p, &end, 16);
        if (errno || p == end || used == WORDS || (*end && *end != ' ' && *end != '\n')) {
            fprintf(stderr, "FAIL invalid sysfs capability words for %s\n", attribute);
            return false;
        }
        sysfs[used++] = word;
        p = end + (*end == ' ');
    }
    for (size_t i = 0; i < count; ++i) {
        unsigned code = codes[i], word = code / WORD_BITS;
        unsigned long mask = 1UL << (code % WORD_BITS);
        if (word >= used || !(evdev[word] & mask) || !(sysfs[used - 1 - word] & mask)) {
            fprintf(stderr, "FAIL %s type=%u code=%u missing in evdev or sysfs\n", device->eventname, type, code);
            return false;
        }
    }
    return true;
}

static bool inspect(const struct device *device, const struct spec *spec)
{
    char text[512], name[UINPUT_MAX_NAME_SIZE] = {0};
    struct input_id id;
    if (ioctl(device->event, EVIOCGNAME(sizeof(name)), name) < 0)
        return system_failure("EVIOCGNAME");
    if (ioctl(device->event, EVIOCGID, &id) < 0)
        return system_failure("EVIOCGID");
    if (!memchr(name, '\0', sizeof(name)) || strcmp(name, spec->name) || id.bustype != BUS_VIRTUAL ||
        id.vendor != VENDOR || id.product != spec->product || id.version != VERSION) {
        fprintf(stderr, "FAIL unexpected identity on %s\n", device->eventname);
        return false;
    }
    if (!read_sysfs(device->eventname, "device/name", text, sizeof(text)))
        return false;
    char expected[128];
    snprintf(expected, sizeof(expected), "%s\n", spec->name);
    if (strcmp(text, expected) != 0) {
        fprintf(stderr, "FAIL %s device/name does not match\n", device->eventname);
        return false;
    }
    if (!sysfs_hex(device->sysname, "id/bustype", BUS_VIRTUAL) ||
        !sysfs_hex(device->sysname, "id/vendor", VENDOR) ||
        !sysfs_hex(device->sysname, "id/product", spec->product) ||
        !sysfs_hex(device->sysname, "id/version", VERSION))
        return false;

    struct stat st;
    if (fstat(device->event, &st) < 0)
        return system_failure("fstat evdev");
    if (!S_ISCHR(st.st_mode)) {
        fputs("FAIL evdev fd is not a character device\n", stderr);
        return false;
    }
    unsigned maj = major(st.st_rdev), min = minor(st.st_rdev);
    if (!read_sysfs(device->eventname, "dev", text, sizeof(text)))
        return false;
    snprintf(expected, sizeof(expected), "%u:%u\n", maj, min);
    if (strcmp(text, expected) != 0) {
        fputs("FAIL evdev device numbers do not match sysfs\n", stderr);
        return false;
    }
    text[0] = '\n';
    if (!read_sysfs(device->eventname, "uevent", text + 1, sizeof(text) - 1))
        return false;
    snprintf(expected, sizeof(expected), "\nDEVNAME=input/%s\n", device->eventname);
    if (!strstr(text, expected)) {
        fputs("FAIL evdev uevent has no matching DEVNAME\n", stderr);
        return false;
    }
    static const unsigned types[] = {EV_SYN, EV_KEY, EV_REL};
    if (!check_bits(device, 0, "capabilities/ev", types, spec->rel_count ? 3 : 2) ||
        !check_bits(device, EV_KEY, "capabilities/key", spec->keys, spec->key_count) ||
        (spec->rel_count && !check_bits(device, EV_REL, "capabilities/rel", spec->rel, spec->rel_count)))
        return false;
    printf("device=\"%s\" sysname=%s event=%s id=%04x:%04x:%04x:%04x dev=%u:%u coldplug=pass bits=pass\n",
           spec->name, device->sysname, device->eventname, (unsigned)id.bustype, (unsigned)id.vendor,
           (unsigned)id.product, (unsigned)id.version, maj, min);
    return true;
}

static bool quiet(int fd)
{
    struct input_event event;
    ssize_t n;
    do {
        n = read(fd, &event, sizeof(event));
    } while (n < 0 && errno == EINTR && !stopping);
    if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK))
        return true;
    if (n < 0)
        return system_failure("nonblocking evdev read");
    fprintf(stderr, "FAIL idle evdev read returned %zd, expected EAGAIN\n", n);
    return false;
}

static bool duplicate(struct device *device, int epoll_fd, unsigned token)
{
    int clock_id = CLOCK_MONOTONIC;
    if (ioctl(device->event, EVIOCSCLOCKID, &clock_id) < 0)
        return system_failure("EVIOCSCLOCKID CLOCK_MONOTONIC");
    device->alias = dup(device->event);
    if (device->alias < 0)
        return system_failure("dup evdev");
    int flags = fcntl(device->alias, F_GETFL);
    if (flags < 0)
        return system_failure("F_GETFL dup evdev");
    if (!(flags & O_NONBLOCK)) {
        fputs("FAIL dup did not retain O_NONBLOCK\n", stderr);
        return false;
    }
    struct epoll_event event = {.events = EPOLLIN, .data.u32 = token};
    if (epoll_ctl(epoll_fd, EPOLL_CTL_ADD, device->alias, &event) < 0)
        return system_failure("epoll_ctl evdev");
    return quiet(device->event) && quiet(device->alias);
}

#define E(t, c, v) {.type = (t), .code = (c), .value = (v)}
static const struct input_event key_down[] = {E(EV_KEY, KEY_A, 1), E(EV_SYN, SYN_REPORT, 0)};
static const struct input_event key_up[] = {E(EV_KEY, KEY_A, 0), E(EV_SYN, SYN_REPORT, 0)};
static const struct input_event mouse_down[] = {
    E(EV_REL, REL_X, 7), E(EV_REL, REL_Y, -4), E(EV_KEY, BTN_LEFT, 1), E(EV_SYN, SYN_REPORT, 0),
};
static const struct input_event mouse_up[] = {E(EV_KEY, BTN_LEFT, 0), E(EV_SYN, SYN_REPORT, 0)};
static const struct input_event desktop_motion[][3] = {
    {E(EV_REL, REL_X, 16), E(EV_REL, REL_Y, 8), E(EV_SYN, SYN_REPORT, 0)},
    {E(EV_REL, REL_X, -6), E(EV_REL, REL_Y, -3), E(EV_SYN, SYN_REPORT, 0)},
};
static const uint16_t desktop_keys[] = {
    KEY_U, KEY_N, KEY_A, KEY_M, KEY_E, KEY_SPACE, KEY_MINUS, KEY_A, KEY_ENTER,
};
#undef E

struct report {
    const struct input_event *events;
    size_t count;
};
static const struct report press[DEVICES] = {{key_down, COUNT(key_down)}, {mouse_down, COUNT(mouse_down)}};
static const struct report release[DEVICES] = {{key_up, COUNT(key_up)}, {mouse_up, COUNT(mouse_up)}};

static bool dispatch(int fd, const struct report *wanted)
{
    size_t bytes = wanted->count * sizeof(struct input_event);
    ssize_t n;
    do {
        n = write(fd, wanted->events, bytes);
    } while (n < 0 && errno == EINTR && !stopping);
    if (n < 0)
        return system_failure("write fixed uinput report");
    if ((size_t)n != bytes) {
        fprintf(stderr, "FAIL short uinput report write %zd of %zu bytes\n", n, bytes);
        return false;
    }
    return true;
}

static bool desktop_delay(long ms)
{
    struct timespec left = {.tv_nsec = ms * 1000000L};
    while (!stopping) {
        if (nanosleep(&left, &left) == 0)
            return !stopping;
        if (errno != EINTR)
            return system_failure("nanosleep desktop input");
    }
    return false;
}

static void desktop_key_report(struct input_event events[2], uint16_t code, int value)
{
    events[0] = (struct input_event){.type = EV_KEY, .code = code, .value = value};
    events[1] = (struct input_event){.type = EV_SYN, .code = SYN_REPORT};
}

static bool send_desktop(struct device devices[DEVICES])
{
    for (size_t i = 0; i < COUNT(desktop_motion); ++i) {
        const struct report motion = {desktop_motion[i], COUNT(desktop_motion[i])};
        if (stopping || !dispatch(devices[1].uinput, &motion) || !desktop_delay(80))
            return false;
    }
    for (size_t i = 0; i < COUNT(desktop_keys); ++i) {
        struct input_event events[2];
        const struct report key = {events, COUNT(events)};
        desktop_key_report(events, desktop_keys[i], 1);
        if (stopping || !dispatch(devices[0].uinput, &key))
            return false;
        const bool held = desktop_delay(50);
        desktop_key_report(events, desktop_keys[i], 0);
        if (!dispatch(devices[0].uinput, &key) || !held || !desktop_delay(70))
            return false;
    }
    return true;
}

static void idle_until(bool cue)
{
    while (!stopping && (!cue || !desktop_cued)) {
        const struct timespec nap = {.tv_nsec = 100000000L};
        (void)nanosleep(&nap, NULL);
    }
}

static bool receive(struct device *device, const struct report *wanted, int64_t start)
{
    enum { CLOCK_SLOP_US = 50000 };
    const int fd = device->event >= 0 ? device->event : device->alias;
    size_t seen = 0;
    while (seen < wanted->count) {
        struct input_event got[8];
        ssize_t bytes = read(fd, got, sizeof(got));
        if (bytes < 0 && errno == EINTR && !stopping)
            continue;
        if (bytes < 0)
            return system_failure("read complete evdev report");
        size_t n = (size_t)bytes / sizeof(got[0]);
        if (!n || bytes % (ssize_t)sizeof(got[0]) || n > wanted->count - seen) {
            fprintf(stderr, "FAIL %s unexpected evdev report length %zd\n", device->eventname, bytes);
            return false;
        }
        int64_t end = now_us();
        if (end < 0)
            return false;
        for (size_t i = 0; i < n; ++i) {
            const struct input_event *event = &got[i], *expected = &wanted->events[seen++];
            if (event->type != expected->type || event->code != expected->code || event->value != expected->value) {
                fprintf(stderr, "FAIL %s event %zu got %u/%u/%d expected %u/%u/%d\n",
                        device->eventname, seen, (unsigned)event->type, (unsigned)event->code, event->value,
                        (unsigned)expected->type, (unsigned)expected->code, expected->value);
                return false;
            }
            int64_t sec = (int64_t)event->input_event_sec, usec = (int64_t)event->input_event_usec;
            if (sec < 0 || sec > (INT64_MAX - 999999) / 1000000 || usec < 0 || usec >= 1000000) {
                fputs("FAIL malformed evdev timestamp\n", stderr);
                return false;
            }
            int64_t stamp = sec * 1000000 + usec;
            if (stamp < start - CLOCK_SLOP_US || stamp > end + CLOCK_SLOP_US || stamp < device->last_us) {
                fprintf(stderr, "FAIL %s evdev timestamp is outside the monotonic window\n", device->eventname);
                return false;
            }
            device->last_us = stamp;
        }
    }
    return quiet(device->alias);
}

static bool epoll_empty(int epoll_fd)
{
    struct epoll_event event;
    int n = epoll_wait(epoll_fd, &event, 1, 0);
    if (n < 0)
        return system_failure("epoll_wait idle evdev");
    if (n != 0) {
        fputs("FAIL idle evdev is epoll-readable\n", stderr);
        return false;
    }
    return true;
}

static bool roundtrip(struct device devices[DEVICES], int epoll_fd, const struct report reports[DEVICES])
{
    int64_t start = now_us();
    if (start < 0)
        return false;
    for (unsigned i = 0; i < DEVICES; ++i)
        if (!dispatch(devices[i].uinput, &reports[i]))
            return false;
    unsigned remaining = (1u << DEVICES) - 1;
    while (remaining && !stopping) {
        int64_t now = now_us();
        if (now < 0)
            return false;
        int64_t left = TIMEOUT_MS * INT64_C(1000) - (now - start);
        if (left <= 0)
            break;
        struct epoll_event events[DEVICES];
        int n = epoll_wait(epoll_fd, events, DEVICES, (int)((left + 999) / 1000));
        if (n < 0 && errno == EINTR && !stopping)
            continue;
        if (n < 0)
            return system_failure("epoll_wait evdev report");
        for (int i = 0; i < n; ++i) {
            unsigned index = events[i].data.u32;
            if (index >= DEVICES || !(remaining & (1u << index)) || events[i].events != EPOLLIN) {
                fputs("FAIL unexpected evdev epoll token or readiness flags\n", stderr);
                return false;
            }
            if (!receive(&devices[index], &reports[index], start))
                return false;
            remaining &= ~(1u << index);
        }
    }
    if (remaining) {
        fputs("FAIL did not receive both evdev reports before interruption or timeout\n", stderr);
        return false;
    }
    return epoll_empty(epoll_fd);
}

static bool close_fd(int *fd, const char *operation)
{
    if (*fd < 0)
        return true;
    int saved = *fd;
    *fd = -1;
    return close(saved) == 0 || system_failure(operation);
}

int main(int argc, char **argv)
{
    const bool hold = argc == 2 && strcmp(argv[1], "--hold") == 0;
    const bool desktop = argc == 2 && strcmp(argv[1], "--desktop") == 0;
    if (argc != 1 && !hold && !desktop) {
        fputs("usage: uinput-check [--hold | --desktop]\n", stderr);
        return argc == 2 && strcmp(argv[1], "--help") == 0 ? 0 : 2;
    }
    struct sigaction action = {.sa_handler = stop};
    if (sigemptyset(&action.sa_mask) < 0 || sigaction(SIGINT, &action, NULL) < 0 ||
        sigaction(SIGTERM, &action, NULL) < 0 || sigaction(SIGHUP, &action, NULL) < 0) {
        perror("install termination handlers");
        return 1;
    }
    if (desktop) {
        action.sa_handler = desktop_cue;
        if (sigaction(SIGUSR1, &action, NULL) < 0) {
            perror("install desktop cue handler");
            return 1;
        }
    }
    struct device devices[DEVICES] = {{.uinput = -1, .event = -1, .alias = -1},
                                      {.uinput = -1, .event = -1, .alias = -1}};
    int epoll_fd = -1;
    bool ok = true;
    for (unsigned i = 0; i < DEVICES && ok; ++i)
        ok = create(&devices[i], &specs[i]) && open_event(&devices[i]) && inspect(&devices[i], &specs[i]);
    if (ok && (strcmp(devices[0].sysname, devices[1].sysname) == 0 ||
               strcmp(devices[0].eventname, devices[1].eventname) == 0)) {
        fputs("FAIL keyboard and mouse share a device identity\n", stderr);
        ok = false;
    }
    if (ok && (hold || desktop)) {
        for (unsigned i = 0; i < DEVICES; ++i)
            if (!close_fd(&devices[i].event, "close evdev reader"))
                ok = false;
        if (ok) {
            desktop_armed = desktop;
            puts(desktop ? "READY uinput devices=2 desktop=1 waiting=SIGUSR1" :
                           "READY uinput devices=2 hold=1 emitting=0");
            if (fflush(stdout) != 0)
                ok = system_failure("flush uinput ready");
        }
        if (ok && desktop) {
            idle_until(true);
            desktop_armed = 0;
            ok = !stopping && send_desktop(devices);
            if (!ok && stopping)
                fputs("FAIL desktop input stopped before completion\n", stderr);
            if (ok) {
                printf("COMPLETED uinput desktop=1 mouse_reports=%zu keys=%zu keyboard_reports=%zu\n",
                       COUNT(desktop_motion), COUNT(desktop_keys), 2 * COUNT(desktop_keys));
                if (fflush(stdout) != 0)
                    ok = system_failure("flush desktop input completion");
            }
        }
        if (ok)
            idle_until(false);
    } else if (ok) {
        epoll_fd = epoll_create1(EPOLL_CLOEXEC);
        if (epoll_fd < 0)
            ok = system_failure("epoll_create1");
        for (unsigned i = 0; i < DEVICES && ok; ++i)
            ok = duplicate(&devices[i], epoll_fd, i);
        if (ok)
            ok = epoll_empty(epoll_fd) && roundtrip(devices, epoll_fd, press);
        for (unsigned i = 0; i < DEVICES; ++i)
            if (!close_fd(&devices[i].event, "close original evdev reader"))
                ok = false;
        if (ok)
            ok = roundtrip(devices, epoll_fd, release);
    }
    if (!close_fd(&epoll_fd, "close epoll"))
        ok = false;
    for (unsigned i = 0; i < DEVICES; ++i) {
        struct device *device = &devices[i];
        if (!close_fd(&device->alias, "close evdev duplicate"))
            ok = false;
        if (!close_fd(&device->event, "close evdev reader"))
            ok = false;
        if (device->created && ioctl(device->uinput, UI_DEV_DESTROY) < 0)
            ok = system_failure("UI_DEV_DESTROY");
        if (!close_fd(&device->uinput, "close uinput"))
            ok = false;
    }
    if (!ok)
        return 1;
    if (hold)
        puts("PASS uinput hold devices=2 emitted=0 destroyed=2");
    else if (desktop)
        puts("PASS uinput desktop devices=2 destroyed=2");
    else
        puts("PASS uinput devices=2 reports=4 events=10 syn=4 nonblocking=pass dup=pass epoll=pass timestamps=monotonic destroyed=2");
    return 0;
}
