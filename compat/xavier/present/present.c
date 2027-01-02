// SPDX-License-Identifier: MIT
#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64

#include "image.h"

#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdbool.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

enum { FLIP_MS = 3000 };

struct buffer {
    uint32_t handle, id, pitch;
    size_t bytes;
    void *map;
};

struct present {
    int fd;
    uint32_t connector, crtc;
    drmModeModeInfo mode;
    drmModeCrtc *saved;
    struct buffer buffer[2];
    unsigned front, events;
    bool active, pending, event_valid, failed;
};

static int fail(int error)
{
    errno = error;
    return -1;
}

static int drm_result(int result)
{
    return result ? fail(result < -1 ? -result : errno ? errno : EIO) : 0;
}

static bool mode_matches(const drmModeModeInfo *mode)
{
    uint64_t totals = (uint64_t)mode->htotal * mode->vtotal;
    uint64_t clock = (uint64_t)mode->clock * 1000000;
    return mode->hdisplay == PRESENT_WIDTH && mode->vdisplay == PRESENT_HEIGHT &&
           !(mode->flags & (DRM_MODE_FLAG_INTERLACE | DRM_MODE_FLAG_DBLSCAN)) &&
           mode->vscan <= 1 && totals && clock >= 59930 * totals && clock <= 60010 * totals;
}

static drmModeConnector *connected_hdmi(int fd, const drmModeRes *resources)
{
    drmModeConnector *hdmi = NULL;
    for (int i = 0; i < resources->count_connectors; ++i) {
        drmModeConnector *candidate = drmModeGetConnector(fd, resources->connectors[i]);
        if (!candidate) {
            int error = errno;
            drmModeFreeConnector(hdmi);
            errno = error;
            return NULL;
        }
        if (candidate->connection != DRM_MODE_CONNECTED) {
            drmModeFreeConnector(candidate);
            continue;
        }
        if (hdmi || candidate->connector_type != DRM_MODE_CONNECTOR_HDMIA) {
            drmModeFreeConnector(candidate);
            drmModeFreeConnector(hdmi);
            errno = ENOTSUP;
            return NULL;
        }
        hdmi = candidate;
    }
    if (!hdmi)
        errno = ENODEV;
    return hdmi;
}

static uint32_t encoder_crtc(int fd, const drmModeRes *resources,
                             const drmModeConnector *connector)
{
    if (connector->encoder_id) {
        drmModeEncoder *encoder = drmModeGetEncoder(fd, connector->encoder_id);
        if (!encoder)
            return 0;
        uint32_t crtc = encoder->crtc_id;
        drmModeFreeEncoder(encoder);
        if (crtc)
            return crtc;
    }
    for (int i = 0; i < connector->count_encoders; ++i) {
        drmModeEncoder *encoder = drmModeGetEncoder(fd, connector->encoders[i]);
        if (!encoder)
            return 0;
        uint32_t possible = encoder->possible_crtcs;
        drmModeFreeEncoder(encoder);
        for (int j = 0; j < resources->count_crtcs && j < 32; ++j)
            if (possible & (UINT32_C(1) << j))
                return resources->crtcs[j];
    }
    errno = ENODEV;
    return 0;
}

static int detect(struct present *display, const drmModeRes *resources,
                  const drmModeConnector *connector)
{
    display->connector = connector->connector_id;
    for (int i = 0; i < connector->count_modes; ++i) {
        if (mode_matches(&connector->modes[i])) {
            display->mode = connector->modes[i];
            break;
        }
    }
    if (!display->mode.clock)
        return fail(ENOTSUP);
    display->crtc = encoder_crtc(display->fd, resources, connector);
    if (!display->crtc)
        return -1;
    display->saved = drmModeGetCrtc(display->fd, display->crtc);
    if (!display->saved)
        return -1;
    if (display->saved->mode_valid && !display->saved->buffer_id)
        return fail(ENOTSUP);
    return 0;
}

static int allocate_buffer(int fd, struct buffer *buffer)
{
    struct drm_mode_create_dumb create = {
        .width = PRESENT_WIDTH, .height = PRESENT_HEIGHT, .bpp = 32,
    };
    if (drmIoctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &create) < 0)
        return -1;
    buffer->handle = create.handle;
    if (!create.handle || create.pitch < PRESENT_WIDTH * 4 || create.pitch % 4 ||
        create.size < (uint64_t)create.pitch * PRESENT_HEIGHT || create.size > SIZE_MAX)
        return fail(EIO);

    buffer->pitch = create.pitch;
    buffer->bytes = (size_t)create.size;
    uint32_t handles[4] = {create.handle}, pitches[4] = {create.pitch}, offsets[4] = {0};
    if (drm_result(drmModeAddFB2(fd, PRESENT_WIDTH, PRESENT_HEIGHT, DRM_FORMAT_XRGB8888,
                               handles, pitches, offsets, &buffer->id, 0)))
        return -1;
    struct drm_mode_map_dumb map = {.handle = create.handle};
    if (drmIoctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &map) < 0)
        return -1;
    if (map.offset > INT64_MAX)
        return fail(EOVERFLOW);
    buffer->map = mmap(NULL, buffer->bytes, PROT_READ | PROT_WRITE, MAP_SHARED,
                       fd, (off_t)map.offset);
    return buffer->map == MAP_FAILED ? -1 : 0;
}

