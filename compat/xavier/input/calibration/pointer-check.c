// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include <errno.h>
#include <inttypes.h>
#include <linux/input-event-codes.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

enum { COUNT = 3, DEFAULT_W = 1920, DEFAULT_H = 1080, MAX_SIDE = 4096, RADIUS = 24 };
enum {
    INK = 0x0c2025, GRID = 0x153339, BORDER = 0x3a7374,
    GUIDE = 0x5c9c98, CENTER = 0x9ed8c8, HOVER = 0x9ef2dc, DOWN = 0xf2bc72
};

struct client;

struct marker {
    int x, y;
    bool visible, pressed;
};

struct slot {
    struct client *client;
    struct wl_buffer *buffer;
    uint32_t *pixels;
    int width, height;
    size_t bytes;
    struct marker painted;
    bool initialized, busy;
};

struct client {
    struct wl_display *display;
    struct wl_registry *registry;
    struct wl_compositor *compositor;
    struct wl_shm *shm;
    struct wl_seat *seat;
    struct wl_pointer *pointer;
    struct wl_keyboard *keyboard;
    struct xdg_wm_base *wm;
    struct wl_surface *surface;
    struct xdg_surface *shell;
    struct xdg_toplevel *toplevel;
    struct wl_callback *frame;
    struct slot slots[COUNT];
    struct marker presented;
    uint32_t seat_name, buttons;
    wl_fixed_t x, y;
    int width, height, pending_w, pending_h, last_w, last_h;
    unsigned next, inflight, peak;
    uint64_t configs, frames, released, enters, leaves, motion, press, up, axes, keys;
    bool selected_fullscreen, xrgb, inside, dirty, ready, failed;
    const char *reason;
};

static volatile sig_atomic_t stopping;

static void stop(int signal_number)
{
    stopping = signal_number;
}

static int clamp(int value, int end)
{
    return value < 0 ? 0 : value > end ? end : value;
}

static uint32_t backdrop(int x, int y, int w, int h)
{
    int edge_x = x < w / 2 ? x : w - 1 - x;
    int edge_y = y < h / 2 ? y : h - 1 - y;
    int dx = abs(x - w / 2), dy = abs(y - h / 2);
    int grid_x = w / 8 + 1, grid_y = h / 8 + 1;

    if (!edge_x || !edge_y)
        return BORDER;
    if (((edge_x == 10 || edge_x == 11) && edge_y >= 10 && edge_y <= 36)
        || ((edge_y == 10 || edge_y == 11) && edge_x >= 10 && edge_x <= 36)
        || (edge_x <= 26 && dy <= 1) || (edge_y <= 26 && dx <= 1))
        return GUIDE;
    if ((dx <= 1 && dy <= 30) || (dy <= 1 && dx <= 30))
        return CENTER;
    if (edge_x == 10 || edge_y == 10 || dx % grid_x == 0 || dy % grid_y == 0)
        return GRID;
    return INK;
}

/* Replace only the old marker on a reused slot. A fresh slot starts with
 * the whole pattern. The caller exclusively owns the mapping while painting. */
static void paint(struct slot *b, struct marker now)
{
    const int w = b->width, h = b->height;
    const struct marker old = b->painted;
    if (!b->initialized || old.visible) {
        const int x0 = b->initialized ? clamp(old.x - RADIUS, w) : 0;
        const int y0 = b->initialized ? clamp(old.y - RADIUS, h) : 0;
        const int x1 = b->initialized ? clamp(old.x + RADIUS + 1, w) : w;
        const int y1 = b->initialized ? clamp(old.y + RADIUS + 1, h) : h;
        for (int y = y0; y < y1; ++y)
            for (int x = x0; x < x1; ++x)
                b->pixels[(size_t)y * (size_t)w + (size_t)x] = backdrop(x, y, w, h);
        b->initialized = true;
    }
    if (now.visible) {
        const uint32_t color = now.pressed ? DOWN : HOVER;
        for (int y = clamp(now.y - RADIUS, h); y < clamp(now.y + RADIUS + 1, h); ++y) {
            for (int x = clamp(now.x - RADIUS, w); x < clamp(now.x + RADIUS + 1, w); ++x) {
                int dx = x - now.x, dy = y - now.y, r2 = dx * dx + dy * dy;
                if ((r2 >= 15 * 15 && r2 <= 17 * 17) || r2 <= 2 * 2
                    || (!dx && abs(dy) >= 19) || (!dy && abs(dx) >= 19))
                    b->pixels[(size_t)y * (size_t)w + (size_t)x] = color;
            }
        }
    }
    b->painted = now;
}

