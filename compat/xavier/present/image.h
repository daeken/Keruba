// SPDX-License-Identifier: MIT
#ifndef KERUBA_PRESENT_IMAGE_H
#define KERUBA_PRESENT_IMAGE_H

#include <stdio.h>
#include "present.h"

enum { PRESENT_WIDTH = 1920, PRESENT_HEIGHT = 1080 };

struct ppm_image {
    uint32_t width, height;
    size_t bytes;
    unsigned char *rgb;
};

int ppm_read(FILE *stream, struct ppm_image *image);
int paint_xrgb(void *dest, size_t dest_bytes, size_t pitch, uint32_t dest_width,
               uint32_t dest_height, const void *pixels, size_t bytes, size_t stride,
               uint32_t width, uint32_t height, enum present_format format);

#endif
