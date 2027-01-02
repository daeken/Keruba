// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include "window.h"
#include "titlebar.h"
#include "xdg-shell-client-protocol.h"
#include "viewporter-client-protocol.h"
#ifdef TIDE_DMABUF
#include "linux-dmabuf-v1-client-protocol.h"
#endif

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>

enum {
    BUFFERS = 2, STRIDE = RGBA_WIDTH * 4, EVENT_TIMEOUT_MS = 8000,
    DIRECT_ALIGN = 4096, DIRECT_TAIL = 8,
    DIRECT_BYTES = (WINDOW_DIRECT_GUARD + STRIDE * RGBA_HEIGHT + DIRECT_TAIL + DIRECT_ALIGN - 1)
                   / DIRECT_ALIGN * DIRECT_ALIGN,
    EXPORT_BYTES = (STRIDE * RGBA_HEIGHT + DIRECT_TAIL + DIRECT_ALIGN - 1)
                   / DIRECT_ALIGN * DIRECT_ALIGN,
};
#ifdef TIDE_DMABUF
/* DRM fourcc AB24 and the explicitly advertised linear modifier. */
enum { DMABUF_VERSION = 3, ABGR8888_FOURCC = 0x34324241 };
#endif

struct client;
struct frame_buffer {
    struct client *owner;
    struct wl_buffer *buffer;
    void *mapping;
    uint32_t *pixels;
    int32_t width, height, stride, bytes;
    bool busy;
};

struct input_state {
    window_input_fn handler;
    void *context;
    struct wl_seat *seat;
    struct wl_pointer *pointer;
    struct wl_keyboard *keyboard;
    uint32_t name;
    wl_fixed_t x, y;
    int32_t width, height;
    bool fullscreen, pointer_focus, keyboard_focus;
};

struct client {
    struct wl_display *display;
    struct titlebar titlebar;
    bool desktop;
    struct input_state input;
    struct wl_registry *registry;
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct xdg_wm_base *wm;
    struct wp_viewporter *viewporter;
    struct wp_viewport *viewport;
    uint32_t compositor_name, shm_name, wm_name, viewporter_name;
    window_unmap_fn unmap;
    window_export_fn export_buffer;
#ifdef TIDE_DMABUF
    struct zwp_linux_dmabuf_v1 *dmabuf;
    uint32_t dmabuf_name;
    bool dmabuf_linear, import_pending;
#endif
    void *unmap_context;
    uint64_t draw_sequence, active_lease;
    unsigned draw_slot;
    int direct_error;
    bool layout_dirty;
    struct wl_surface *surface;
    struct xdg_surface *shell_surface;
    struct xdg_toplevel *toplevel;
    struct wl_callback *sync;
    struct wl_callback *frame;
    struct frame_buffer buffers[BUFFERS];
    int32_t width, height;
    int32_t pending_width, pending_height;
    unsigned next;
    unsigned busy;
    unsigned busy_peak;
    uint32_t committed;
    uint32_t callbacks;
    uint32_t releases;
    bool configured;
    bool xrgb, abgr;
    bool closed, started;
    int64_t start_ms;
};

static volatile sig_atomic_t interrupted;
static struct client session;

static void stop(int signal_number)
{
    interrupted = signal_number;
}

static int fail(int error)
{
    errno = error;
    return -1;
}

static bool reject_draw(int error)
{
    errno = error;
    return false;
}