static int self_test(void)
{
    const uint32_t guard = 0xdeadbeef;
    uint32_t pixels[2 + 80 * 72] = {guard};
    pixels[1 + 80 * 72] = guard;
    struct slot slot = {.pixels = pixels + 1, .width = 80, .height = 72};
    paint(&slot, (struct marker){.x = 0, .y = 0, .visible = true});
    bool ok = slot.pixels[0] == HOVER && slot.pixels[36 * 80 + 40] == CENTER;
    paint(&slot, (struct marker){.x = 79, .y = 71, .visible = true, .pressed = true});
    ok = ok && slot.pixels[0] == BORDER && slot.pixels[71 * 80 + 79] == DOWN;
    paint(&slot, (struct marker){0});
    ok = ok && slot.pixels[71 * 80 + 79] == BORDER
        && pixels[0] == guard && pixels[1 + 80 * 72] == guard;
    printf("SELF_TEST pixels=%s\n", ok ? "pass" : "fail");
    return ok ? 0 : 1;
}

static void fail(struct client *c, const char *what)
{
    perror(what);
    c->failed = true;
    c->reason = "error";
}

static void drop_slot(struct slot *b)
{
    if (b->buffer)
        wl_buffer_destroy(b->buffer);
    if (b->pixels)
        munmap(b->pixels, b->bytes);
    *b = (struct slot){0};
}

static void released(void *data, struct wl_buffer *buffer)
{
    (void)buffer;
    struct slot *b = data;
    b->busy = false;
    --b->client->inflight;
    ++b->client->released;
}

static const struct wl_buffer_listener buffer_events = {.release = released};

/* Resize only released slots. In-use slots of old dimensions remain pinned
 * until their release event, so resizing cannot overwrite an old attachment. */
static bool allocate(struct client *c, struct slot *b)
{
    int w = c->width, h = c->height, stride = w * 4;
    size_t bytes = (size_t)stride * (size_t)h;
    if (b->buffer && b->width == w && b->height == h)
        return true;
    drop_slot(b);
    int fd = memfd_create("keruba-pointer", MFD_CLOEXEC);
    if (fd < 0)
        return false;
    if (ftruncate(fd, (off_t)bytes) < 0) {
        int error = errno;
        close(fd);
        errno = error;
        return false;
    }
    void *pixels = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED) {
        int error = errno;
        close(fd);
        errno = error;
        return false;
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(c->shm, fd, (int32_t)bytes);
    close(fd);
    struct wl_buffer *buffer = NULL;
    if (pool) {
        buffer = wl_shm_pool_create_buffer(pool, 0, w, h, stride, WL_SHM_FORMAT_XRGB8888);
        wl_shm_pool_destroy(pool);
    }
    *b = (struct slot){.client = c, .buffer = buffer, .pixels = pixels,
                       .width = w, .height = h, .bytes = bytes};
    if (buffer && wl_buffer_add_listener(buffer, &buffer_events, b) == 0)
        return true;
    drop_slot(b);
    errno = ENOMEM;
    return false;
}

static void frame_done(void *data, struct wl_callback *callback, uint32_t time)
{
    (void)time;
    struct client *c = data;
    wl_callback_destroy(callback);
    c->frame = NULL;
    if (!c->ready) {
        printf("READY width=%d height=%d\n", c->last_w, c->last_h);
        c->ready = true;
    }
}

static const struct wl_callback_listener frame_events = {.done = frame_done};

static void damage_marker(struct client *c, struct marker point)
{
    if (point.visible)
        wl_surface_damage(c->surface, point.x - RADIUS, point.y - RADIUS, 2 * RADIUS + 1, 2 * RADIUS + 1);
}

