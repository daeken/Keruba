// SPDX-License-Identifier: MIT
#include "image.h"

#include <assert.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>

static int read_bytes(const void *data, size_t size, struct ppm_image *image)
{
    FILE *file = tmpfile();
    assert(file && fwrite(data, 1, size, file) == size);
    rewind(file);
    int result = ppm_read(file, image);
    int error = errno;
    assert(fclose(file) == 0);
    errno = error;
    return result;
}

static void ppm(void)
{
    static const unsigned char valid[] = "P6\n# input\n2 1\n255\n\x20\x0a\x23\xff\x80\x00";
    struct ppm_image image;
    assert(read_bytes(valid, sizeof(valid) - 1, &image) == 0);
    assert(image.width == 2 && image.height == 1 && image.bytes == 6);
    assert(memcmp(image.rgb, valid + sizeof(valid) - 7, 6) == 0);
    free(image.rgb);
    assert(read_bytes(valid, sizeof(valid) - 2, &image) == -1 && errno == EINVAL);
    assert(read_bytes(valid, sizeof(valid), &image) == -1 && errno == EINVAL);
    static const char *invalid[] = {
        "P3\n1 1\n255\n", "P6\n0 1\n255\n", "P6\n1921 1\n255\n",
        "P6\n1 1081\n255\n", "P6\n1 1\n256\n", "P6\n1 1\n254\n",
        "P6\n1 1\n255", "P6\n1 1\n255x\naaa", "P6\n# comment without newline",
    };
    for (size_t i = 0; i < sizeof(invalid) / sizeof(*invalid); ++i) {
        assert(read_bytes(invalid[i], strlen(invalid[i]), &image) == -1 && errno == EINVAL);
        assert(!image.rgb);
    }
}

static void scale_rgb(void)
{
    // 2 × 2 source, two bytes of source row padding, 3× nearest fit in 9 × 6.
    const unsigned char rgb[] = {1, 2, 3, 4, 5, 6, 0x81, 0x82,
                                 7, 8, 9, 10, 11, 12};
    unsigned char out[6][40];
    memset(out, 0xa5, sizeof(out));
    assert(paint_xrgb(out, sizeof(out), 40, 9, 6, rgb, sizeof(rgb), 8, 2, 2, PRESENT_RGB24) == 0);
    const unsigned char wanted[][4] = {
        {3, 2, 1, 0}, {6, 5, 4, 0}, {9, 8, 7, 0}, {12, 11, 10, 0},
    };
    const unsigned char black[4] = {0};
    for (size_t y = 0; y < 6; ++y) {
        for (size_t x = 0; x < 9; ++x)
            assert(memcmp(out[y] + x * 4,
                          x >= 1 && x < 7 ? wanted[y / 3 * 2 + (x - 1) / 3] : black, 4) == 0);
        for (size_t p = 36; p < 40; ++p)
            assert(out[y][p] == 0xa5);
    }
}

static void scale_rgba(void)
{
    const unsigned char rgba[] = {0x11, 0x22, 0x33, 0xff, 0x44, 0x55, 0x66, 0x00};
    unsigned char out[3][12];
    const unsigned char expected[3][12] = {
        {0},
        {0x33, 0x22, 0x11, 0, 0x66, 0x55, 0x44, 0},
        {0},
    };
    memset(out, 0xa5, sizeof(out));
    assert(paint_xrgb(out, sizeof(out), 12, 3, 3, rgba, sizeof(rgba), 8, 2, 1, PRESENT_RGBA32) == 0);
    assert(memcmp(out, expected, sizeof(out)) == 0);
    assert(paint_xrgb(out, sizeof(out), 12, 3, 3, rgba, 7, 8, 2, 1, PRESENT_RGBA32) == -1);
    assert(paint_xrgb(out, sizeof(out), 12, 3, 3, rgba, 8, 7, 2, 1, PRESENT_RGBA32) == -1);
    assert(paint_xrgb(out, sizeof(out), 11, 3, 3, rgba, 8, 8, 2, 1, PRESENT_RGBA32) == -1);
    assert(paint_xrgb(out, sizeof(out) - 1, 12, 3, 3, rgba, 8, 8, 2, 1, PRESENT_RGBA32) == -1);
    assert(paint_xrgb(out, sizeof(out), 12, 3, 3, rgba, 8, 8, 4, 1, PRESENT_RGBA32) == -1);
    assert(paint_xrgb(out, sizeof(out), 12, 3, 3, rgba, 8, 8, 0, 1, PRESENT_RGBA32) == -1);
    assert(memcmp(out, expected, sizeof(out)) == 0);
}

int main(void)
{
    ppm();
    scale_rgb();
    scale_rgba();
    puts("PPM parsing, RGB/RGBA scaling and XRGB stride checks passed");
    return 0;
}
