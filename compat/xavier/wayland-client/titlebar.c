// SPDX-License-Identifier: MIT
#define _GNU_SOURCE
#include "titlebar.h"
#include "window.h"
#include "xdg-shell-client-protocol.h"

#include <errno.h>
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

enum {
    CLOSE_LEFT = RGBA_WIDTH - TITLEBAR_HEIGHT,
    CURSOR_WIDTH = 16, CURSOR_HEIGHT = 22,
    CAPTION_BYTES = RGBA_WIDTH * TITLEBAR_HEIGHT * 4,
    CURSOR_BYTES = CURSOR_WIDTH * CURSOR_HEIGHT * 4,
};

static void pointer_enter(void *data, struct wl_pointer *pointer, uint32_t serial,
                          struct wl_surface *surface, wl_fixed_t x, wl_fixed_t y)
{
    (void)y;
    struct titlebar *bar = data;
    bar->focused = surface == bar->surface;
    bar->x = x;
    if (surface != bar->surface && surface != bar->content)
        return;
    wl_pointer_set_cursor(pointer, serial, bar->cursor, 0, 0);
    wl_surface_attach(bar->cursor, bar->cursor_pixels, 0, 0);
    wl_surface_damage(bar->cursor, 0, 0, CURSOR_WIDTH, CURSOR_HEIGHT);
    wl_surface_commit(bar->cursor);
}

static void pointer_leave(void *data, struct wl_pointer *pointer, uint32_t serial,
                          struct wl_surface *surface)
{
    (void)pointer;
    (void)serial;
    (void)surface;
    ((struct titlebar *)data)->focused = false;
}

static void pointer_motion(void *data, struct wl_pointer *pointer, uint32_t time,
                           wl_fixed_t x, wl_fixed_t y)
{
    (void)pointer;
    (void)time;
    (void)y;
    ((struct titlebar *)data)->x = x;
}

static void pointer_button(void *data, struct wl_pointer *pointer, uint32_t serial,
                           uint32_t time, uint32_t button, uint32_t state)
{
    (void)pointer;
    (void)time;
    struct titlebar *bar = data;
    if (!bar->focused || *bar->closed || button != BTN_LEFT || state != WL_POINTER_BUTTON_STATE_PRESSED)
        return;
    if (bar->x >= wl_fixed_from_int(CLOSE_LEFT))
        *bar->closed = true;
    else
        xdg_toplevel_move(bar->toplevel, bar->seat, serial);
}

static void pointer_axis(void *data, struct wl_pointer *pointer, uint32_t time, uint32_t axis,
                         wl_fixed_t value)
{
    (void)data;
    (void)pointer;
    (void)time;
    (void)axis;
    (void)value;
}

static const struct wl_pointer_listener pointer_listener = {
    .enter = pointer_enter, .leave = pointer_leave, .motion = pointer_motion,
    .button = pointer_button, .axis = pointer_axis,
};

static void destroy_pointer(struct titlebar *bar)
{
    if (bar->pointer) {
        if (wl_pointer_get_version(bar->pointer) >= WL_POINTER_RELEASE_SINCE_VERSION)
            wl_pointer_release(bar->pointer);
        else
            wl_pointer_destroy(bar->pointer);
    }
    bar->pointer = NULL;
    bar->focused = false;
}

static void seat_capabilities(void *data, struct wl_seat *seat, uint32_t capabilities)
{
    struct titlebar *bar = data;
    if (!(capabilities & WL_SEAT_CAPABILITY_POINTER)) {
        destroy_pointer(bar);
    } else if (!bar->pointer) {
        bar->pointer = wl_seat_get_pointer(seat);
        if (bar->pointer && wl_pointer_add_listener(bar->pointer, &pointer_listener, bar) < 0)
            destroy_pointer(bar);
    }
}

static void seat_name(void *data, struct wl_seat *seat, const char *name)
{
    (void)data;
    (void)seat;
    (void)name;
}

static const struct wl_seat_listener seat_listener = {
    .capabilities = seat_capabilities, .name = seat_name,
};

void titlebar_global(struct titlebar *bar, struct wl_registry *registry,
                     uint32_t name, const char *interface, uint32_t version)
{
    if (!bar->subcompositor && !strcmp(interface, wl_subcompositor_interface.name))
        bar->subcompositor = wl_registry_bind(registry, name, &wl_subcompositor_interface, 1);
    if (!bar->seat && !strcmp(interface, wl_seat_interface.name)) {
        const uint32_t supported = WL_POINTER_RELEASE_SINCE_VERSION;
        bar->seat = wl_registry_bind(registry, name, &wl_seat_interface,
                                    version < supported ? version : supported);
        if (bar->seat) {
            bar->seat_name = name;
            if (wl_seat_add_listener(bar->seat, &seat_listener, bar) < 0)
                titlebar_remove(bar, name);
        }
    }
}

void titlebar_remove(struct titlebar *bar, uint32_t name)
{
    if (bar->seat && name == bar->seat_name) {
        destroy_pointer(bar);
        wl_seat_destroy(bar->seat);
        bar->seat = NULL;
    }
}

