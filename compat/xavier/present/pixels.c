// SPDX-License-Identifier: MIT
#include "image.h"

#include <errno.h>
#include <stdbool.h>
#include <string.h>

static bool fits(size_t bytes, size_t pitch, uint32_t width, uint32_t height, size_t components)
{
    if (!width || !height || SIZE_MAX / components < width)
        return false;
    size_t row = (size_t)width * components;
    return row <= pitch && row <= bytes && height - 1 <= (bytes - row) / pitch;
}

int paint_xrgb(void *dest, size_t dest_bytes, size_t pitch, uint32_t dest_width,
               uint32_t dest_height, const void *pixels, size_t bytes, size_t stride,
               uint32_t width, uint32_t height, enum present_format format)
{
    if (!dest || !pixels || (format != PRESENT_RGB24 && format != PRESENT_RGBA32) ||
        width > dest_width || height > dest_height ||
        !fits(bytes, stride, width, height, (size_t)format) ||
        !fits(dest_bytes, pitch, dest_width, dest_height, 4)) {
        errno = EINVAL;
        return -1;
    }

    uint32_t sx = dest_width / width, sy = dest_height / height;
    uint32_t scale = sx < sy ? sx : sy;
    size_t first_y = (dest_height - height * scale) / 2;
    size_t first_x = (size_t)((dest_width - width * scale) / 2) * 4;
    size_t row_bytes = (size_t)dest_width * 4, scaled_bytes = (size_t)width * scale * 4;
    unsigned char *target = dest;
    const unsigned char *source = pixels;
    for (uint32_t y = 0; y < dest_height; ++y) {
        unsigned char *row = target + (size_t)y * pitch;
        memset(row, 0, row_bytes);
    }
    for (uint32_t y = 0; y < height; ++y) {
        unsigned char *first = target + (first_y + (size_t)y * scale) * pitch + first_x;
        const unsigned char *pixel = source + (size_t)y * stride;
        for (uint32_t x = 0; x < width; ++x, pixel += format) {
            unsigned char *out = first + (size_t)x * scale * 4;
            for (uint32_t i = 0; i < scale; ++i, out += 4) {
                out[0] = pixel[2];
                out[1] = pixel[1];
                out[2] = pixel[0];
            }
        }
        for (uint32_t i = 1; i < scale; ++i)
            memcpy(first + (size_t)i * pitch, first, scaled_bytes);
    }
    return 0;
}
