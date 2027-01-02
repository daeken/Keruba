// SPDX-License-Identifier: MIT
// A shared memfd can change size after it crosses a Wayland connection.
// Run on Linux and Keruba. There is no dependency on a display server.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>

#define MUST(test) do { if (!(test)) { \
    fprintf(stderr, "line %d: %s (%s)\n", __LINE__, #test, strerror(errno)); \
    return 1; \
} } while (0)

int main(void)
{
    const size_t page = (size_t)sysconf(_SC_PAGESIZE);
    const int rw = PROT_READ | PROT_WRITE;
    const int fd = memfd_create("pool", MFD_CLOEXEC);
    MUST(page >= 4096 && fd >= 0);
    MUST(ftruncate(fd, (off_t)(2 * page)) == 0);
    unsigned char *block = mmap(NULL, 2 * page, rw, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    MUST(block != MAP_FAILED);
    // Deliberately leave the page after this mapping occupied.
    unsigned char *guard = block + page;
    *guard = 0xd6;
    unsigned char *pool = mmap(block, 256, rw, MAP_SHARED | MAP_FIXED, fd, (off_t)page);
    MUST(pool == block);
    pool[19] = 0x51;
    MUST(ftruncate(fd, (off_t)(5 * page)) == 0);
    unsigned char *peer = mmap(NULL, 5 * page, rw, MAP_SHARED, fd, 0);
    MUST(peer != MAP_FAILED);
    MUST(close(fd) == 0);
    peer[3 * page + 7] = 0x9b;
    errno = 0;
    MUST(mremap(pool, 256, 2 * page + 8, 0) == MAP_FAILED && errno == ENOMEM);
    MUST(pool[19] == 0x51 && *guard == 0xd6);
    unsigned char *grown = mremap(pool, 256, 2 * page + 8, MREMAP_MAYMOVE);
    MUST(grown != MAP_FAILED && grown != pool);
    MUST(grown[19] == 0x51 && grown[2 * page + 7] == 0x9b && *guard == 0xd6);
    grown[page + 24] = 0xf7;
    MUST(peer[2 * page + 24] == 0xf7);
    MUST(mremap(grown, 2 * page + 8, 123, 0) == grown);
    MUST(mremap(grown, 123, page + 25, 0) == grown);
    MUST(grown[page + 24] == 0xf7 && grown[19] == 0x51);
    MUST(munmap(guard, page) == 0 && munmap(peer, 5 * page) == 0);
    MUST(munmap(grown, 2 * page) == 0);
    puts("SHARED_POOL PASS close=1 offset=1 forced_move=1 shrink=1 inplace=1 peer=1");
    return 0;
}