static void paint_caption(uint32_t *pixels)
{
    static const uint8_t tide[4][7] = {
        {31, 4, 4, 4, 4, 4, 4}, {14, 4, 4, 4, 4, 4, 14},
        {30, 17, 17, 17, 17, 17, 30}, {31, 16, 16, 30, 16, 16, 31},
    };
    for (unsigned y = 0; y < TITLEBAR_HEIGHT; ++y) {
        for (unsigned x = 0; x < RGBA_WIDTH; ++x) {
            uint32_t color = 0xff202836;
            if (x == 0 || y == 0 || y == TITLEBAR_HEIGHT - 1)
                color = 0xff47546a;
            else if (x > CLOSE_LEFT)
                color = 0xff572f3d;
            pixels[y * RGBA_WIDTH + x] = color;
        }
    }
    for (unsigned letter = 0; letter < 4; ++letter)
        for (unsigned y = 0; y < 14; ++y)
            for (unsigned x = 0; x < 10; ++x)
                if (tide[letter][y / 2] & (16u >> (x / 2)))
                    pixels[(9 + y) * RGBA_WIDTH + 14 + letter * 12 + x] = 0xfff1f4f9;
    for (unsigned i = 0; i < 10; ++i) {
        for (unsigned j = 0; j < 2; ++j) {
            pixels[(11 + i) * RGBA_WIDTH + CLOSE_LEFT + 10 + i + j] = 0xfff1f4f9;
            pixels[(11 + i) * RGBA_WIDTH + CLOSE_LEFT + 19 - i + j] = 0xfff1f4f9;
        }
    }
}

static void paint_cursor(uint32_t *pixels)
{
    for (unsigned y = 0; y < 16; ++y) {
        unsigned end = y < 12 ? y : 6;
        for (unsigned x = 0; x <= end; ++x)
            pixels[y * CURSOR_WIDTH + x] =
                x == 0 || x == end || y == 11 || y == 15 ? 0xff111821 : 0xfff1f4f9;
    }
}

static int create_pixels(struct titlebar *bar, struct wl_shm *shm)
{
    const int bytes = CAPTION_BYTES + CURSOR_BYTES;
    int fd = memfd_create("tide-titlebar", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    if (fd < 0)
        return -1;
    int status = -1;
    if (ftruncate(fd, bytes) < 0 || fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL) < 0)
        goto done;
    uint32_t *pixels = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    if (pixels == MAP_FAILED)
        goto done;
    paint_caption(pixels);
    paint_cursor(pixels + CAPTION_BYTES / 4);
    if (munmap(pixels, bytes) < 0)
        goto done;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, bytes);
    if (!pool)
        goto done;
    bar->caption_pixels = wl_shm_pool_create_buffer(pool, 0, RGBA_WIDTH, TITLEBAR_HEIGHT,
                                                   RGBA_WIDTH * 4, WL_SHM_FORMAT_XRGB8888);
    bar->cursor_pixels = wl_shm_pool_create_buffer(pool, CAPTION_BYTES, CURSOR_WIDTH, CURSOR_HEIGHT,
                                                  CURSOR_WIDTH * 4, WL_SHM_FORMAT_ARGB8888);
    wl_shm_pool_destroy(pool);
    if (bar->caption_pixels && bar->cursor_pixels)
        status = 0;
done:
    {
        int error = errno;
        close(fd);
        if (status < 0)
            errno = error ? error : EIO;
        return status;
    }
}

int titlebar_open(struct titlebar *bar, struct wl_compositor *compositor, struct wl_shm *shm,
                 struct wl_surface *content, struct xdg_toplevel *toplevel, bool *closed)
{
    if (!shm || !bar->subcompositor) {
        errno = ENOTSUP;
        return -1;
    }
    bar->content = content;
    bar->toplevel = toplevel;
    bar->closed = closed;
    bar->surface = wl_compositor_create_surface(compositor);
    bar->cursor = wl_compositor_create_surface(compositor);
    if (!bar->surface || !bar->cursor || create_pixels(bar, shm) < 0)
        return -1;
    bar->subsurface = wl_subcompositor_get_subsurface(bar->subcompositor, bar->surface, content);
    if (!bar->subsurface)
        return -1;
    wl_subsurface_set_position(bar->subsurface, 0, -TITLEBAR_HEIGHT);
    wl_surface_attach(bar->surface, bar->caption_pixels, 0, 0);
    wl_surface_damage(bar->surface, 0, 0, RGBA_WIDTH, TITLEBAR_HEIGHT);
    wl_surface_commit(bar->surface);
    return 0;
}

void titlebar_destroy(struct titlebar *bar)
{
    titlebar_remove(bar, bar->seat_name);
    if (bar->subsurface) wl_subsurface_destroy(bar->subsurface);
    if (bar->cursor) wl_surface_destroy(bar->cursor);
    if (bar->surface) wl_surface_destroy(bar->surface);
    if (bar->cursor_pixels) wl_buffer_destroy(bar->cursor_pixels);
    if (bar->caption_pixels) wl_buffer_destroy(bar->caption_pixels);
    if (bar->subcompositor) wl_subcompositor_destroy(bar->subcompositor);
    *bar = (struct titlebar){0};
}