static bool redraw(struct client *c)
{
    if (!c->dirty || !c->configs || c->frame)
        return true;

    unsigned i = 0;
    while (i < COUNT && c->slots[(c->next + i) % COUNT].busy)
        ++i;
    if (i == COUNT)
        return true;
    unsigned index = (c->next + i) % COUNT;
    struct slot *b = &c->slots[index];
    if (!allocate(c, b))
        return false;
    const struct marker now = {
        .x = clamp(wl_fixed_to_int(c->x), c->width - 1),
        .y = clamp(wl_fixed_to_int(c->y), c->height - 1),
        .visible = c->inside, .pressed = c->buttons != 0,
    };
    paint(b, now);
    c->frame = wl_surface_frame(c->surface);
    if (!c->frame || wl_callback_add_listener(c->frame, &frame_events, c) < 0) {
        errno = ENOMEM;
        return false;
    }
    xdg_surface_set_window_geometry(c->shell, 0, 0, c->width, c->height);
    wl_surface_attach(c->surface, b->buffer, 0, 0);
    if (c->last_w != c->width || c->last_h != c->height || (!c->presented.visible && !now.visible))
        wl_surface_damage(c->surface, 0, 0, c->width, c->height);
    else {
        damage_marker(c, c->presented);
        damage_marker(c, now);
    }
    wl_surface_commit(c->surface);
    b->busy = true;
    ++c->inflight;
    if (c->inflight > c->peak)
        c->peak = c->inflight;
    ++c->frames;
    c->next = (index + 1) % COUNT;
    c->presented = now;
    c->last_w = c->width;
    c->last_h = c->height;
    c->dirty = false;
    return true;
}

static void surface_configure(void *data, struct xdg_surface *surface, uint32_t serial)
{
    struct client *c = data;
    xdg_surface_ack_configure(surface, serial);
    int w = c->pending_w ? c->pending_w : c->width;
    int h = c->pending_h ? c->pending_h : c->height;
    if (w < 1 || h < 1 || w > MAX_SIDE || h > MAX_SIDE) {
        errno = EOVERFLOW;
        fail(c, "invalid configured size");
        return;
    }
    if ((w != c->width || h != c->height) && c->frame) {
        wl_callback_destroy(c->frame);
        c->frame = NULL;
    }
    c->width = w;
    c->height = h;
    c->dirty = true;
    ++c->configs;
    printf("CONFIGURE width=%d height=%d fullscreen=%u\n", w, h, (unsigned)c->selected_fullscreen);
}

static const struct xdg_surface_listener surface_events = {.configure = surface_configure};

static void top_configure(void *data, struct xdg_toplevel *toplevel, int32_t w, int32_t h,
                          struct wl_array *states)
{
    (void)toplevel;
    struct client *c = data;
    c->pending_w = w;
    c->pending_h = h;
    c->selected_fullscreen = false;
    uint32_t *state;
    wl_array_for_each(state, states)
        if (*state == XDG_TOPLEVEL_STATE_FULLSCREEN)
            c->selected_fullscreen = true;
}

static void top_close(void *data, struct xdg_toplevel *toplevel)
{
    (void)toplevel;
    ((struct client *)data)->reason = "compositor-close";
}

static const struct xdg_toplevel_listener top_events = {.configure = top_configure, .close = top_close};

static void wm_ping(void *data, struct xdg_wm_base *wm, uint32_t serial)
{
    (void)data;
    xdg_wm_base_pong(wm, serial);
}

static const struct xdg_wm_base_listener wm_events = {.ping = wm_ping};

static void position(const struct client *c)
{
    printf(" x=%.3f y=%.3f x256=%" PRId32 " y256=%" PRId32 "\n",
           wl_fixed_to_double(c->x), wl_fixed_to_double(c->y), c->x, c->y);
}

static void pointer_enter(void *data, struct wl_pointer *pointer, uint32_t serial,
                          struct wl_surface *surface, wl_fixed_t x, wl_fixed_t y)
{
    (void)pointer; (void)serial;
    struct client *c = data;
    if (surface != c->surface)
        return;
    c->x = x;
    c->y = y;
    c->inside = true;
    c->dirty = true;
    ++c->enters;
    printf("POINTER_ENTER");
    position(c);
}

static void pointer_leave(void *data, struct wl_pointer *pointer, uint32_t serial, struct wl_surface *surface)
{
    (void)pointer; (void)serial;
    (void)surface;
    struct client *c = data;
    c->inside = false;
    c->buttons = 0;
    c->dirty = true;
    ++c->leaves;
    printf("POINTER_LEAVE");
    position(c);
}

static void pointer_motion(void *data, struct wl_pointer *pointer, uint32_t time, wl_fixed_t x, wl_fixed_t y)
{
    (void)pointer; (void)time;
    struct client *c = data;
    c->dirty |= x != c->x || y != c->y;
    c->x = x;
    c->y = y;
    ++c->motion;
    printf("POINTER_MOTION pressed=%u", (unsigned)(c->buttons != 0));
    position(c);
}