static int release_buffer(int fd, const struct buffer *buffer)
{
    int error = 0;
    if (buffer->id && drm_result(drmModeRmFB(fd, buffer->id)))
        error = errno;
    if (buffer->map != MAP_FAILED && munmap(buffer->map, buffer->bytes) < 0 && !error)
        error = errno;
    if (buffer->handle) {
        struct drm_mode_destroy_dumb destroy = {.handle = buffer->handle};
        if (drmIoctl(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &destroy) < 0 && !error)
            error = errno;
    }
    return error;
}

static void flipped(int fd, unsigned seq, unsigned sec, unsigned usec, void *cookie)
{
    (void)seq;
    (void)sec;
    struct present *display = cookie;
    ++display->events;
    display->event_valid = fd == display->fd && usec < 1000000;
}

static int64_t milliseconds(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        return -1;
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static int wait_flip(struct present *display)
{
    int64_t now = milliseconds();
    if (now < 0)
        return -1;
    int64_t end = now + FLIP_MS;
    drmEventContext handler = {.version = 2, .page_flip_handler = flipped};
    struct pollfd poll_fd = {.fd = display->fd, .events = POLLIN};
    while (!display->events) {
        now = milliseconds();
        if (now < 0)
            return -1;
        if (now >= end)
            return fail(ETIMEDOUT);
        int ready = poll(&poll_fd, 1, (int)(end - now));
        if (ready < 0) {
            if (errno == EINTR)
                continue;
            return -1;
        }
        if (poll_fd.revents & (POLLERR | POLLHUP | POLLNVAL))
            return fail(EIO);
        if ((poll_fd.revents & POLLIN) && drm_result(drmHandleEvent(display->fd, &handler)))
            return -1;
    }
    display->pending = false;
    return display->events == 1 && display->event_valid ? 0 : fail(EIO);
}

int present_open(struct present **out, const char *node)
{
    if (!out)
        return fail(EINVAL);
    *out = NULL;
    struct present *display = calloc(1, sizeof(*display));
    if (!display)
        return -1;
    display->buffer[0].map = MAP_FAILED;
    display->buffer[1].map = MAP_FAILED;
    display->fd = open(node ? node : "/dev/dri/card0", O_RDWR | O_CLOEXEC);
    drmModeRes *resources = NULL;
    drmModeConnector *connector = NULL;
    int status = -1, error;
    if (display->fd >= 0) {
        uint64_t dumb = 0;
        if (drm_result(drmGetCap(display->fd, DRM_CAP_DUMB_BUFFER, &dumb)))
            goto done;
        if (!dumb) {
            status = fail(ENOTSUP);
            goto done;
        }
        resources = drmModeGetResources(display->fd);
        if (!resources)
            goto done;
        connector = connected_hdmi(display->fd, resources);
        if (!connector || detect(display, resources, connector) ||
            allocate_buffer(display->fd, &display->buffer[0]) ||
            allocate_buffer(display->fd, &display->buffer[1]))
            goto done;
        status = 0;
    }
done:
    error = errno;
    drmModeFreeConnector(connector);
    drmModeFreeResources(resources);
    if (status) {
        present_close(display);
        return fail(error ? error : EIO);
    }
    *out = display;
    return 0;
}

int present_frame(struct present *display, const void *pixels, size_t bytes,
                  size_t stride, uint32_t width, uint32_t height, enum present_format format)
{
    if (!display)
        return fail(EINVAL);
    if (display->failed)
        return fail(EIO);
    if (display->pending)
        return fail(EBUSY);
    unsigned back = display->active ? display->front ^ 1U : 0;
    struct buffer *buffer = &display->buffer[back];
    if (paint_xrgb(buffer->map, buffer->bytes, buffer->pitch, PRESENT_WIDTH, PRESENT_HEIGHT,
                   pixels, bytes, stride, width, height, format))
        return -1;

    if (!display->active) {
        if (drm_result(drmModeSetCrtc(display->fd, display->crtc, buffer->id, 0, 0,
                                     &display->connector, 1, &display->mode)))
            return -1;
        display->active = true;
    } else {
        display->events = 0;
        display->event_valid = false;
        if (drm_result(drmModePageFlip(display->fd, display->crtc, buffer->id,
                                      DRM_MODE_PAGE_FLIP_EVENT, display)))
            return -1;
        display->pending = true;
        if (wait_flip(display)) {
            display->failed = true;
            return -1;
        }
    }
    display->front = back;
    return 0;
}

int present_close(struct present *display)
{
    if (!display)
        return 0;
    int error = 0;
    if (display->pending && wait_flip(display))
        error = errno;
    if (display->active) {
        drmModeCrtc *saved = display->saved;
        int rc = saved->mode_valid
            ? drmModeSetCrtc(display->fd, display->crtc, saved->buffer_id, saved->x, saved->y,
                             &display->connector, 1, &saved->mode)
            : drmModeSetCrtc(display->fd, display->crtc, 0, 0, 0, NULL, 0, NULL);
        if (drm_result(rc) && !error)
            error = errno;
    }
    if (display->fd >= 0) {
        for (int i = 1; i >= 0; --i) {
            int released = release_buffer(display->fd, &display->buffer[i]);
            if (!error)
                error = released;
        }
        if (close(display->fd) < 0 && !error)
            error = errno;
    }
    drmModeFreeCrtc(display->saved);
    free(display);
    return error ? fail(error) : 0;
}
