// SPDX-License-Identifier: MIT
#ifndef KERUBA_WAYLAND_TITLEBAR_H
#define KERUBA_WAYLAND_TITLEBAR_H

#include <stdbool.h>
#include <stdint.h>

#include <wayland-client.h>

enum { TITLEBAR_HEIGHT = 32 };

struct xdg_toplevel;

struct titlebar {
    struct wl_subcompositor *subcompositor;
    struct wl_subsurface *subsurface;
    struct wl_surface *surface, *content, *cursor;
    struct wl_buffer *caption_pixels, *cursor_pixels;
    struct wl_seat *seat;
    struct wl_pointer *pointer;
    struct xdg_toplevel *toplevel;
    uint32_t seat_name;
    bool *closed;
    bool focused;
    wl_fixed_t x;
};

void titlebar_global(struct titlebar *bar, struct wl_registry *registry,
                     uint32_t name, const char *interface, uint32_t version);
void titlebar_remove(struct titlebar *bar, uint32_t name);
int titlebar_open(struct titlebar *bar, struct wl_compositor *compositor, struct wl_shm *shm,
                 struct wl_surface *content, struct xdg_toplevel *toplevel, bool *closed);
void titlebar_destroy(struct titlebar *bar);

#endif