static void pointer_button(void *data, struct wl_pointer *pointer, uint32_t serial, uint32_t time,
                           uint32_t button, uint32_t state)
{
    (void)pointer; (void)serial;
    (void)time;
    struct client *c = data;
    bool down = state == WL_POINTER_BUTTON_STATE_PRESSED;
    if (button >= BTN_MOUSE && button < BTN_MOUSE + 32u) {
        uint32_t mask = UINT32_C(1) << (button - BTN_MOUSE);
        c->buttons = down ? c->buttons | mask : c->buttons & ~mask;
    }
    if (down)
        ++c->press;
    else
        ++c->up;
    c->dirty = true;
    printf("POINTER_BUTTON button=%" PRIu32 " state=%s", button, down ? "pressed" : "released");
    position(c);
}

static void pointer_axis(void *data, struct wl_pointer *pointer, uint32_t time, uint32_t axis, wl_fixed_t value)
{
    (void)pointer; (void)time;
    struct client *c = data;
    ++c->axes;
    printf("POINTER_AXIS axis=%" PRIu32 " value=%.3f value256=%" PRId32,
           axis, wl_fixed_to_double(value), value);
    position(c);
}

static void pointer_frame(void *data, struct wl_pointer *pointer)
{
    (void)data;
    (void)pointer;
}

static void pointer_source(void *data, struct wl_pointer *pointer, uint32_t source)
{
    (void)data;
    (void)pointer;
    printf("POINTER_AXIS_SOURCE source=%" PRIu32 "\n", source);
}

static void pointer_stop(void *data, struct wl_pointer *pointer, uint32_t time, uint32_t axis)
{
    (void)data;
    (void)pointer; (void)time;
    printf("POINTER_AXIS_STOP axis=%" PRIu32 "\n", axis);
}

static void pointer_steps(void *data, struct wl_pointer *pointer, uint32_t axis, int32_t steps)
{
    (void)data;
    (void)pointer;
    printf("POINTER_AXIS_DISCRETE axis=%" PRIu32 " steps=%" PRId32 "\n", axis, steps);
}

/* Bind wl_seat at v5 so this listener needs only the Wayland 1.18 events. */
static const struct wl_pointer_listener pointer_events = {
    .enter = pointer_enter, .leave = pointer_leave, .motion = pointer_motion,
    .button = pointer_button, .axis = pointer_axis, .frame = pointer_frame,
    .axis_source = pointer_source, .axis_stop = pointer_stop, .axis_discrete = pointer_steps,
};

static void keymap(void *data, struct wl_keyboard *keyboard, uint32_t format, int32_t fd, uint32_t size)
{
    (void)data;
    (void)keyboard;
    (void)format;
    (void)size;
    close(fd);
}

static void keyboard_enter(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                           struct wl_surface *surface, struct wl_array *keys)
{
    (void)data;
    (void)keyboard; (void)serial;
    (void)surface;
    (void)keys;
}

static void keyboard_leave(void *data, struct wl_keyboard *keyboard, uint32_t serial, struct wl_surface *surface)
{
    (void)data;
    (void)keyboard; (void)serial;
    (void)surface;
}

static void key(void *data, struct wl_keyboard *keyboard, uint32_t serial, uint32_t time,
                uint32_t code, uint32_t state)
{
    (void)keyboard; (void)serial;
    (void)time;
    struct client *c = data;
    bool pressed = state == WL_KEYBOARD_KEY_STATE_PRESSED;
    if (pressed)
        ++c->keys;
    printf("KEY code=%" PRIu32 " state=%s\n", code, pressed ? "pressed" : "released");
    if (pressed && code == KEY_ESC)
        c->reason = "escape";
}

static void modifiers(void *data, struct wl_keyboard *keyboard, uint32_t serial,
                     uint32_t depressed, uint32_t latched, uint32_t locked, uint32_t group)
{
    (void)data;
    (void)keyboard; (void)serial;
    (void)depressed;
    (void)latched;
    (void)locked;
    (void)group;
}

static void repeat_info(void *data, struct wl_keyboard *keyboard, int32_t rate, int32_t delay)
{
    (void)data;
    (void)keyboard;
    (void)rate;
    (void)delay;
}

static const struct wl_keyboard_listener keyboard_events = {
    .keymap = keymap, .enter = keyboard_enter, .leave = keyboard_leave,
    .key = key, .modifiers = modifiers, .repeat_info = repeat_info,
};

