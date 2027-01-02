// SPDX-License-Identifier: MIT
#include "image.h"

#include <errno.h>
#include <stdlib.h>

static int space(int ch)
{
    return ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r' || ch == '\f' || ch == '\v';
}

static int number(FILE *stream, unsigned limit, unsigned *out)
{
    int ch;
    do {
        ch = fgetc(stream);
        if (ch == '#')
            do {
                ch = fgetc(stream);
            } while (ch != '\n' && ch != EOF);
    } while (space(ch));
    if (ch < '0' || ch > '9')
        return -1;

    unsigned value = 0;
    do {
        unsigned digit = (unsigned)(ch - '0');
        if (value > (limit - digit) / 10)
            return -1;
        value = value * 10 + digit;
        ch = fgetc(stream);
    } while (ch >= '0' && ch <= '9');
    if (!space(ch) || !value)
        return -1;
    *out = value;
    return 0;
}

int ppm_read(FILE *stream, struct ppm_image *image)
{
    unsigned width, height, maxval;
    *image = (struct ppm_image){0};
    if (fgetc(stream) != 'P' || fgetc(stream) != '6' || !space(fgetc(stream)) ||
        number(stream, PRESENT_WIDTH, &width) || number(stream, PRESENT_HEIGHT, &height) ||
        number(stream, 255, &maxval) || maxval != 255) {
        errno = ferror(stream) ? EIO : EINVAL;
        return -1;
    }
    size_t bytes = (size_t)width * height * PRESENT_RGB24;
    unsigned char *rgb = malloc(bytes);
    if (!rgb)
        return -1;
    if (fread(rgb, 1, bytes, stream) != bytes || fgetc(stream) != EOF || ferror(stream)) {
        free(rgb);
        errno = ferror(stream) ? EIO : EINVAL;
        return -1;
    }
    *image = (struct ppm_image){.width = width, .height = height, .bytes = bytes, .rgb = rgb};
    return 0;
}
