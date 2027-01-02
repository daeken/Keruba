// SPDX-License-Identifier: MIT
#ifndef KERUBA_WAYLAND_WINDOW_H
#define KERUBA_WAYLAND_WINDOW_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

/* One xdg-shell session per process. Input is top-down RGBA8. The presenter
 * consumes the pixels before returning. Only the compositor retains access
 * to a busy shared buffer until wl_buffer.release. */
enum { RGBA_WIDTH = 960, RGBA_HEIGHT = 540 };

int window_open(const char *title, const char *app_id);
bool window_present(const uint8_t *rgba, unsigned width, unsigned height, size_t stride, uint32_t frame);
int window_stream(uint32_t frames);
int window_finish(int status, uint32_t hold_ms);

#endif