static void capabilities(void *data, struct wl_seat *seat, uint32_t caps)
{
    struct client *c = data;
    if (!(caps & WL_SEAT_CAPABILITY_POINTER) && c->pointer) {
        wl_pointer_release(c->pointer);
        c->pointer = NULL;
        c->inside = false;
        c->buttons = 0;
        c->dirty = true;
    } else if ((caps & WL_SEAT_CAPABILITY_POINTER) && !c->pointer) {
        c->pointer = wl_seat_get_pointer(seat);
        if (!c->pointer || wl_pointer_add_listener(c->pointer, &pointer_events, c) < 0)
            fail(c, "pointer listener");
    }
    if (!(caps & WL_SEAT_CAPABILITY_KEYBOARD) && c->keyboard) {
        wl_keyboard_release(c->keyboard);
        c->keyboard = NULL;
    } else if ((caps & WL_SEAT_CAPABILITY_KEYBOARD) && !c->keyboard) {
        c->keyboard = wl_seat_get_keyboard(seat);
        if (!c->keyboard || wl_keyboard_add_listener(c->keyboard, &keyboard_events, c) < 0)
            fail(c, "keyboard listener");
    }
    printf("SEAT pointer=%u keyboard=%u\n", (unsigned)(c->pointer != NULL), (unsigned)(c->keyboard != NULL));
}

static void seat_name(void *data, struct wl_seat *seat, const char *name)
{
    (void)data;
    (void)seat;
    (void)name;
}

static const struct wl_seat_listener seat_events = {.capabilities = capabilities, .name = seat_name};

static void shm_format(void *data, struct wl_shm *shm, uint32_t format)
{
    (void)shm;
    if (format == WL_SHM_FORMAT_XRGB8888)
        ((struct client *)data)->xrgb = true;
}

static const struct wl_shm_listener shm_events = {.format = shm_format};

static void global(void *data, struct wl_registry *registry, uint32_t name, const char *interface, uint32_t version)
{
    struct client *c = data;
    if (!strcmp(interface, wl_compositor_interface.name) && !c->compositor) {
        c->compositor = wl_registry_bind(registry, name, &wl_compositor_interface, 1);
    } else if (!strcmp(interface, wl_shm_interface.name) && !c->shm) {
        c->shm = wl_registry_bind(registry, name, &wl_shm_interface, 1);
        if (!c->shm || wl_shm_add_listener(c->shm, &shm_events, c) < 0)
            fail(c, "shared memory listener");
    } else if (!strcmp(interface, xdg_wm_base_interface.name) && !c->wm) {
        c->wm = wl_registry_bind(registry, name, &xdg_wm_base_interface, 1);
        if (!c->wm || xdg_wm_base_add_listener(c->wm, &wm_events, c) < 0)
            fail(c, "xdg-shell listener");
    } else if (!strcmp(interface, wl_seat_interface.name) && version >= 5 && !c->seat) {
        c->seat_name = name;
        c->seat = wl_registry_bind(registry, name, &wl_seat_interface, 5);
        if (!c->seat || wl_seat_add_listener(c->seat, &seat_events, c) < 0)
            fail(c, "seat listener");
    }
}

static void global_remove(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)registry;
    struct client *c = data;
    if (c->seat && name == c->seat_name) {
        capabilities(c, c->seat, 0);
        wl_seat_release(c->seat);
        c->seat = NULL;
    }
}

static const struct wl_registry_listener registry_events = {.global = global, .global_remove = global_remove};

/* Pair every prepared read with read_events or cancel_read. POLLOUT is
 * needed when the compositor's socket temporarily cannot accept requests. */
static int pump(struct wl_display *display)
{
    if (wl_display_prepare_read(display) < 0)
        return wl_display_dispatch_pending(display);
    struct pollfd fd = {.fd = wl_display_get_fd(display), .events = POLLIN};
    if (wl_display_flush(display) < 0) {
        if (errno != EAGAIN) {
            int error = errno;
            wl_display_cancel_read(display);
            errno = error;
            return -1;
        }
        fd.events |= POLLOUT;
    }
    int result = stopping ? 0 : poll(&fd, 1, 500);
    if (result > 0 && (fd.revents & POLLIN)) {
        if (wl_display_read_events(display) < 0)
            return -1;
        return wl_display_dispatch_pending(display);
    }
    int error = errno;
    wl_display_cancel_read(display);
    if (result < 0 && error != EINTR) {
        errno = error;
        return -1;
    }
    if (result > 0 && fd.revents & (POLLERR | POLLHUP | POLLNVAL)) {
        errno = EPIPE;
        return -1;
    }
    return 0;
}

