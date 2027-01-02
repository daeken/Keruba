// SPDX-License-Identifier: MIT
// cc -O2 -Wall -Wextra -Werror -o kms-lifetime kms-lifetime.c $(pkg-config --cflags --libs libdrm)
// Exercise the fixed-mode card0 as its sole KMS client.
#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>
#include <drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

enum { WIDTH = 1920, HEIGHT = 1080, EVENT_TIMEOUT_MS = 3000 };
static const char card[] = "/dev/dri/card0";
static const uint32_t head = 0x0065ca91, tail = 0x00e79e42, child_tail = 0x00398cce;

struct dumb {
    uint32_t handle, pitch;
    size_t size;
    off_t cookie;
    volatile uint32_t *pixels;
};

static void check(bool ok, const char *test)
{
    if (!ok) {
        fprintf(stderr, "%s failed\n", test);
        exit(EXIT_FAILURE);
    }
}

static void expect_error(long result, int expected, const char *test)
{
    if (result != -1 || errno != expected) {
        fprintf(stderr, "%s expected %s, got result=%ld errno=%d\n",
                test, strerror(expected), result, errno);
        exit(EXIT_FAILURE);
    }
}

static int open_card(void)
{
    return open(card, O_RDWR | O_CLOEXEC | O_NONBLOCK);
}

static void expect_busy(void)
{
    int fd = open_card();
    if (fd >= 0)
        close(fd);
    expect_error(fd, EBUSY, "independent open while an OFD is live");
}

static off_t map_cookie(int fd, uint32_t handle)
{
    struct drm_mode_map_dumb map = {.handle = handle};
    check(drmIoctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &map) == 0, "MAP_DUMB");
    check(map.offset && map.offset < INT64_MAX, "mappable cookie");
    return (off_t)map.offset;
}

static struct dumb new_dumb(int fd)
{
    struct drm_mode_create_dumb request = {.width = WIDTH, .height = HEIGHT, .bpp = 32};
    check(drmIoctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &request) == 0, "CREATE_DUMB");
    check(request.handle && request.pitch >= WIDTH * 4 && request.pitch % 4 == 0 &&
          request.size >= (uint64_t)request.pitch * HEIGHT && request.size < SIZE_MAX &&
          request.size % 4 == 0, "dumb buffer geometry");
    struct dumb buffer = {.handle = request.handle, .pitch = request.pitch, .size = request.size};
    buffer.cookie = map_cookie(fd, buffer.handle);
    buffer.pixels = mmap(NULL, buffer.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, buffer.cookie);
    check(buffer.pixels != MAP_FAILED, "mmap dumb buffer");
    return buffer;
}

static void reject_mapping(int fd, size_t size, off_t cookie, const char *test)
{
    void *map = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, cookie);
    int error = errno;
    if (map != MAP_FAILED)
        munmap(map, size);
    check(map == MAP_FAILED && error == EINVAL, test);
}

static void reject_handle(int fd, uint32_t handle)
{
    struct drm_mode_map_dumb map = {.handle = handle};
    int rc = drmIoctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &map);
    expect_error(rc, ENOENT, "MAP_DUMB for a retired handle");
}

static uint32_t add_fb(int fd, const struct dumb *buffer)
{
    uint32_t handles[4] = {buffer->handle}, pitches[4] = {buffer->pitch}, offsets[4] = {0};
    uint32_t id = 0;
    check(drmModeAddFB2(fd, WIDTH, HEIGHT, DRM_FORMAT_XRGB8888,
                       handles, pitches, offsets, &id, 0) == 0 && id, "drmModeAddFB2");
    return id;
}

static drmModeModeInfo fixed_mode(int fd, uint32_t output)
{
    drmModeConnector *connector = drmModeGetConnector(fd, output);
    check(connector && connector->connector_type == DRM_MODE_CONNECTOR_HDMIA &&
          connector->connection == DRM_MODE_CONNECTED, "connected HDMI-A");
    drmModeModeInfo mode = {0};
    for (int i = 0; i < connector->count_modes; ++i) {
        drmModeModeInfo *candidate = &connector->modes[i];
        if (candidate->hdisplay == WIDTH && candidate->vdisplay == HEIGHT &&
            !(candidate->flags & (DRM_MODE_FLAG_INTERLACE | DRM_MODE_FLAG_DBLSCAN)) &&
            candidate->vscan <= 1 && candidate->htotal && candidate->vtotal &&
            (uint64_t)candidate->clock * 1000000 >= (uint64_t)59930 * candidate->htotal * candidate->vtotal &&
            (uint64_t)candidate->clock * 1000000 <= (uint64_t)60010 * candidate->htotal * candidate->vtotal) {
            mode = *candidate;
            break;
        }
    }
    drmModeFreeConnector(connector);
    check(mode.clock != 0, "advertised 1080p60 mode");
    return mode;
}

