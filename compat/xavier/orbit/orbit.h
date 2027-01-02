#ifndef KERUBA_ORBIT_H
#define KERUBA_ORBIT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

enum { ORBIT_WIDTH = 960, ORBIT_HEIGHT = 540, ORBIT_PERIOD = 120 };

struct orbit_options {
    uint32_t first_frame;
    uint32_t frames;
    bool reference_llvmpipe;
    const char *ppm;
};

/* Called after the GPU fence and host cache invalidation. The first row is the
 * top of the image. The RGBA8 pointer is valid only during the callback.
 * Return false to stop with a failed test. */
typedef bool (*orbit_present)(void *context, const uint8_t *rgba,
                              unsigned width, unsigned height, size_t stride,
                              uint32_t frame);

int orbit_run(const struct orbit_options *options, orbit_present present, void *context);

#endif
