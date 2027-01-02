// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include "present.h"
#include "weston-output-capture-client-protocol.h"

#include <GLES2/gl2.h>
#include <drm_fourcc.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <libweston/libweston.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <unistd.h>
#include <wayland-client.h>
#include <wayland-server-core.h>

enum { HDMI_WIDTH = 1920, HDMI_HEIGHT = 1080 };

struct capture_buffer {
    struct wl_buffer *buffer;
    uint8_t *pixels;
    size_t bytes;
    int32_t width, height, stride;
    uint32_t format;
};

struct bridge {
    struct weston_compositor *compositor;
    struct weston_output *output;
    struct wl_client *private_client;
    struct wl_display *display;
    struct wl_event_source *fd_event;
    struct wl_registry *registry;
    struct wl_output *proxy_output;
    struct wl_shm *shm;
    struct weston_capture_v1 *factory;
    struct weston_capture_source_v1 *capture;
    struct wl_listener composer_destroy;
    struct wl_listener output_destroy;
    struct wl_listener private_destroy;
    struct wl_listener frame;
    struct wl_listener authorize;
    struct capture_buffer buffer;
    struct present *hdmi;
    uint8_t *rgba;
    size_t rgba_capacity;
    int32_t width, height;
    uint32_t format;
    uint64_t hash, captures, changed, presented;
    bool reference, renderer_ok, pending, dirty, failed;
};

static void fail_bridge(struct bridge *bridge, const char *operation, int error)
{
    if (bridge->failed)
        return;
    bridge->failed = true;
    weston_log("weston-hdmi %s failed (%s)\n", operation, strerror(error ? error : EIO));
    weston_compositor_exit_with_code(bridge->compositor, EXIT_FAILURE);
}

static int flush_display(struct bridge *bridge)
{
    uint32_t mask = WL_EVENT_READABLE;
    if (wl_display_flush(bridge->display) < 0) {
        if (errno != EAGAIN)
            return -1;
        mask |= WL_EVENT_WRITABLE;
    }
    wl_event_source_fd_update(bridge->fd_event, mask);
    return 0;
}

static void destroy_buffer(struct capture_buffer *buffer)
{
    if (buffer->buffer)
        wl_buffer_destroy(buffer->buffer);
    if (buffer->pixels)
        munmap(buffer->pixels, buffer->bytes);
    *buffer = (struct capture_buffer){0};
}

static bool capture_format(uint32_t drm, uint32_t *shm)
{
    switch (drm) {
    case DRM_FORMAT_XRGB8888: *shm = WL_SHM_FORMAT_XRGB8888; return true;
    case DRM_FORMAT_ARGB8888: *shm = WL_SHM_FORMAT_ARGB8888; return true;
    case DRM_FORMAT_XBGR8888: *shm = WL_SHM_FORMAT_XBGR8888; return true;
    case DRM_FORMAT_ABGR8888: *shm = WL_SHM_FORMAT_ABGR8888; return true;
    default: return false;
    }
}