static void wait_readable(int fd)
{
    struct pollfd event_poll = {.fd = fd, .events = POLLIN};
    int rc;
    do {
        rc = poll(&event_poll, 1, EVENT_TIMEOUT_MS);
    } while (rc < 0 && errno == EINTR);
    check(rc == 1 && (event_poll.revents & POLLIN) &&
          !(event_poll.revents & (POLLERR | POLLHUP | POLLNVAL)), "poll page-flip event");
}

static void flip_and_read(int fd, uint32_t crtc, uint32_t framebuffer)
{
    // Use the stock event layout to check the read boundary as well as the cookie.
    struct drm_event_vblank event = {0};
    check(drmModePageFlip(fd, crtc, framebuffer, DRM_MODE_PAGE_FLIP_EVENT, &event) == 0,
          "drmModePageFlip");
    wait_readable(fd);
    unsigned char short_read[sizeof event - 1];
    ssize_t bytes = read(fd, short_read, sizeof short_read);
    expect_error(bytes, EINVAL, "short read of a pending flip event");
    wait_readable(fd);
    bytes = read(fd, &event, sizeof event);
    check(bytes == sizeof event && event.base.type == DRM_EVENT_FLIP_COMPLETE &&
          event.base.length == sizeof event && event.user_data == (uintptr_t)&event &&
          event.crtc_id == crtc && event.tv_usec < 1000000, "complete flip event after short read");
    printf("flip short=EINVAL preserved=ok sequence=%" PRIu32 "\n", (uint32_t)event.sequence);
}

static void fork_and_close(int fd, const struct dumb *buffer)
{
    // EOF tells the child that its inherited fd is the last open descriptor.
    int gate[2];
    check(pipe(gate) == 0, "fork coordination pipe");
    pid_t child = fork();
    check(child >= 0, "fork");
    size_t end = buffer->size / sizeof *buffer->pixels - 1;
    if (child == 0) {
        check(close(gate[1]) == 0, "child close pipe writer");
        unsigned char unused;
        ssize_t bytes;
        do {
            bytes = read(gate[0], &unused, sizeof unused);
        } while (bytes < 0 && errno == EINTR);
        check(bytes == 0 && close(gate[0]) == 0, "child wait for parent's close");
        expect_busy();
        uint64_t capability = 0;
        check(drmGetCap(fd, DRM_CAP_DUMB_BUFFER, &capability) == 0 && capability == 1,
              "inherited DRM descriptor still live");
        check(close(fd) == 0, "child close last DRM fd");
        check(buffer->pixels[0] == head && buffer->pixels[end] == tail,
              "child mapping through last close");
        buffer->pixels[end] = child_tail;
        _exit(EXIT_SUCCESS);
    }
    check(close(gate[0]) == 0, "parent close pipe reader");
    check(close(fd) == 0, "parent close duplicated DRM fd");
    check(close(gate[1]) == 0, "parent release child");
    int status;
    pid_t waited;
    do {
        waited = waitpid(child, &status, 0);
    } while (waited < 0 && errno == EINTR);
    check(waited == child && WIFEXITED(status) && WEXITSTATUS(status) == 0, "fork lifetime child");
    check(buffer->pixels[0] == head && buffer->pixels[end] == child_tail,
          "parent mapping and child write after last close");
    puts("ofd independent=EBUSY dup=ok inherited=ok last_close=ok shared_mapping=ok");
}

