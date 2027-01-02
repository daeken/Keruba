#include "orbit.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void usage(FILE *file)
{
    fprintf(file, "Usage nvk-orbit [--frame N] [--frames N] [--ppm PATH] [--reference-llvmpipe]\n");
}

static bool read_number(const char *text, uint32_t *out)
{
    if (!*text || strspn(text, "0123456789") != strlen(text)) return false;
    errno = 0;
    unsigned long long n = strtoull(text, NULL, 10);
    if (errno != 0 || n > UINT32_MAX) return false;
    *out = (uint32_t)n;
    return true;
}

int main(int argc, char **argv)
{
    struct orbit_options options = {.frames = 1};
    bool has_first = false, has_count = false;
    for (int i = 1; i < argc; i++) {
        const char *arg = argv[i];
        if (!strcmp(arg, "--help")) {
            usage(stdout);
            return 0;
        }
        if (!strcmp(arg, "--reference-llvmpipe") && !options.reference_llvmpipe) {
            options.reference_llvmpipe = true;
        } else if (!strcmp(arg, "--ppm") && !options.ppm && i + 1 < argc && argv[i + 1][0] != '\0') {
            options.ppm = argv[++i];
        } else if (!strcmp(arg, "--frame") && !has_first && i + 1 < argc &&
                   read_number(argv[i + 1], &options.first_frame)) {
            has_first = true;
            i++;
        } else if (!strcmp(arg, "--frames") && !has_count && i + 1 < argc &&
                   read_number(argv[i + 1], &options.frames) && options.frames != 0) {
            has_count = true;
            i++;
        } else {
            usage(stderr);
            return 2;
        }
    }
    setvbuf(stdout, NULL, _IONBF, 0);
    return orbit_run(&options, NULL, NULL);
}