static int64_t now_ms(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        return -1;
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static void report_error(const struct client *c, const char *operation)
{
    int error = errno;
    if (c->display && wl_display_get_error(c->display) == EPROTO) {
        const struct wl_interface *interface = NULL;
        uint32_t object = 0;
        uint32_t code = wl_display_get_protocol_error(c->display, &interface, &object);
        fprintf(stderr, "%s failed on protocol interface=%s object=%" PRIu32 " error=%" PRIu32 "\n",
                operation, interface ? interface->name : "unknown", object, code);
    } else {
        fprintf(stderr, "%s failed (%s)\n", operation, strerror(error));
    }
}

enum { PUMP_PROGRESS = 1, PUMP_DISPATCHED };

static int dispatch_pending(struct wl_display *display)
{
    int dispatched = wl_display_dispatch_pending(display);
    if (dispatched < 0)
        return -1;
    return dispatched ? PUMP_DISPATCHED : PUMP_PROGRESS;
}

/* A positive result means progress or an interrupted poll worth retrying.
 * Zero means the deadline expired. A prepared read has one matching read
 * or cancellation, including around socket backpressure and termination.
 * A zero deadline polls already available events without blocking. */
static int pump(struct client *c, int64_t deadline, bool *stdin_ready)
{
    if (stdin_ready)
        *stdin_ready = false;
    if (interrupted)
        return fail(EINTR);
    if (wl_display_prepare_read(c->display) != 0)
        return dispatch_pending(c->display);

    short events = POLLIN;
    if (wl_display_flush(c->display) < 0) {
        int error = errno;
        if (error != EAGAIN) {
            wl_display_cancel_read(c->display);
            return fail(error);
        }
        events |= POLLOUT;
    }
    int64_t now = deadline ? now_ms() : 0;
    if (now < 0) {
        int error = errno;
        wl_display_cancel_read(c->display);
        return fail(error);
    }
    if ((deadline && now >= deadline) || interrupted) {
        wl_display_cancel_read(c->display);
        return interrupted ? fail(EINTR) : 0;
    }
    struct pollfd fds[] = {
        {.fd = wl_display_get_fd(c->display), .events = events},
        {.fd = STDIN_FILENO, .events = POLLIN},
    };
    const int64_t left = deadline - now;
    int ready = poll(fds, stdin_ready ? 2 : 1, left > INT_MAX ? INT_MAX : (int)left);
    if (ready <= 0) {
        int error = errno;
        wl_display_cancel_read(c->display);
        if (ready == 0)
            return left > INT_MAX ? PUMP_PROGRESS : 0;
        return error == EINTR && !interrupted ? PUMP_PROGRESS : fail(error);
    }
    if (stdin_ready)
        *stdin_ready = (fds[1].revents & (POLLIN | POLLHUP | POLLERR | POLLNVAL)) != 0;
    if (fds[0].revents & POLLIN) {
        if (wl_display_read_events(c->display) < 0)
            return -1;
        return dispatch_pending(c->display);
    }
    wl_display_cancel_read(c->display);
    if (fds[0].revents & (POLLERR | POLLHUP | POLLNVAL))
        return fail(EPIPE);
    return PUMP_PROGRESS;
}

enum wait_for {
    DISCOVERY, FIRST_CONFIGURE, NEXT_BUFFER, LAST_FRAME, RELEASED,
#ifdef TIDE_DMABUF
    DMABUF_IMPORT,
#endif
};

static bool ready(const struct client *c, enum wait_for what)
{
    switch (what) {
    case DISCOVERY: return c->sync == NULL;
    case FIRST_CONFIGURE: return c->configured && (c->unmap || c->xrgb);
    case NEXT_BUFFER: return c->frame == NULL && c->busy < BUFFERS;
    case LAST_FRAME: return c->frame == NULL;
    case RELEASED: return c->busy == 0;
#ifdef TIDE_DMABUF
    case DMABUF_IMPORT: return !c->import_pending;
#endif
    }
    return false;
}

static int wait_for(struct client *c, enum wait_for what)
{
    int64_t start = now_ms();
    if (start < 0)
        return -1;
    while (!ready(c, what)) {
        if (c->direct_error)
            return fail(c->direct_error);
        if (c->closed && !((c->desktop || c->input.handler) && what == RELEASED))
            return fail(ECANCELED);
        int rc = pump(c, start + EVENT_TIMEOUT_MS, NULL);
        if (rc <= 0)
            return rc < 0 ? -1 : fail(ETIMEDOUT);
    }
    if (c->direct_error)
        return fail(c->direct_error);
    return interrupted ? fail(EINTR) : 0;
}

static void ping(void *data, struct xdg_wm_base *wm, uint32_t serial)
{
    (void)data;
    xdg_wm_base_pong(wm, serial);
}

static const struct xdg_wm_base_listener wm_listener = {.ping = ping};

static void shm_format(void *data, struct wl_shm *shm, uint32_t format)
{
    (void)shm;
    struct client *c = data;
    if (format == WL_SHM_FORMAT_XRGB8888)
        c->xrgb = true;
    else if (format == WL_SHM_FORMAT_ABGR8888)
        c->abgr = true;
}

static const struct wl_shm_listener shm_listener = {.format = shm_format};

#ifdef TIDE_DMABUF
static void dma_format(void *data, struct zwp_linux_dmabuf_v1 *dmabuf, uint32_t format)
{
    (void)data;
    (void)dmabuf;
    (void)format;
}

static void dma_modifier(void *data, struct zwp_linux_dmabuf_v1 *dmabuf, uint32_t format,
                         uint32_t modifier_hi, uint32_t modifier_lo)
{
    (void)dmabuf;
    struct client *c = data;
    if (format == ABGR8888_FOURCC && modifier_hi == 0 && modifier_lo == 0)
        c->dmabuf_linear = true;
}

static const struct zwp_linux_dmabuf_v1_listener dma_listener = {
    .format = dma_format, .modifier = dma_modifier,
};
#endif

static int32_t input_coordinate(wl_fixed_t value, int32_t length)
{
    int32_t pixel = wl_fixed_to_int(value);
    if (pixel < 0 || length <= 0)
        return 0;
    return pixel < length ? pixel : length - 1;
}

static void input_event(struct input_state *input, enum window_input_type type,
                        uint32_t code, bool pressed, double scroll)
{
    const struct window_input event = {
        .type = type,
        .x = input_coordinate(input->x, input->width),
        .y = input_coordinate(input->y, input->height),
        .width = input->width, .height = input->height,
        .code = code, .pressed = pressed, .scroll = scroll,
    };
    input->handler(input->context, &event);
}

static void pointer_enter(void *data, struct wl_pointer *pointer, uint32_t serial,
                          struct wl_surface *surface, wl_fixed_t x, wl_fixed_t y)
{
    (void)pointer; (void)serial;
    struct client *c = data;
    if (surface != c->surface || c->closed)
        return;
    c->input.pointer_focus = true;
    c->input.x = x;
    c->input.y = y;
    input_event(&c->input, WINDOW_ENTER, 0, false, 0);
}

static void pointer_blur(struct client *c)
{
    if (!c->input.pointer_focus)
        return;
    c->input.pointer_focus = false;
    if (!c->closed)
        input_event(&c->input, WINDOW_LEAVE, 0, false, 0);
}

static void pointer_leave(void *data, struct wl_pointer *pointer, uint32_t serial,
                          struct wl_surface *surface)
{
    (void)pointer; (void)serial;
    struct client *c = data;
    if (surface == c->surface)
        pointer_blur(c);
}

static void pointer_move(void *data, struct wl_pointer *pointer, uint32_t time,
                         wl_fixed_t x, wl_fixed_t y)
{
    (void)pointer; (void)time;
    struct client *c = data;
    if (!c->input.pointer_focus || c->closed)
        return;
    c->input.x = x;
    c->input.y = y;
    input_event(&c->input, WINDOW_MOVE, 0, false, 0);
}

static void pointer_button(void *data, struct wl_pointer *pointer, uint32_t serial, uint32_t time,
                           uint32_t button, uint32_t state)
{
    (void)pointer; (void)serial; (void)time;
    struct client *c = data;
    if (c->input.pointer_focus && !c->closed)
        input_event(&c->input, WINDOW_BUTTON, button, state == WL_POINTER_BUTTON_STATE_PRESSED, 0);
}

static void pointer_axis(void *data, struct wl_pointer *pointer, uint32_t time, uint32_t axis, wl_fixed_t value)
{
    (void)pointer; (void)time;
    struct client *c = data;
    if (c->input.pointer_focus && !c->closed && axis == WL_POINTER_AXIS_VERTICAL_SCROLL && value)
        input_event(&c->input, WINDOW_SCROLL, 0, false, wl_fixed_to_double(value));
}

static void pointer_frame(void *data, struct wl_pointer *pointer)
{
    (void)data; (void)pointer;
}

static void pointer_axis_source(void *data, struct wl_pointer *pointer, uint32_t source)
{
    (void)data; (void)pointer; (void)source;
}

static void pointer_axis_stop(void *data, struct wl_pointer *pointer, uint32_t time, uint32_t axis)
{
    (void)data; (void)pointer; (void)time; (void)axis;
}

static void pointer_axis_discrete(void *data, struct wl_pointer *pointer, uint32_t axis, int32_t count)
{
    (void)data; (void)pointer; (void)axis; (void)count;
}

static const struct wl_pointer_listener pointer_listener = {
    .enter = pointer_enter, .leave = pointer_leave, .motion = pointer_move,
    .button = pointer_button, .axis = pointer_axis, .frame = pointer_frame,
    .axis_source = pointer_axis_source, .axis_stop = pointer_axis_stop,
    .axis_discrete = pointer_axis_discrete,
};

static void keyboard_keymap(void *data, struct wl_keyboard *keyboard, uint32_t format,
                            int32_t fd, uint32_t size)
{
    (void)data; (void)keyboard; (void)format; (void)size;
    close(fd);
}

static void keyboard_enter(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                           struct wl_surface *surface, struct wl_array *keys)
{
    (void)keyboard; (void)serial; (void)keys;
    struct client *c = data;
    c->input.keyboard_focus = surface == c->surface;
}

static void keyboard_leave(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                           struct wl_surface *surface)
{
    (void)keyboard; (void)serial;
    struct client *c = data;
    if (surface == c->surface)
        c->input.keyboard_focus = false;
}

static void keyboard_key(void *data, struct wl_keyboard *keyboard, uint32_t serial, uint32_t time,
                         uint32_t key, uint32_t state)
{
    (void)keyboard; (void)serial; (void)time;
    struct client *c = data;
    if (c->input.keyboard_focus && !c->closed && state == WL_KEYBOARD_KEY_STATE_PRESSED)
        input_event(&c->input, WINDOW_KEY, key, true, 0);
}

static void keyboard_modifiers(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                               uint32_t depressed, uint32_t latched, uint32_t locked, uint32_t group)
{
    (void)data; (void)keyboard; (void)serial;
    (void)depressed; (void)latched; (void)locked; (void)group;
}

static void keyboard_repeat(void *data, struct wl_keyboard *keyboard, int32_t rate, int32_t delay)
{
    (void)data; (void)keyboard; (void)rate; (void)delay;
}

static const struct wl_keyboard_listener keyboard_listener = {
    .keymap = keyboard_keymap, .enter = keyboard_enter, .leave = keyboard_leave,
    .key = keyboard_key, .modifiers = keyboard_modifiers, .repeat_info = keyboard_repeat,
};

static void input_drop_pointer(struct input_state *input)
{
    if (!input->pointer)
        return;
    if (wl_pointer_get_version(input->pointer) >= WL_POINTER_RELEASE_SINCE_VERSION)
        wl_pointer_release(input->pointer);
    else
        wl_pointer_destroy(input->pointer);
    input->pointer = NULL;
    input->pointer_focus = false;
}

static void input_drop_keyboard(struct input_state *input)
{
    if (!input->keyboard)
        return;
    if (wl_keyboard_get_version(input->keyboard) >= WL_KEYBOARD_RELEASE_SINCE_VERSION)
        wl_keyboard_release(input->keyboard);
    else
        wl_keyboard_destroy(input->keyboard);
    input->keyboard = NULL;
    input->keyboard_focus = false;
}

static void seat_capabilities(void *data, struct wl_seat *seat, uint32_t capabilities)
{
    struct client *c = data;
    struct input_state *input = &c->input;
    if (!(capabilities & WL_SEAT_CAPABILITY_POINTER)) {
        pointer_blur(c);
        input_drop_pointer(input);
    } else if (!input->pointer && !c->closed) {
        input->pointer = wl_seat_get_pointer(seat);
        if (!input->pointer || wl_pointer_add_listener(input->pointer, &pointer_listener, c) < 0)
            c->direct_error = ENOMEM;
    }
    if (!(capabilities & WL_SEAT_CAPABILITY_KEYBOARD)) {
        input_drop_keyboard(input);
    } else if (!input->keyboard && !c->closed) {
        input->keyboard = wl_seat_get_keyboard(seat);
        if (!input->keyboard || wl_keyboard_add_listener(input->keyboard, &keyboard_listener, c) < 0)
            c->direct_error = ENOMEM;
    }
}

static void seat_name(void *data, struct wl_seat *seat, const char *name)
{
    (void)data; (void)seat; (void)name;
}

static const struct wl_seat_listener seat_listener = {
    .capabilities = seat_capabilities, .name = seat_name,
};

static void input_drop_seat(struct input_state *input)
{
    input_drop_pointer(input);
    input_drop_keyboard(input);
    if (!input->seat)
        return;
    if (wl_seat_get_version(input->seat) >= WL_SEAT_RELEASE_SINCE_VERSION)
        wl_seat_release(input->seat);
    else
        wl_seat_destroy(input->seat);
    input->seat = NULL;
}

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version)
{
    struct client *c = data;
    if (c->desktop)
        titlebar_global(&c->titlebar, registry, name, interface, version);
    if (!strcmp(interface, wl_compositor_interface.name) && !c->compositor) {
        c->compositor_name = name;
        uint32_t supported = WL_SURFACE_DAMAGE_BUFFER_SINCE_VERSION;
        c->compositor = wl_registry_bind(registry, name, &wl_compositor_interface,
                                         version < supported ? version : supported);
    } else if (!strcmp(interface, wl_shm_interface.name) && !c->shm && (!c->export_buffer || c->desktop)) {
        c->shm_name = name;
        c->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
        if (c->shm)
            wl_shm_add_listener(c->shm, &shm_listener, c);
#ifdef TIDE_DMABUF
    } else if (c->export_buffer && !c->dmabuf && version >= DMABUF_VERSION &&
               !strcmp(interface, zwp_linux_dmabuf_v1_interface.name)) {
        c->dmabuf_name = name;
        c->dmabuf = wl_registry_bind(registry, name, &zwp_linux_dmabuf_v1_interface,
                                     DMABUF_VERSION);
        if (!c->dmabuf || zwp_linux_dmabuf_v1_add_listener(c->dmabuf, &dma_listener, c) < 0)
            c->direct_error = errno ? errno : EIO;
#endif
    } else if (c->input.handler && !c->input.seat && !c->closed &&
               !strcmp(interface, wl_seat_interface.name)) {
        c->input.name = name;
        c->input.seat = wl_registry_bind(registry, name, &wl_seat_interface, version < 5 ? version : 5);
        if (!c->input.seat || wl_seat_add_listener(c->input.seat, &seat_listener, c) < 0)
            c->direct_error = ENOMEM;
    } else if (!strcmp(interface, wp_viewporter_interface.name) && !c->viewporter) {
        c->viewporter = wl_registry_bind(registry, name, &wp_viewporter_interface, 1);
        c->viewporter_name = name;
        c->layout_dirty = true;
    } else if (!strcmp(interface, xdg_wm_base_interface.name) && !c->wm) {
        c->wm_name = name;
        c->wm = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
        if (c->wm)
            xdg_wm_base_add_listener(c->wm, &wm_listener, c);
    }
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
    struct client *c = data;
    (void)registry;
    if (c->desktop)
        titlebar_remove(&c->titlebar, name);
    if (c->input.seat && c->input.name == name) {
        pointer_blur(c);
        input_drop_seat(&c->input);
    }
#ifdef TIDE_DMABUF
    if (c->dmabuf && name == c->dmabuf_name) {
        c->direct_error = ENODEV;
        return;
    }
#endif
    if (c->unmap && (name == c->wm_name || (c->shm && name == c->shm_name) ||
                     name == c->compositor_name ||
                     (c->viewporter && name == c->viewporter_name))) {
        c->direct_error = ENODEV;
        return;
    }
    if (c->viewporter && name == c->viewporter_name) {
        if (c->viewport) {
            wp_viewport_destroy(c->viewport);
            c->viewport = NULL;
        }
        wp_viewporter_destroy(c->viewporter);
        c->viewporter = NULL;
        c->layout_dirty = true;
    }
}

