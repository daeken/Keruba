// SPDX-License-Identifier: MIT
// Exercises the AArch64 instructions used by Mesa on shared-memory GPUs.
// aarch64-linux-gnu-gcc -std=c11 -O2 -Wall -Wextra -Werror -o cache-ops cache-ops.c
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static _Alignas(4096) volatile uint8_t data[4096];

int main(int argc, char **argv)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc == 2 && strcmp(argv[1], "geometry") == 0) {
        uint64_t ctr;
        puts("cache-ops CTR_EL0");
        __asm__ volatile("mrs %0, ctr_el0" : "=r"(ctr));
        unsigned int step = 4u << ((ctr >> 16) & 15);
        unsigned int granule = (ctr >> 24) & 15;
        printf("cache-ops geometry PASS ctr=%#" PRIx64 " dminline=%u cwg=%u\n",
               ctr, step, granule ? 4u << granule : 0u);
    } else if (argc == 2 && strcmp(argv[1], "sync") == 0) {
        // Keep every operation inside the program's own data page.
        for (size_t i = 0; i < sizeof(data); ++i)
            data[i] = (uint8_t)(5 + i * 17);
        puts("cache-ops DC CVAC");
        __asm__ volatile("dsb ish" ::: "memory");
        for (size_t i = 0; i < sizeof(data); i += 64)
            __asm__ volatile("dc cvac, %0" :: "r"(data + i) : "memory");
        __asm__ volatile("dsb ish" ::: "memory");
        puts("cache-ops DC CIVAC");
        for (size_t i = 0; i < sizeof(data); i += 64)
            __asm__ volatile("dc civac, %0" :: "r"(data + i) : "memory");
        __asm__ volatile("dsb ish" ::: "memory");
        for (size_t i = 0; i < sizeof(data); ++i) {
            if (data[i] != (uint8_t)(5 + i * 17))
                return 1;
        }
        puts("cache-ops sync PASS checked=4096");
    } else {
        fputs("usage: cache-ops geometry|sync\n", stderr);
        return 2;
    }
    return 0;
}