static int create_buffer(struct bridge *bridge)
{
    int32_t width = bridge->width, height = bridge->height;
    uint32_t format = bridge->format;
    struct capture_buffer *b = &bridge->buffer;
    if (width == b->width && height == b->height && format == b->format)
        return 0;
    if (!bridge->reference && (width != HDMI_WIDTH || height != HDMI_HEIGHT)) {
        errno = ENOTSUP;
        return -1;
    }
    uint32_t shm_format;
    if (!capture_format(format, &shm_format)) {
        weston_log("weston-hdmi unsupported capture FourCC=0x%08" PRIx32 "\n", format);
        errno = ENOTSUP;
        return -1;
    }
    int64_t stride = (int64_t)width * 4;
    if (width <= 0 || height <= 0 || stride > INT32_MAX || height > INT32_MAX / stride) {
        errno = EOVERFLOW;
        return -1;
    }
    int32_t bytes = (int32_t)(stride * height);
    destroy_buffer(b);
    const int seal = F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL;
    int fd = memfd_create("weston-hdmi-capture", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    if (fd < 0)
        return -1;
    int status = -1;
    struct wl_shm_pool *pool = NULL;
    if (ftruncate(fd, bytes) < 0 || fcntl(fd, F_ADD_SEALS, seal) < 0)
        goto done;
    void *pixels = mmap(NULL, (size_t)bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        goto done;
    *b = (struct capture_buffer){.pixels = pixels, .bytes = (size_t)bytes, .width = width,
                                .height = height, .stride = (int32_t)stride, .format = format};
    pool = wl_shm_create_pool(bridge->shm, fd, bytes);
    if (!pool)
        goto done;
    b->buffer = wl_shm_pool_create_buffer(pool, 0, width, height, (int32_t)stride, shm_format);
    if (!b->buffer)
        goto done;
    weston_log("weston-hdmi capture_buffer=%dx%d FourCC=0x%08" PRIx32 " bytes=%d seals=0x%x\n",
               width, height, format, bytes, seal);
    status = 0;
done:
    {
        int error = errno;
        if (pool)
            wl_shm_pool_destroy(pool);
        close(fd);
        if (status) {
            destroy_buffer(b);
            errno = error ? error : EIO;
        }
    }
    return status;
}

static void capture_when_ready(struct bridge *bridge)
{
    if (bridge->failed || !bridge->renderer_ok || !bridge->capture || bridge->pending ||
        !bridge->dirty || bridge->width <= 0 || bridge->height <= 0 || bridge->format == 0)
        return;
    if (create_buffer(bridge) < 0) {
        fail_bridge(bridge, "allocate negotiated capture buffer", errno);
        return;
    }
    bridge->pending = true;
    bridge->dirty = false;
    weston_capture_source_v1_capture(bridge->capture, bridge->buffer.buffer);
    if (flush_display(bridge) < 0)
        fail_bridge(bridge, "send capture request", errno);
}

static void capture_format_event(void *data, struct weston_capture_source_v1 *capture, uint32_t format)
{
    (void)capture;
    struct bridge *bridge = data;
    bridge->format = format;
    bridge->dirty = true;
}

static void capture_size(void *data, struct weston_capture_source_v1 *capture,
                         int32_t width, int32_t height)
{
    (void)capture;
    struct bridge *bridge = data;
    bridge->width = width;
    bridge->height = height;
    bridge->dirty = true;
}

static uint64_t rgb_hash(const struct capture_buffer *b, bool bgra)
{
    uint64_t hash = UINT64_C(14695981039346656037);
    for (size_t i = 0; i < b->bytes; i += 4) {
        const uint8_t *p = b->pixels + i;
        hash = (hash ^ p[bgra ? 2 : 0]) * UINT64_C(1099511628211);
        hash = (hash ^ p[1]) * UINT64_C(1099511628211);
        hash = (hash ^ p[bgra ? 0 : 2]) * UINT64_C(1099511628211);
    }
    return hash;
}

static const uint8_t *rgba_pixels(struct bridge *bridge, bool bgra)
{
    const struct capture_buffer *b = &bridge->buffer;
    if (!bgra)
        return b->pixels;
    if (bridge->rgba_capacity < b->bytes) {
        uint8_t *rgba = realloc(bridge->rgba, b->bytes);
        if (!rgba)
            return NULL;
        bridge->rgba = rgba;
        bridge->rgba_capacity = b->bytes;
    }
    for (size_t i = 0; i < b->bytes; i += 4) {
        bridge->rgba[i] = b->pixels[i + 2];
        bridge->rgba[i + 1] = b->pixels[i + 1];
        bridge->rgba[i + 2] = b->pixels[i];
        bridge->rgba[i + 3] = 255;
    }
    return bridge->rgba;
}

static void capture_complete(void *data, struct weston_capture_source_v1 *capture)
{
    (void)capture;
    struct bridge *bridge = data;
    const struct capture_buffer *b = &bridge->buffer;
    bridge->pending = false;
    if (bridge->failed)
        return;
    bool bgra = b->format == DRM_FORMAT_XRGB8888 || b->format == DRM_FORMAT_ARGB8888;
    uint64_t hash = rgb_hash(b, bgra);
    bool changed = bridge->captures == 0 || hash != bridge->hash;
    ++bridge->captures;
    if (!changed)
        return;
    bridge->hash = hash;
    ++bridge->changed;
    if (!bridge->reference) {
        if (!bridge->hdmi && present_open(&bridge->hdmi, NULL)) {
            fail_bridge(bridge, "open HDMI card0", errno);
            return;
        }
        const uint8_t *rgba = rgba_pixels(bridge, bgra);
        if (!rgba || present_frame(bridge->hdmi, rgba, b->bytes, (size_t)b->stride,
                                   (uint32_t)b->width, (uint32_t)b->height, PRESENT_RGBA32)) {
            fail_bridge(bridge, "present HDMI frame", errno);
            return;
        }
        ++bridge->presented;
    }
    if (bridge->changed <= 8 || bridge->changed % 60 == 0)
        weston_log("weston-hdmi captured=%" PRIu64 " changed=%" PRIu64 " presented=%" PRIu64
                   " rgb_fnv1a64=%016" PRIx64 "\n", bridge->captures, bridge->changed,
                   bridge->presented, bridge->hash);
}

static void capture_retry(void *data, struct weston_capture_source_v1 *capture)
{
    (void)capture;
    struct bridge *bridge = data;
    if (bridge->buffer.width == bridge->width && bridge->buffer.height == bridge->height &&
        bridge->buffer.format == bridge->format) {
        fail_bridge(bridge, "capture buffer rejected without a mode change", EINVAL);
        return;
    }
    bridge->pending = false;
    bridge->dirty = true;
}

static void capture_failed(void *data, struct weston_capture_source_v1 *capture, const char *message)
{
    (void)capture;
    struct bridge *bridge = data;
    bridge->pending = false;
    weston_log("weston-hdmi Weston capture error %s\n", message ? message : "unspecified");
    fail_bridge(bridge, "capture Weston framebuffer", EIO);
}

static const struct weston_capture_source_v1_listener capture_listener = {
    .format = capture_format_event,
    .size = capture_size,
    .complete = capture_complete,
    .retry = capture_retry,
    .failed = capture_failed,
};

static void registry_global(void *data, struct wl_registry *registry, uint32_t name,
                            const char *interface, uint32_t version)
{
    (void)version;
    struct bridge *bridge = data;
    if (!strcmp(interface, wl_output_interface.name) && !bridge->proxy_output)
        bridge->proxy_output = wl_registry_bind(registry, name, &wl_output_interface, 1);
    else if (!strcmp(interface, wl_shm_interface.name) && !bridge->shm)
        bridge->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
    else if (!strcmp(interface, weston_capture_v1_interface.name) && !bridge->factory)
        bridge->factory = wl_registry_bind(registry, name, &weston_capture_v1_interface, 1);
}

static void registry_remove(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)data;
    (void)registry;
    (void)name;
}

static const struct wl_registry_listener registry_listener = {
    .global = registry_global, .global_remove = registry_remove,
};

static void discovery_done(void *data, struct wl_callback *callback, uint32_t serial)
{
    (void)serial;
    struct bridge *bridge = data;
    wl_callback_destroy(callback);
    if (!bridge->factory || !bridge->proxy_output || !bridge->shm) {
        fail_bridge(bridge, "discover Weston output capture and wl_shm", ENOTSUP);
        return;
    }
    bridge->capture = weston_capture_v1_create(bridge->factory, bridge->proxy_output,
                                               WESTON_CAPTURE_V1_SOURCE_FRAMEBUFFER);
    if (!bridge->capture || weston_capture_source_v1_add_listener(bridge->capture, &capture_listener, bridge) < 0)
        fail_bridge(bridge, "create framebuffer capture source", errno);
}

static const struct wl_callback_listener discovery_listener = {.done = discovery_done};

static int dispatch_capture(int fd, uint32_t events, void *data)
{
    (void)fd;
    struct bridge *bridge = data;
    struct wl_display *display = bridge->display;
    if (bridge->failed)
        return 0;
    if (events & (WL_EVENT_HANGUP | WL_EVENT_ERROR)) {
        fail_bridge(bridge, "read Weston capture connection", EPIPE);
        return 0;
    }
    if (events & WL_EVENT_READABLE) {
        while (wl_display_prepare_read(display) != 0) {
            if (wl_display_dispatch_pending(display) < 0)
                goto bad_display;
        }
        if (wl_display_read_events(display) < 0 || wl_display_dispatch_pending(display) < 0)
            goto bad_display;
    }
    capture_when_ready(bridge);
    if (!bridge->failed && flush_display(bridge) < 0)
        goto bad_display;
    return 0;
bad_display:
    fail_bridge(bridge, "dispatch Weston capture events", errno);
    return 0;
}

static void authorize_capture(struct wl_listener *listener, struct weston_output_capture_attempt *attempt)
{
    struct bridge *bridge = wl_container_of(listener, bridge, authorize);
    if (attempt->who->client == bridge->private_client && attempt->who->output == bridge->output)
        attempt->authorized = true;
}

static void private_client_gone(struct wl_listener *listener, void *data)
{
    (void)data;
    struct bridge *bridge = wl_container_of(listener, bridge, private_destroy);
    wl_list_remove(&bridge->private_destroy.link);
    bridge->private_client = NULL;
}

static bool is_hardware(const char *renderer)
{
    return strstr(renderer, "zink") && strstr(renderer, "NVK") &&
           (strstr(renderer, "GV11B") || strstr(renderer, "Xavier")) &&
           !strstr(renderer, "llvmpipe") && !strstr(renderer, "lavapipe");
}

static void output_frame(struct wl_listener *listener, void *data)
{
    struct bridge *bridge = wl_container_of(listener, bridge, frame);
    if (bridge->failed)
        return;
    if (!bridge->renderer_ok) {
        const char *renderer = (const char *)glGetString(GL_RENDERER);
        weston_log("weston-hdmi mode=%s renderer=\"%s\"\n",
                   bridge->reference ? "CAPTURE_ONLY" : "GV11B_HDMI", renderer ? renderer : "unavailable");
        if (!renderer || (!bridge->reference && !is_hardware(renderer))) {
            fail_bridge(bridge, "require live NVK GV11B Zink renderer", ENODEV);
            return;
        }
        bridge->renderer_ok = true;
    }
    if (data && pixman_region32_not_empty(data))
        bridge->dirty = true;
    capture_when_ready(bridge);
}

static void output_gone(struct wl_listener *listener, void *data)
{
    (void)data;
    struct bridge *bridge = wl_container_of(listener, bridge, output_destroy);
    wl_list_remove(&bridge->frame.link);
    wl_list_remove(&bridge->output_destroy.link);
    bridge->output = NULL;
}

static void destroy_bridge(struct bridge *bridge)
{
    if (bridge->fd_event)
        wl_event_source_remove(bridge->fd_event);
    if (bridge->capture)
        weston_capture_source_v1_destroy(bridge->capture);
    destroy_buffer(&bridge->buffer);
    if (bridge->display)
        wl_display_disconnect(bridge->display);
    if (bridge->private_client)
        wl_client_destroy(bridge->private_client);
    free(bridge->rgba);
    free(bridge);
}

static void compositor_gone(struct wl_listener *listener, void *data)
{
    (void)data;
    struct bridge *bridge = wl_container_of(listener, bridge, composer_destroy);
    wl_list_remove(&bridge->composer_destroy.link);
    wl_list_remove(&bridge->authorize.link);
    if (bridge->output)
        output_gone(&bridge->output_destroy, NULL);
    int result = present_close(bridge->hdmi);
    if (result)
        weston_log("weston-hdmi restore failed (%s)\n", strerror(errno));
    weston_log("weston-hdmi summary captures=%" PRIu64 " changed=%" PRIu64
               " presented=%" PRIu64 " restore=%s\n", bridge->captures, bridge->changed,
               bridge->presented, result ? "failed" : bridge->reference ? "capture-only" : "ok");
    destroy_bridge(bridge);
}

static int create_connection(struct bridge *bridge)
{
    int pair[2];
    if (socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair) < 0)
        return -1;
    struct wl_display *server = bridge->compositor->wl_display;
    bridge->private_client = wl_client_create(server, pair[0]);
    if (!bridge->private_client) {
        int error = errno;
        close(pair[0]);
        close(pair[1]);
        errno = error;
        return -1;
    }
    bridge->private_destroy.notify = private_client_gone;
    wl_client_add_destroy_listener(bridge->private_client, &bridge->private_destroy);
    bridge->display = wl_display_connect_to_fd(pair[1]);
    if (!bridge->display)
        return -1;
    bridge->fd_event = wl_event_loop_add_fd(wl_display_get_event_loop(server),
                                            wl_display_get_fd(bridge->display), WL_EVENT_READABLE,
                                            dispatch_capture, bridge);
    if (!bridge->fd_event)
        return -1;
    bridge->registry = wl_display_get_registry(bridge->display);
    if (!bridge->registry || wl_registry_add_listener(bridge->registry, &registry_listener, bridge) < 0)
        return -1;
    struct wl_callback *sync = wl_display_sync(bridge->display);
    if (!sync || wl_callback_add_listener(sync, &discovery_listener, bridge) < 0)
        return -1;
    return flush_display(bridge);
}