static const struct wl_registry_listener registry_listener = {.global = global, .global_remove = global_remove};

static void synced(void *data, struct wl_callback *callback, uint32_t serial)
{
    (void)serial;
    struct client *c = data;
    wl_callback_destroy(callback);
    c->sync = NULL;
}

static const struct wl_callback_listener sync_listener = {.done = synced};

static bool can_viewport(const struct client *c)
{
    return !c->desktop && c->viewporter && c->width > 0 && c->height > 0 &&
           (int64_t)c->width * RGBA_HEIGHT == (int64_t)c->height * RGBA_WIDTH;
}

static void surface_configure(void *data, struct xdg_surface *surface, uint32_t serial)
{
    struct client *c = data;
    xdg_surface_ack_configure(surface, serial);
    int32_t width = !c->desktop && c->pending_width > 0 ? c->pending_width : RGBA_WIDTH;
    int32_t height = !c->desktop && c->pending_height > 0 ? c->pending_height : RGBA_HEIGHT;
    if (c->unmap && !c->desktop && c->viewporter) {
        /* Tilers suggest the whole available rectangle. Keep the registered
         * planes fixed and fit the largest exact-aspect destination inside it.
         * A smaller window geometry lets the compositor center the content. */
        _Static_assert(RGBA_WIDTH * 9 == RGBA_HEIGHT * 16, "direct image aspect");
        int32_t units = width / 16 < height / 9 ? width / 16 : height / 9;
        if (!units) {
            c->direct_error = ENOTSUP;
            return;
        }
        width = units * 16;
        height = units * 9;
        if (width != c->width || height != c->height)
            printf("wayland_direct_configure=%dx%d destination=%dx%d\n",
                   c->pending_width, c->pending_height, width, height);
    }
    const bool resized = !c->configured || c->width != width || c->height != height;
    c->width = width;
    c->height = height;
    c->configured = true;
    c->layout_dirty = true;
    if (c->unmap && !c->direct_error && (c->width != RGBA_WIDTH || c->height != RGBA_HEIGHT) &&
        !can_viewport(c))
        c->direct_error = ENOTSUP;
    if (resized && c->input.handler && !c->closed && !c->direct_error) {
        const struct window_input event = {.type = WINDOW_RESIZE, .width = width, .height = height};
        c->input.handler(c->input.context, &event);
    }
}