static bool start(struct client *c)
{
    c->display = wl_display_connect(NULL);
    if (!c->display)
        return false;
    c->registry = wl_display_get_registry(c->display);
    if (!c->registry || wl_registry_add_listener(c->registry, &registry_events, c) < 0
        || wl_display_roundtrip(c->display) < 0 || wl_display_roundtrip(c->display) < 0)
        return false;
    if (!c->compositor || !c->shm || !c->xrgb || !c->wm) {
        errno = ENOTSUP;
        return false;
    }
    c->surface = wl_compositor_create_surface(c->compositor);
    if (!c->surface)
        return false;
    c->shell = xdg_wm_base_get_xdg_surface(c->wm, c->surface);
    if (!c->shell || xdg_surface_add_listener(c->shell, &surface_events, c) < 0)
        return false;
    c->toplevel = xdg_surface_get_toplevel(c->shell);
    if (!c->toplevel || xdg_toplevel_add_listener(c->toplevel, &top_events, c) < 0)
        return false;
    xdg_toplevel_set_title(c->toplevel, "Pointer calibration");
    xdg_toplevel_set_app_id(c->toplevel, "org.keruba.PointerCheck");
    xdg_toplevel_set_fullscreen(c->toplevel, NULL);
    wl_surface_commit(c->surface);
    return true;
}

static void finish(struct client *c)
{
    if (c->frame)
        wl_callback_destroy(c->frame);
    if (c->toplevel)
        xdg_toplevel_destroy(c->toplevel);
    if (c->shell)
        xdg_surface_destroy(c->shell);
    if (c->surface)
        wl_surface_destroy(c->surface);
    /* Disconnecting discards these buffers permanently. The compositor's
     * mapping remains distinct from our client mapping until it drops it. */
    for (unsigned i = 0; i < COUNT; ++i)
        drop_slot(&c->slots[i]);
    if (c->pointer)
        wl_pointer_release(c->pointer);
    if (c->keyboard)
        wl_keyboard_release(c->keyboard);
    if (c->seat)
        wl_seat_release(c->seat);
    if (c->wm)
        xdg_wm_base_destroy(c->wm);
    if (c->shm)
        wl_shm_destroy(c->shm);
    if (c->compositor)
        wl_compositor_destroy(c->compositor);
    if (c->registry)
        wl_registry_destroy(c->registry);
    if (c->display) {
        wl_display_flush(c->display);
        wl_display_disconnect(c->display);
    }
}

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IOLBF, 0);
    if (argc == 2 && !strcmp(argv[1], "--self-test"))
        return self_test();
    if (argc == 2 && !strcmp(argv[1], "--help")) {
        puts("usage: pointer-check [--self-test]\nRun in a Wayland session. Escape closes the fullscreen canvas.");
        return 0;
    }
    if (argc != 1) {
        fputs("usage: pointer-check [--self-test]\n", stderr);
        return 2;
    }

    struct sigaction action = {.sa_handler = stop};
    sigemptyset(&action.sa_mask);
    sigaction(SIGINT, &action, NULL);
    sigaction(SIGTERM, &action, NULL);
    struct client c = {.width = DEFAULT_W, .height = DEFAULT_H};
    printf("INITIAL width=%d height=%d format=XRGB8888\n", c.width, c.height);
    if (!start(&c) && !c.failed)
        fail(&c, "Wayland startup");
    while (!c.reason && !stopping) {
        if (!redraw(&c))
            fail(&c, "Wayland draw");
        else if (pump(c.display) < 0)
            fail(&c, "Wayland dispatch");
    }
    printf("SUMMARY reason=%s configs=%" PRIu64 " frames=%" PRIu64 " releases=%" PRIu64
           " peak_inflight=%u enters=%" PRIu64 " leaves=%" PRIu64 " motions=%" PRIu64
           " button_presses=%" PRIu64 " button_releases=%" PRIu64 " axes=%" PRIu64 " key_presses=%" PRIu64 "\n",
           c.reason ? c.reason : "signal", c.configs, c.frames, c.released, c.peak,
           c.enters, c.leaves, c.motion, c.press, c.up, c.axes, c.keys);
    finish(&c);
    return c.failed ? 1 : 0;
}
