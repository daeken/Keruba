/* SPDX-License-Identifier: MIT */
/* Send SGR pixel events to the one-output Wayland desktop. */
#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <wayland-client.h>
#include "wlr-virtual-pointer-unstable-v1-client-protocol.h"
#include "seat-keys.h"
#include "virtual-pointer.h"

struct pixel_pointer {
    struct wl_display *display;
    struct zwlr_virtual_pointer_manager_v1 *manager;
    struct zwlr_virtual_pointer_v1 *device;
    unsigned held;
    unsigned positions, presses, releases, ticks;
};

static int64_t milliseconds(void)
{
    struct timespec tp;
    if (clock_gettime(CLOCK_MONOTONIC, &tp) < 0) return -1;
    return tp.tv_sec * 1000LL + tp.tv_nsec / 1000000;
}

static void sync_done(void *data, struct wl_callback *callback, uint32_t serial)
{
    (void)callback;
    (void)serial;
    *(bool *)data = true;
}

/* Bound the startup handshake and flush backpressure. A wedged compositor
 * must not trap the operator in a raw serial terminal. No other thread
 * reads this connection. The pointer interface itself has no events. */
static bool exchange(struct wl_display *display, bool sync)
{
    static const struct wl_callback_listener listener = {.done = sync_done};
    bool done = false, ok = false;
    struct wl_callback *callback = NULL;
    if (sync) {
        callback = wl_display_sync(display);
        if (!callback) return false;
        if (wl_callback_add_listener(callback, &listener, &done)) goto out;
    }
    int64_t start = milliseconds();
    if (start < 0) goto out;
    int64_t end = start + (sync ? 3500 : 500);
    for (;;) {
        if (wl_display_dispatch_pending(display) < 0) break;
        if (done) {
            ok = true;
            break;
        }
        short events = POLLIN;
        if (wl_display_flush(display) >= 0) {
            if (!sync) {
                ok = true;
                break;
            }
        } else if (errno == EAGAIN) {
            events |= POLLOUT;
        } else break;
        int64_t at = milliseconds();
        if (at < 0 || at >= end) break;
        if (wl_display_prepare_read(display)) continue;
        struct pollfd fd = {.fd = wl_display_get_fd(display), .events = events};
        int n = poll(&fd, 1, (int)(end - at));
        if (n > 0 && (fd.revents & POLLIN)) {
            if (wl_display_read_events(display) < 0) break;
        } else {
            int interrupted = n < 0 && errno == EINTR;
            wl_display_cancel_read(display);
            if (interrupted) continue;
            if (n <= 0 || !(fd.revents & POLLOUT)) break;
        }
    }
out:
    if (callback) wl_callback_destroy(callback);
    return ok;
}

static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version)
{
    struct pixel_pointer *p = data;
    const struct wl_interface *type = &zwlr_virtual_pointer_manager_v1_interface;
    if (!p->manager && version && !strcmp(type->name, interface))
        p->manager = wl_registry_bind(registry, name, type, 1);
}

static void removed(void *data, struct wl_registry *registry, uint32_t name)
{
    (void)data;
    (void)registry;
    (void)name;
}

struct pixel_pointer *pixel_open(const char *socket)
{
    static const struct wl_registry_listener listener = {
        .global = global, .global_remove = removed,
    };
    struct pixel_pointer *p = calloc(1, sizeof(*p));
    if (!p) return NULL;
    p->display = wl_display_connect(socket);
    if (!p->display) goto fail;
    struct wl_registry *registry = wl_display_get_registry(p->display);
    if (!registry) goto fail;
    bool ok = wl_registry_add_listener(registry, &listener, p) == 0 &&
              exchange(p->display, true);
    wl_registry_destroy(registry);
    if (!ok || !p->manager) goto fail;
    p->device = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(p->manager, NULL);
    if (!p->device || !exchange(p->display, true)) goto fail;
    puts("Keruba virtual pointer ready 1920x1080");
    return p;
fail:
    pixel_close(p);
    return NULL;
}

static void button(struct pixel_pointer *p, unsigned index, bool down, uint32_t stamp)
{
    static const uint32_t buttons[] = {BTN_LEFT, BTN_MIDDLE, BTN_RIGHT};
    unsigned bit = 1u << index;
    if (((p->held & bit) != 0) == down) return;
    zwlr_virtual_pointer_v1_button(p->device, stamp, buttons[index],
        down ? WL_POINTER_BUTTON_STATE_PRESSED : WL_POINTER_BUTTON_STATE_RELEASED);
    p->held ^= bit;
    if (down) p->presses++;
    else p->releases++;
}

static void release_all(struct pixel_pointer *p, uint32_t stamp)
{
    for (unsigned i = 0; i < 3; ++i) button(p, i, false, stamp);
}

bool pixel_send(struct pixel_pointer *p, const struct seat_action *a)
{
    int64_t at = milliseconds();
    if (!p || at < 0 || a->kind != SEAT_PIXEL || a->x < 0 || a->x >= SEAT_PIXEL_WIDTH ||
        a->y < 0 || a->y >= SEAT_PIXEL_HEIGHT || a->mods > 1 || (a->mods && a->key > 2)) return false;
    unsigned cb = a->key;
    if (cb > 2 && (cb < 32 || cb > 35) && cb != 64 && cb != 65) return false;
    uint32_t stamp = (uint32_t)at;
    if (cb == 35) release_all(p, stamp);
    /* Aim at a pixel center, including at x=0 and y=0. This also avoids
     * rounding up to an out-of-output coordinate on the bottom/right. */
    zwlr_virtual_pointer_v1_motion_absolute(p->device, stamp,
        2u * (unsigned)a->x + 1, 2u * (unsigned)a->y + 1,
        2u * SEAT_PIXEL_WIDTH, 2u * SEAT_PIXEL_HEIGHT);
    p->positions++;
    if (cb < 3) {
        button(p, cb, !a->mods, stamp);
    } else if (cb == 64 || cb == 65) {
        int delta = cb == 64 ? -1 : 1;
        zwlr_virtual_pointer_v1_axis_source(p->device, WL_POINTER_AXIS_SOURCE_WHEEL);
        zwlr_virtual_pointer_v1_axis_discrete(p->device, stamp, WL_POINTER_AXIS_VERTICAL_SCROLL,
                                              wl_fixed_from_int(15 * delta), delta);
        p->ticks++;
    }
    zwlr_virtual_pointer_v1_frame(p->device);
    return exchange(p->display, false);
}

void pixel_close(struct pixel_pointer *p)
{
    if (!p) return;
    if (p->device) {
        if (p->held) {
            release_all(p, (uint32_t)milliseconds());
            zwlr_virtual_pointer_v1_frame(p->device);
        }
        zwlr_virtual_pointer_v1_destroy(p->device);
        printf("Keruba virtual pointer positions=%u press=%u release=%u wheel=%u\n",
               p->positions, p->presses, p->releases, p->ticks);
    }
    if (p->manager) zwlr_virtual_pointer_manager_v1_destroy(p->manager);
    if (p->display) {
        (void)wl_display_flush(p->display);
        wl_display_disconnect(p->display);
    }
    free(p);
}