static const struct xdg_surface_listener surface_listener = {.configure = surface_configure};

static void toplevel_configure(void *data, struct xdg_toplevel *toplevel, int32_t width,
                               int32_t height, struct wl_array *states)
{
    (void)toplevel;
    struct client *c = data;
    if (c->desktop) {
        uint32_t *state;
        wl_array_for_each(state, states) {
            if (*state == XDG_TOPLEVEL_STATE_MAXIMIZED || *state == XDG_TOPLEVEL_STATE_FULLSCREEN)
                c->direct_error = ENOTSUP;
        }
    }
    c->pending_width = width;
    c->pending_height = height;
}

static void toplevel_close(void *data, struct xdg_toplevel *toplevel)
{
    (void)toplevel;
    ((struct client *)data)->closed = true;
}

static const struct xdg_toplevel_listener toplevel_listener = {
    .configure = toplevel_configure,
    .close = toplevel_close,
};

static void frame_done(void *data, struct wl_callback *callback, uint32_t time)
{
    (void)time;
    struct client *c = data;
    wl_callback_destroy(callback);
    c->frame = NULL;
    ++c->callbacks;
}

static const struct wl_callback_listener frame_listener = {.done = frame_done};

static void released(void *data, struct wl_buffer *buffer)
{
    (void)buffer;
    struct frame_buffer *slot = data;
    if (slot->busy) {
        slot->busy = false;
        --slot->owner->busy;
        ++slot->owner->releases;
    }
}

static const struct wl_buffer_listener buffer_listener = {.release = released};

static bool destroy_buffer(struct frame_buffer *slot)
{
    bool ok = true;
    if (slot->buffer)
        wl_buffer_destroy(slot->buffer);
    if (slot->mapping) {
        struct client *c = slot->owner;
        if (c->unmap)
            ok = c->unmap(c->unmap_context, (unsigned)(slot - c->buffers),
                          slot->mapping, (size_t)slot->bytes);
        if (ok)
            ok = munmap(slot->mapping, (size_t)slot->bytes) == 0;
    }
    *slot = (struct frame_buffer){0};
    return ok;
}

/* Viewport state and the matching buffer attachment take effect on the same
 * commit. Destroying a viewport clears its pending destination on commit. */
static int update_layout(struct client *c)
{
    if (c->direct_error)
        return fail(c->direct_error);
    if (!c->layout_dirty)
        return 0;
    if (can_viewport(c)) {
        if (!c->viewport) {
            c->viewport = wp_viewporter_get_viewport(c->viewporter, c->surface);
            if (!c->viewport)
                return -1;
        }
        wp_viewport_set_destination(c->viewport, c->width, c->height);
    } else if (c->viewport) {
        wp_viewport_destroy(c->viewport);
        c->viewport = NULL;
    }
    c->layout_dirty = false;
    return 0;
}

