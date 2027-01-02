// SPDX-License-Identifier: MIT
#ifndef KERUBA_PRESENT_H
#define KERUBA_PRESENT_H

#include <stddef.h>
#include <stdint.h>

enum present_format {
    PRESENT_RGB24 = 3,
    PRESENT_RGBA32 = 4,
};

struct present;

// Synchronous, single-owner display session. A NULL node means /dev/dri/card0.
// Functions return 0 on success or -1 with errno set.
int present_open(struct present **out, const char *node);
int present_frame(struct present *display, const void *pixels, size_t bytes,
                  size_t stride, uint32_t width, uint32_t height, enum present_format format);
// Restores the original CRTC and frees the session even if restoration fails.
int present_close(struct present *display);

#endif