WL_EXPORT int wet_module_init(struct weston_compositor *compositor, int *argc, char *argv[])
{
    (void)argc;
    (void)argv;
    struct weston_output *output;
    if (wl_list_length(&compositor->output_list) != 1) {
        weston_log("weston-hdmi requires one enabled headless output\n");
        return -1;
    }
    output = wl_container_of(compositor->output_list.next, output, link);
    if (!output->current_mode || weston_get_backend_type(output->backend) != WESTON_BACKEND_HEADLESS) {
        weston_log("weston-hdmi requires the Weston headless backend\n");
        return -1;
    }
    const char *reference = getenv("KERUBA_WESTON_HDMI_CAPTURE_ONLY");
    bool capture_only = reference && strcmp(reference, "1") == 0;
    if (!capture_only && (output->current_mode->width != HDMI_WIDTH || output->current_mode->height != HDMI_HEIGHT)) {
        weston_log("weston-hdmi requires 1920x1080 headless output for physical HDMI\n");
        return -1;
    }
    struct bridge *bridge = calloc(1, sizeof(*bridge));
    if (!bridge)
        return -1;
    bridge->compositor = compositor;
    bridge->output = output;
    bridge->reference = capture_only;
    bridge->dirty = true;
    if (create_connection(bridge) < 0) {
        weston_log("weston-hdmi private capture connection failed (%s)\n", strerror(errno));
        destroy_bridge(bridge);
        return -1;
    }
    if (!weston_compositor_add_destroy_listener_once(compositor, &bridge->composer_destroy, compositor_gone)) {
        destroy_bridge(bridge);
        return -1;
    }
    weston_compositor_add_screenshot_authority(compositor, &bridge->authorize, authorize_capture);
    bridge->frame.notify = output_frame;
    bridge->output_destroy.notify = output_gone;
    wl_signal_add(&output->frame_signal, &bridge->frame);
    wl_signal_add(&output->destroy_signal, &bridge->output_destroy);
    weston_output_schedule_repaint(output);
    return 0;
}