#ifdef TIDE_DMABUF
static void dma_created(void *data, struct zwp_linux_buffer_params_v1 *params,
                        struct wl_buffer *buffer)
{
    (void)params;
    struct frame_buffer *slot = data;
    slot->buffer = buffer;
    slot->owner->import_pending = false;
}

static void dma_failed(void *data, struct zwp_linux_buffer_params_v1 *params)
{
    (void)params;
    struct frame_buffer *slot = data;
    slot->owner->import_pending = false;
}

static const struct zwp_linux_buffer_params_v1_listener params_listener = {
    .created = dma_created, .failed = dma_failed,
};

static int import_buffer(struct client *c, struct frame_buffer *slot)
{
    struct zwp_linux_buffer_params_v1 *params = zwp_linux_dmabuf_v1_create_params(c->dmabuf);
    if (!params)
        return -1;
    int status = -1;
    if (zwp_linux_buffer_params_v1_add_listener(params, &params_listener, slot) < 0)
        goto done;
    unsigned index = (unsigned)(slot - c->buffers);
    int fd = c->export_buffer(c->unmap_context, index, slot->pixels, EXPORT_BYTES);
    if (fd < 0)
        goto done;
    /* The exported subrange starts at the pixels, so the plane offset
     * is zero. Wayland takes its own reference when marshalling the fd. */
    zwp_linux_buffer_params_v1_add(params, fd, 0, 0, slot->stride, 0, 0);
    close(fd);
    c->import_pending = true;
    zwp_linux_buffer_params_v1_create(params, slot->width, slot->height, ABGR8888_FOURCC, 0);
    status = wait_for(c, DMABUF_IMPORT);
    if (status == 0 && c->closed)
        status = fail(ECANCELED);
    if (status == 0 && !slot->buffer)
        status = fail(ENOTSUP);
done:
    {
        int error = errno;
        c->import_pending = false;
        zwp_linux_buffer_params_v1_destroy(params);
        return status ? fail(error ? error : EIO) : 0;
    }
}
#endif