int main(void)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    int original = open_card();
    check(original >= 0, "open /dev/dri/card0");
    expect_busy();
    int fd = dup(original);
    check(fd >= 0 && close(original) == 0, "dup and close original DRM fd");
    expect_busy();

    drmModeRes *before = drmModeGetResources(fd);
    check(before && before->count_crtcs == 1 && before->count_connectors == 1,
          "fixed card topology");
    uint32_t crtc = before->crtcs[0], output = before->connectors[0];
    drmModeModeInfo mode = fixed_mode(fd, output);
    drmModeCrtc *boot = drmModeGetCrtc(fd, crtc);
    check(boot != NULL, "save boot CRTC");

    struct dumb a = new_dumb(fd);
    long page = sysconf(_SC_PAGESIZE);
    check(page > 0 && a.cookie < INT64_MAX - page, "page size and cookie");
    reject_mapping(fd, (size_t)page, a.cookie + page, "unknown aligned mmap cookie");
    reject_mapping(fd, (size_t)page, a.cookie + 1, "unaligned mmap cookie");
    reject_mapping(fd, (size_t)page, 0, "zero mmap cookie");
    reject_mapping(fd, 0, a.cookie, "zero mmap length");
    reject_mapping(fd, a.size + 1, a.cookie, "mmap length beyond allocation");
    uint32_t removed = add_fb(fd, &a), live = add_fb(fd, &a);
    check(removed != live && drmModeRmFB(fd, removed) == 0, "remove one framebuffer");
    check(map_cookie(fd, a.handle) == a.cookie, "BO handle survives removal of a framebuffer");
    volatile uint32_t *alias = mmap(NULL, (size_t)page, PROT_READ | PROT_WRITE, MAP_SHARED,
                                    fd, a.cookie);
    check(alias != MAP_FAILED, "one-page mmap alias after RMFB");
    a.pixels[0] = head;
    check(alias[0] == head && munmap((void *)alias, (size_t)page) == 0, "BO mmap alias data");

    struct drm_mode_destroy_dumb destroy = {.handle = a.handle};
    check(drmIoctl(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &destroy) == 0, "DESTROY_DUMB");
    reject_handle(fd, a.handle);
    reject_mapping(fd, a.size, a.cookie, "cookie retired by DESTROY_DUMB");
    check(a.pixels[0] == head && munmap((void *)a.pixels, a.size) == 0,
          "existing mmap survives DESTROY_DUMB");
    check(drmModeSetCrtc(fd, crtc, live, 0, 0, &output, 1, &mode) == 0,
          "modeset with framebuffer after deleting its BO handle");
    drmModeCrtc *active = drmModeGetCrtc(fd, crtc);
    check(active && active->mode_valid && active->buffer_id == live, "retained framebuffer active");
    drmModeFreeCrtc(active);
    puts("mmap cookie_and_length=EINVAL aliases=ok rmfb_keeps_bo=ok destroy_keeps_fb_and_map=ok");

    struct dumb b = new_dumb(fd);
    uint32_t next = add_fb(fd, &b);
    b.pixels[0] = head;
    b.pixels[b.size / sizeof *b.pixels - 1] = tail;
    flip_and_read(fd, crtc, next);
    check(drmModeRmFB(fd, live) == 0, "remove released framebuffer");
    fork_and_close(fd, &b);

    fd = open_card();
    check(fd >= 0, "reopen after last OFD reference while the old mmap persists");
    reject_handle(fd, b.handle);
    reject_mapping(fd, b.size, b.cookie, "old mmap cookie after reopen");
    drmModeRes *after = drmModeGetResources(fd);
    check(after && after->count_fbs == before->count_fbs &&
          (!before->count_fbs || !memcmp(before->fbs, after->fbs,
                                       (size_t)before->count_fbs * sizeof before->fbs[0])),
          "framebuffer registry restored on reopen");
    drmModeCrtc *restored = drmModeGetCrtc(fd, crtc);
    check(restored && restored->mode_valid == boot->mode_valid &&
          restored->buffer_id == boot->buffer_id && restored->x == boot->x &&
          restored->y == boot->y &&
          (!boot->mode_valid || (restored->mode.clock == boot->mode.clock &&
                                restored->mode.hdisplay == boot->mode.hdisplay &&
                                restored->mode.vdisplay == boot->mode.vdisplay)),
          "boot CRTC restored on last close");
    drmModeFreeCrtc(restored);
    drmModeFreeCrtc(boot);
    drmModeFreeResources(after);
    drmModeFreeResources(before);
    check(close(fd) == 0, "close reopened DRM fd");
    check(b.pixels[0] == head && b.pixels[b.size / sizeof *b.pixels - 1] == child_tail &&
          munmap((void *)b.pixels, b.size) == 0, "old shared mmap after reopen");
    puts("reopen=ok old_handles=retired boot_crtc=restored kms-lifetime=ok");
    return EXIT_SUCCESS;
}
