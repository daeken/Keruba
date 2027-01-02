// SPDX-License-Identifier: MIT
#ifndef KERUBA_WAYLAND_WINDOW_H
#define KERUBA_WAYLAND_WINDOW_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* One xdg-shell session per process. Input is top-down RGBA8. The presenter
 * consumes the pixels before returning. Only the compositor retains access
 * to a busy shared buffer until wl_buffer.release. */
enum { RGBA_WIDTH = 960, RGBA_HEIGHT = 540, WINDOW_DIRECT_GUARD = 16 };

/* Opt in before opening. The desktop titlebar is a separate wl_shm surface.
 * The toplevel has fixed native content size and uses a seat pointer to move. */
bool window_enable_desktop(void);
bool window_close_requested(void);

enum window_input_type {
    WINDOW_ENTER, WINDOW_LEAVE, WINDOW_MOVE, WINDOW_BUTTON, WINDOW_SCROLL, WINDOW_KEY, WINDOW_RESIZE,
};
struct window_input {
    enum window_input_type type;
    int32_t x, y, width, height;
    uint32_t code;
    bool pressed;
    double scroll;
};
typedef void (*window_input_fn)(void *context, const struct window_input *event);

/* Opt in before opening, separately from desktop mode. The handler runs during
 * Wayland dispatch and must not call the window API. Event data is borrowed for
 * the call. Coordinates are logical surface pixels clamped to the last
 * committed dimensions. WINDOW_RESIZE reports new configured dimensions,
 * including the first configuration. WINDOW_LEAVE also covers loss of pointer
 * capability. Key presses use the last pointer position, or 0,0 before entry.
 * Code uses Linux evdev numbers. Vertical scroll is negative upward.
 * Keep context live until window_finish returns. */
bool window_enable_input(window_input_fn handler, void *context, bool fullscreen);

/* Call between frames with no outstanding direct draw lease. Return a positive
 * value after dispatch, zero on timeout, or -1 with errno on error. A close
 * returns ECANCELED and can be checked with window_close_requested(). */
int window_wait_input(unsigned timeout_ms);

int window_open(const char *title, const char *app_id);
bool window_present(const uint8_t *rgba, unsigned width, unsigned height, size_t stride, uint32_t frame);

/* A direct draw leases one fixed ABGR8888 buffer. The aligned base
 * and page-rounded bytes describe the entire mapping for registration.
 * The pixel payload starts pixel_offset bytes from base and has
 * width * height * 4 bytes, followed by at least eight guard bytes. Write
 * top-down R,G,B,255 pixels to that payload. The caller owns the guard data.
 * A lease grants the only write access, until present or window_finish.
 */
struct window_draw_buffer {
    void *base;
    size_t bytes, pixel_offset;
    unsigned slot;
    uint64_t lease;
    unsigned width, height;
    size_t stride;
};

/* Tear down any registration of this slot before its mapping is removed.
 * Call window_finish with context still live, and complete all renderer writes
 * before present or finish, including on an error. The callback must not
 * write the mapping or call the window API. Return false to leave uncertain
 * storage mapped until exit. Open failure can also invoke the callback.
 * Direct mode uses wp_viewporter for aspect-preserving scaling. An
 * incompatible configuration or loss of a bound global interrupts presentation.
 */
typedef bool (*window_unmap_fn)(void *context, unsigned slot, void *base, size_t bytes);

int window_open_direct(const char *title, const char *app_id, window_unmap_fn unmap, void *context);

/* Export one page-aligned pixel span per slot at open. FD offset zero must
 * name the first pixel. Return a new fd owned by the window on success,
 * or -1 with errno on failure. The unmap callback may run after either
 * result. The mapping has a page-sized prefix guard.
 * A build without TIDE_DMABUF reports ENOTSUP from window_open_dmabuf.
 */
typedef int (*window_export_fn)(void *context, unsigned slot, void *pixels, size_t bytes);
int window_open_dmabuf(const char *title, const char *app_id, window_unmap_fn unmap, void *context,
                       window_export_fn export_buffer);
bool window_acquire_direct(struct window_draw_buffer *draw);
bool window_present_direct(const struct window_draw_buffer *draw, uint32_t frame);

int window_stream(uint32_t frames);
int window_finish(int status, uint32_t hold_ms);

#endif