static int resize_buffer(struct client *c, struct frame_buffer *slot)
{
    if (slot->busy)
        return fail(EBUSY);
    const bool direct = c->unmap != NULL;
    int32_t width = (direct || c->viewport) ? RGBA_WIDTH : c->width;
    int32_t height = (direct || c->viewport) ? RGBA_HEIGHT : c->height;
    int64_t stride = (int64_t)width * 4;
    if (width <= 0 || height <= 0 || stride > INT32_MAX || height > INT32_MAX / stride)
        return fail(EOVERFLOW);
    if (slot->width == width && slot->height == height)
        return 0;
    if (direct && slot->mapping)
        return fail(EBUSY);
    const bool dmabuf = c->export_buffer != NULL;
    int32_t bytes = dmabuf ? DIRECT_ALIGN + EXPORT_BYTES :
                   (direct ? DIRECT_BYTES : (int32_t)(stride * height));
    int32_t offset = dmabuf ? DIRECT_ALIGN : (direct ? WINDOW_DIRECT_GUARD : 0);
    destroy_buffer(slot);
    int fd = memfd_create("orbital-dawn-wl-shm", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    if (fd < 0)
        return -1;
    const int seals = F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL;
    int status = -1;
    struct wl_shm_pool *pool = NULL;
    if (ftruncate(fd, bytes) < 0 || fcntl(fd, F_ADD_SEALS, seals) < 0)
        goto done;
    void *pixels = mmap(NULL, (size_t)bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        goto done;
    slot->mapping = pixels;
    slot->pixels = (uint32_t *)((uint8_t *)pixels + offset);
    slot->bytes = bytes;
    slot->stride = (int32_t)stride;
    slot->width = width;
    slot->height = height;
    slot->owner = c;
    if (direct && (uintptr_t)pixels % DIRECT_ALIGN != 0) {
        errno = EINVAL;
        goto done;
    }
#ifdef TIDE_DMABUF
    if (dmabuf) {
        if (import_buffer(c, slot) < 0)
            goto done;
    } else
#endif
    {
        pool = wl_shm_create_pool(c->shm, fd, bytes);
        if (!pool)
            goto done;
        uint32_t format = direct ? WL_SHM_FORMAT_ABGR8888 : WL_SHM_FORMAT_XRGB8888;
        slot->buffer = wl_shm_pool_create_buffer(pool, offset, slot->width, slot->height,
                                                  slot->stride, format);
    }
    if (!slot->buffer || wl_buffer_add_listener(slot->buffer, &buffer_listener, slot) < 0)
        goto done;
    if (dmabuf)
        printf("wayland_dmabuf format=AB24 modifier=0 width=%d height=%d stride=%d"
               " mapping_bytes=%d pixel_offset=%d\n",
               slot->width, slot->height, slot->stride, slot->bytes, offset);
    else
        printf("wayland_shm width=%d height=%d stride=%d bytes=%d seals=0x%x\n",
               slot->width, slot->height, slot->stride, slot->bytes, seals);
    status = 0;
done:
    {
        int error = errno;
        if (pool)
            wl_shm_pool_destroy(pool);
        close(fd);
        if (status)
            destroy_buffer(slot);
        return status ? fail(error ? error : EIO) : 0;
    }
}

static int wait_for_sync(struct client *c)
{
    c->sync = wl_display_sync(c->display);
    if (!c->sync || wl_callback_add_listener(c->sync, &sync_listener, c) < 0)
        return -1;
    return wait_for(c, DISCOVERY);
}

static int connect_window(struct client *c, const char *title, const char *app_id)
{
    c->display = wl_display_connect(NULL);
    if (!c->display)
        return -1;
    c->registry = wl_display_get_registry(c->display);
    if (!c->registry || wl_registry_add_listener(c->registry, &registry_listener, c) < 0)
        return -1;
    if (wait_for_sync(c) < 0)
        return -1;
    if (!c->compositor || (!c->export_buffer && !c->shm) || !c->wm) {
        fprintf(stderr, "Missing required Wayland globals compositor=%u shm=%u xdg_shell=%u\n",
                c->compositor != NULL, c->shm != NULL, c->wm != NULL);
        return fail(ENOTSUP);
    }
#ifdef TIDE_DMABUF
    if (c->export_buffer) {
        if (!c->dmabuf)
            return fail(ENOTSUP);
        /* The first sync precedes the registry binds. This one fences the
         * modifier events from the version 3 dmabuf object. */
        if (wait_for_sync(c) < 0)
            return -1;
        if (!c->dmabuf_linear)
            return fail(ENOTSUP);
    }
#endif
    c->surface = wl_compositor_create_surface(c->compositor);
    if (!c->surface)
        return -1;
    c->shell_surface = xdg_wm_base_get_xdg_surface(c->wm, c->surface);
    if (!c->shell_surface || xdg_surface_add_listener(c->shell_surface, &surface_listener, c) < 0)
        return -1;
    c->toplevel = xdg_surface_get_toplevel(c->shell_surface);
    if (!c->toplevel || xdg_toplevel_add_listener(c->toplevel, &toplevel_listener, c) < 0)
        return -1;
    xdg_toplevel_set_title(c->toplevel, title);
    xdg_toplevel_set_app_id(c->toplevel, app_id);
    if (c->desktop) {
        xdg_toplevel_set_min_size(c->toplevel, RGBA_WIDTH, RGBA_HEIGHT + TITLEBAR_HEIGHT);
        xdg_toplevel_set_max_size(c->toplevel, RGBA_WIDTH, RGBA_HEIGHT + TITLEBAR_HEIGHT);
        if (titlebar_open(&c->titlebar, c->compositor, c->shm, c->surface, c->toplevel, &c->closed) < 0)
            return -1;
    }
    if (c->input.fullscreen)
        xdg_toplevel_set_fullscreen(c->toplevel, NULL);
    wl_surface_commit(c->surface);
    if (wait_for(c, FIRST_CONFIGURE) < 0 || update_layout(c) < 0)
        return -1;
    if (c->unmap && !c->export_buffer && !c->abgr)
        return fail(ENOTSUP);
    printf("wayland_xdg_shell=configured width=%d height=%d\n", c->width, c->height);
    for (unsigned i = 0; i < BUFFERS; ++i) {
        if (resize_buffer(c, &c->buffers[i]) < 0)
            return -1;
    }
    return 0;
}

static inline uint32_t xrgb(const uint8_t *p)
{
    return UINT32_C(0xff000000) | ((uint32_t)p[0] << 16) | ((uint32_t)p[1] << 8) | p[2];
}

static void paint_native(uint32_t *restrict out, const uint8_t *restrict rgba, size_t stride)
{
    for (unsigned y = 0; y < RGBA_HEIGHT; ++y) {
        const uint8_t *p = rgba;
        for (unsigned x = 0; x < RGBA_WIDTH; ++x, p += 4)
            *out++ = xrgb(p);
        if (y + 1 < RGBA_HEIGHT)
            rgba += stride;
    }
}

static void paint(struct frame_buffer *slot, const uint8_t *rgba, size_t stride)
{
    const uint32_t width = (uint32_t)slot->width, height = (uint32_t)slot->height;
    if (width == RGBA_WIDTH && height == RGBA_HEIGHT) {
        paint_native(slot->pixels, rgba, stride);
        return;
    }
    uint32_t draw_width = width, draw_height = height;
    if ((uint64_t)width * RGBA_HEIGHT < (uint64_t)height * RGBA_WIDTH)
        draw_height = (uint32_t)((uint64_t)width * RGBA_HEIGHT / RGBA_WIDTH);
    else
        draw_width = (uint32_t)((uint64_t)height * RGBA_WIDTH / RGBA_HEIGHT);
    if (!draw_width) draw_width = 1;
    if (!draw_height) draw_height = 1;
    const uint32_t left = (width - draw_width) / 2, top = (height - draw_height) / 2;
    if (draw_width != width || draw_height != height)
        memset(slot->pixels, 0, (size_t)slot->bytes);
    const uint64_t step_x = ((uint64_t)RGBA_WIDTH << 32) / draw_width;
    const uint64_t step_y = ((uint64_t)RGBA_HEIGHT << 32) / draw_height;
    uint64_t sample_y = step_y / 2;
    for (uint32_t y = 0; y < draw_height; ++y, sample_y += step_y) {
        size_t source_y = (size_t)(sample_y >> 32);
        const uint8_t *row = rgba + source_y * stride;
        uint32_t *out = slot->pixels + (size_t)(top + y) * width + left;
        uint64_t sample_x = step_x / 2;
        for (uint32_t x = 0; x < draw_width; ++x, sample_x += step_x) {
            const uint8_t *p = row + 4 * (sample_x >> 32);
            out[x] = xrgb(p);
        }
    }
}

static bool commit_buffer(struct client *c, unsigned index, uint32_t frame)
{
    struct frame_buffer *slot = &c->buffers[index];
    c->frame = wl_surface_frame(c->surface);
    if (!c->frame || wl_callback_add_listener(c->frame, &frame_listener, c) < 0) {
        report_error(c, "Register Wayland frame callback");
        return false;
    }
    wl_surface_attach(c->surface, slot->buffer, 0, 0);
    const int margin = c->desktop ? TITLEBAR_HEIGHT : 0;
    xdg_surface_set_window_geometry(c->shell_surface, 0, -margin, c->width, c->height + margin);
    if (wl_surface_get_version(c->surface) >= WL_SURFACE_DAMAGE_BUFFER_SINCE_VERSION)
        wl_surface_damage_buffer(c->surface, 0, 0, slot->width, slot->height);
    else
        wl_surface_damage(c->surface, 0, 0, c->width, c->height);
    wl_surface_commit(c->surface);
    c->input.width = c->width;
    c->input.height = c->height;
    slot->busy = true;
    if (++c->busy > c->busy_peak)
        c->busy_peak = c->busy;
    c->next = (index + 1) % BUFFERS;
    if (++c->committed == 1)
        printf("wayland_first_frame=%" PRIu32 "\n", frame);
    if (wl_display_flush(c->display) < 0 && errno != EAGAIN) {
        report_error(c, "Flush Wayland surface commit");
        return false;
    }
    return true;
}

bool window_present(const uint8_t *rgba, unsigned width, unsigned height, size_t stride, uint32_t frame)
{
    struct client *c = &session;
    if (c->unmap)
        return reject_draw(EINVAL);
    if (c->closed || interrupted)
        return false;
    if (!rgba || width != RGBA_WIDTH || height != RGBA_HEIGHT || stride < STRIDE ||
        height - 1 > (SIZE_MAX - STRIDE) / stride) {
        fputs("Invalid RGBA8 frame geometry\n", stderr);
        return false;
    }
    if (wait_for(c, NEXT_BUFFER) < 0) {
        if (!window_close_requested())
            report_error(c, "Wait for Wayland frame or buffer release");
        return false;
    }
    if (c->closed)
        return false;
    unsigned index = c->next;
    if (c->buffers[index].busy)
        index = (index + 1) % BUFFERS;
    struct frame_buffer *slot = &c->buffers[index];
    if (update_layout(c) < 0 || resize_buffer(c, slot) < 0) {
        report_error(c, "Resize Wayland shared buffer");
        return false;
    }
    paint(slot, rgba, stride);
    return commit_buffer(c, index, frame);
}

/* Process any close or configure that arrived during a direct draw before
 * committing that lease. There is no extra per-frame Wayland round trip. */
static int drain_direct(struct client *c)
{
    int64_t start = now_ms();
    if (start < 0)
        return -1;
    while (!c->direct_error && !c->closed) {
        int rc = pump(c, 0, NULL);
        if (rc <= 0)
            return rc;
        int64_t now = now_ms();
        if (now < 0)
            return -1;
        if (now >= start + EVENT_TIMEOUT_MS)
            return fail(ETIMEDOUT);
    }
    return fail(c->direct_error ? c->direct_error : ECANCELED);
}

bool window_acquire_direct(struct window_draw_buffer *draw)
{
    struct client *c = &session;
    if (!draw || !c->unmap || !c->display)
        return reject_draw(EINVAL);
    if (c->active_lease)
        return reject_draw(EBUSY);
    if (drain_direct(c) < 0 || wait_for(c, NEXT_BUFFER) < 0 || update_layout(c) < 0)
        return false;
    if (c->closed)
        return reject_draw(ECANCELED);
    unsigned index = c->next;
    if (c->buffers[index].busy)
        index = (index + 1) % BUFFERS;
    struct frame_buffer *slot = &c->buffers[index];
    if (slot->busy || !slot->buffer)
        return reject_draw(EBUSY);
    if (c->draw_sequence == UINT64_MAX)
        return reject_draw(EOVERFLOW);
    c->draw_slot = index;
    c->active_lease = ++c->draw_sequence;
    *draw = (struct window_draw_buffer){
        .base = slot->mapping, .bytes = (size_t)slot->bytes,
        .pixel_offset = (size_t)((uint8_t *)slot->pixels - (uint8_t *)slot->mapping),
        .slot = index, .lease = c->active_lease,
        .width = RGBA_WIDTH, .height = RGBA_HEIGHT, .stride = STRIDE,
    };
    return true;
}

bool window_present_direct(const struct window_draw_buffer *draw, uint32_t frame)
{
    struct client *c = &session;
    if (!draw || !c->unmap || !c->display || !c->active_lease ||
        draw->lease != c->active_lease || draw->slot != c->draw_slot ||
        draw->base != c->buffers[c->draw_slot].mapping)
        return reject_draw(EINVAL);
    c->active_lease = 0;
    if (drain_direct(c) < 0 || update_layout(c) < 0 || !commit_buffer(c, c->draw_slot, frame)) {
        if (!window_close_requested())
            c->direct_error = errno ? errno : EIO;
        return false;
    }
    return true;
}

/* A producer can pause between chunks. Keep answering the compositor while
 * reading exactly one frame, including when the final writer closes the pipe. */
static bool read_rgba_frame(struct client *c, uint8_t *rgba, size_t bytes, uint32_t frame)
{
    size_t used = 0;
    while (used < bytes) {
        bool available;
        int64_t now = now_ms();
        if (now < 0 || pump(c, now + EVENT_TIMEOUT_MS, &available) < 0) {
            report_error(c, "Wait for RGBA input");
            return false;
        }
        if (c->closed || interrupted)
            return false;
        if (!available)
            continue;
        ssize_t n = read(STDIN_FILENO, rgba + used, bytes - used);
        if (n < 0) {
            if (errno == EINTR || errno == EAGAIN)
                continue;
            report_error(c, "Read RGBA input");
            return false;
        }
        if (n == 0) {
            fprintf(stderr, "Premature RGBA EOF at frame %" PRIu32 " received=%zu expected=%zu\n",
                    frame, used, bytes);
            return false;
        }
        used += (size_t)n;
    }
    return true;
}

int window_stream(uint32_t frames)
{
    struct client *c = &session;
    const size_t bytes = (size_t)STRIDE * RGBA_HEIGHT;
    uint8_t *rgba = malloc(bytes);
    if (!rgba) {
        report_error(c, "Allocate RGBA input frame");
        return 1;
    }
    printf("wayland_source=rgba-stdin frames=%" PRIu32 " bytes_per_frame=%zu\n", frames, bytes);
    for (uint32_t i = 0; i < frames; ++i) {
        if (!read_rgba_frame(c, rgba, bytes, i + 1) ||
            !window_present(rgba, RGBA_WIDTH, RGBA_HEIGHT, STRIDE, i)) {
            free(rgba);
            return 1;
        }
        if ((i + 1) % 60 == 0 || i + 1 == frames)
            printf("rgba_committed=%" PRIu32 "/%" PRIu32 "\n", i + 1, frames);
    }
    free(rgba);
    return 0;
}

static int hold(struct client *c, uint32_t milliseconds)
{
    int64_t start = now_ms();
    if (start < 0)
        return -1;
    int64_t end = start + milliseconds;
    while (!c->closed && !interrupted && milliseconds != 0) {
        int64_t now = now_ms();
        if (now < 0)
            return -1;
        if (now >= end)
            break;
        int64_t next = now + EVENT_TIMEOUT_MS;
        if (pump(c, end < next ? end : next, NULL) < 0)
            return -1;
        if (c->direct_error)
            return fail(c->direct_error);
    }
    return 0;
}

static void destroy_surface(struct client *c)
{
    if (c->desktop) titlebar_destroy(&c->titlebar);
    input_drop_seat(&c->input);
    if (c->toplevel) xdg_toplevel_destroy(c->toplevel);
    if (c->shell_surface) xdg_surface_destroy(c->shell_surface);
    if (c->viewport) wp_viewport_destroy(c->viewport);
    if (c->surface) wl_surface_destroy(c->surface);
    c->toplevel = NULL;
    c->shell_surface = NULL;
    c->viewport = NULL;
    c->surface = NULL;
}

static bool close_window(void)
{
    struct client *c = &session;
    if (!c->display)
        return true;
    bool ok = true;
    c->active_lease = 0;
    if (c->frame) wl_callback_destroy(c->frame);
    if (c->sync) wl_callback_destroy(c->sync);
    for (unsigned i = 0; i < BUFFERS; ++i)
        if (!destroy_buffer(&c->buffers[i]))
            ok = false;
    destroy_surface(c);
    if (c->viewporter) wp_viewporter_destroy(c->viewporter);
    if (c->wm) xdg_wm_base_destroy(c->wm);
    if (c->shm) wl_shm_destroy(c->shm);
#ifdef TIDE_DMABUF
    if (c->dmabuf) zwp_linux_dmabuf_v1_destroy(c->dmabuf);
#endif
    if (c->compositor) wl_compositor_destroy(c->compositor);
    if (c->registry) wl_registry_destroy(c->registry);
    wl_display_flush(c->display);
    wl_display_disconnect(c->display);
    c->display = NULL;
    int64_t end = now_ms();
    printf("wayland_commits=%" PRIu32 " frame_callbacks=%" PRIu32 " buffer_releases=%" PRIu32
           " peak_busy=%u elapsed_ms=%" PRId64 "\n", c->committed, c->callbacks, c->releases,
           c->busy_peak, end >= c->start_ms ? end - c->start_ms : 0);
    if (!ok && c->unmap)
        fputs("Could not retire a direct Wayland mapping\n", stderr);
    return ok || !c->unmap;
}

static void disconnect_window(void)
{
    (void)close_window();
}

static int open_window(const char *title, const char *app_id, window_unmap_fn unmap,
                       void *context, window_export_fn export_buffer)
{
    if (session.started) {
        errno = EBUSY;
        return 1;
    }
    session.started = true;
    session.unmap = unmap;
    session.export_buffer = export_buffer;
    session.unmap_context = context;
    setvbuf(stdout, NULL, _IONBF, 0);
    struct sigaction action = {.sa_handler = stop};
    sigemptyset(&action.sa_mask);
    /* Direct callers explicitly finish while their cleanup context is alive. */
    if (sigaction(SIGINT, &action, NULL) || sigaction(SIGTERM, &action, NULL) ||
        sigaction(SIGHUP, &action, NULL) || (!unmap && atexit(disconnect_window))) {
        fputs("Could not install Wayland cleanup\n", stderr);
        return 2;
    }
    session.start_ms = now_ms();
    if (session.start_ms < 0 || connect_window(&session, title, app_id) < 0) {
        const int error = errno;
        report_error(&session, export_buffer ? "Open xdg-shell window with linear ABGR8888 dma-bufs"
                                            : "Open xdg-shell window with sealable wl_shm buffers");
        if (unmap || session.desktop || session.input.handler)
            close_window();
        errno = error;
        return interrupted ? 128 + interrupted : 1;
    }
    return 0;
}

bool window_enable_desktop(void)
{
    if (session.started || session.input.handler)
        return reject_draw(EBUSY);
    session.desktop = true;
    return true;
}

bool window_close_requested(void)
{
    return (session.desktop || session.input.handler) && session.closed && !session.direct_error && !interrupted &&
           session.display && wl_display_get_error(session.display) == 0;
}

bool window_enable_input(window_input_fn handler, void *context, bool fullscreen)
{
    if (!handler)
        return reject_draw(EINVAL);
    if (session.started || session.desktop || session.input.handler)
        return reject_draw(EBUSY);
    session.input = (struct input_state){
        .handler = handler, .context = context, .fullscreen = fullscreen,
    };
    return true;
}

int window_wait_input(unsigned timeout_ms)
{
    struct client *c = &session;
    if (!c->input.handler || !c->display)
        return fail(EINVAL);
    if (c->active_lease)
        return fail(EBUSY);
    int64_t start = timeout_ms ? now_ms() : 0;
    if (start < 0)
        return -1;
    int64_t deadline = start + timeout_ms;
    for (;;) {
        if (c->direct_error || c->closed)
            return fail(c->direct_error ? c->direct_error : ECANCELED);
        int result = pump(c, deadline, NULL);
        if (c->direct_error || c->closed)
            return fail(c->direct_error ? c->direct_error : ECANCELED);
        if (result <= 0 || result == PUMP_DISPATCHED)
            return result;
        if (!timeout_ms)
            return 0;
    }
}

int window_open(const char *title, const char *app_id)
{
    return open_window(title, app_id, NULL, NULL, NULL);
}

static int open_direct(const char *title, const char *app_id, window_unmap_fn unmap,
                       void *context, window_export_fn export_buffer)
{
    const uint32_t little_endian = 1;
    if (*(const unsigned char *)&little_endian != 1) {
        errno = ENOTSUP;
        return 1;
    }
    if (!unmap) {
        errno = EINVAL;
        return 1;
    }
    return open_window(title, app_id, unmap, context, export_buffer);
}

int window_open_direct(const char *title, const char *app_id, window_unmap_fn unmap, void *context)
{
    return open_direct(title, app_id, unmap, context, NULL);
}

int window_open_dmabuf(const char *title, const char *app_id, window_unmap_fn unmap, void *context,
                       window_export_fn export_buffer)
{
#ifdef TIDE_DMABUF
    if (!export_buffer) {
        errno = EINVAL;
        return 1;
    }
    return open_direct(title, app_id, unmap, context, export_buffer);
#else
    (void)title;
    (void)app_id;
    (void)unmap;
    (void)context;
    (void)export_buffer;
    errno = ENOTSUP;
    return 1;
#endif
}

int window_finish(int status, uint32_t hold_ms)
{
    if (status == 0 && session.unmap && (session.direct_error || session.active_lease)) {
        errno = session.direct_error ? session.direct_error : EBUSY;
        report_error(&session, "Finish direct Wayland presentation");
        status = 1;
    }
    if (status == 0 && !window_close_requested() &&
        (wait_for(&session, LAST_FRAME) < 0 || hold(&session, hold_ms) < 0) &&
        !window_close_requested()) {
        if (!interrupted)
            report_error(&session, "Finish Wayland presentation");
        status = 1;
    }
    // The final callback grants another frame, but the compositor can
    // keep its current buffer until the surface is destroyed.
    // Retire every successful direct lease before unregistering its pages.
    if (status == 0 && session.unmap && session.busy) {
        destroy_surface(&session);
        if (wait_for(&session, RELEASED) < 0) {
            report_error(&session, "Release last Wayland buffer");
            status = 1;
        }
    }
    if (!close_window() && status == 0)
        status = 1;
    return interrupted ? 128 + interrupted : status;
}
