// SPDX-License-Identifier: MIT
// Linux DRM UAPI headers from libdrm-dev. No libdrm linkage is required.
#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <drm.h>

enum { BOOT_FB = 4, WIDTH = 64, HEIGHT = 32 };
static int primary = -1;
static bool blanked;
static struct drm_mode_connector_set_property power;

static void need(bool ok, const char *what)
{
    if (!ok) {
        fprintf(stderr, "FAIL %s\n", what);
        exit(EXIT_FAILURE);
    }
}

static int request(int fd, unsigned long code, void *arg)
{
    int rc;
    do { rc = ioctl(fd, code, arg); } while (rc < 0 && errno == EINTR);
    return rc;
}

static void checked_ioctl(int fd, unsigned long code, void *arg, const char *what)
{
    if (request(fd, code, arg) != 0) {
        perror(what);
        exit(EXIT_FAILURE);
    }
}

#define IO(fd, code, arg) checked_ioctl(fd, code, arg, #code)

static void restore(void)
{
    if (blanked) {
        power.value = DRM_MODE_DPMS_ON;
        if (request(primary, DRM_IOCTL_MODE_SETPROPERTY, &power) != 0)
            perror("restore DPMS On");
    }
}

static void pause_capture(bool hold)
{
    if (hold) {
        struct timespec remaining = { .tv_sec = 1, .tv_nsec = 400000000 };
        while (nanosleep(&remaining, &remaining) < 0)
            need(errno == EINTR, "hold for HDMI capture");
    }
}

static uint32_t read_dpms(uint32_t connector, uint64_t expected)
{
    uint32_t id = 0;
    uint64_t value = UINT64_MAX;
    struct drm_mode_get_connector q = {
        .connector_id = connector, .count_props = 1,
        .props_ptr = (uintptr_t)&id, .prop_values_ptr = (uintptr_t)&value,
    };
    IO(primary, DRM_IOCTL_MODE_GETCONNECTOR, &q);
    need(q.connector_type == DRM_MODE_CONNECTOR_HDMIA && q.connection == 1 &&
         q.count_props == 1 && id && value == expected, "HDMI DPMS property readback");
    return id;
}

static void check_boot(uint32_t crtc)
{
    struct drm_mode_crtc q = { .crtc_id = crtc };
    IO(primary, DRM_IOCTL_MODE_GETCRTC, &q);
    need(q.mode_valid && q.fb_id == BOOT_FB &&
         q.mode.hdisplay == 1920 && q.mode.vdisplay == 1080, "original CRTC framebuffer");
}

struct buffer {
    uint32_t handle;
    uint64_t offset;
    size_t bytes;
    volatile uint32_t *words;
};

static struct buffer create(int fd)
{
    struct drm_mode_create_dumb d = { .width = WIDTH, .height = HEIGHT, .bpp = 32 };
    IO(fd, DRM_IOCTL_MODE_CREATE_DUMB, &d);
    need(d.handle && d.pitch == WIDTH * sizeof(uint32_t) &&
         d.size == HEIGHT * d.pitch, "dumb array geometry");
    struct drm_mode_map_dumb m = { .handle = d.handle };
    IO(fd, DRM_IOCTL_MODE_MAP_DUMB, &m);
    need(m.offset != 0 && m.offset <= INT64_MAX, "dumb mmap offset");
    void *p = mmap(NULL, (size_t)d.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, (off_t)m.offset);
    need(p != MAP_FAILED, "mmap dumb array");
    return (struct buffer){ d.handle, m.offset, (size_t)d.size, p };
}

static void reject_foreign(int fd, const struct buffer *b)
{
    struct drm_mode_map_dumb q = { .handle = b->handle };
    need(request(fd, DRM_IOCTL_MODE_MAP_DUMB, &q) < 0 && errno == ENOENT, "foreign GEM handle");
    void *p = mmap(NULL, b->bytes, PROT_READ | PROT_WRITE, MAP_SHARED, fd, (off_t)b->offset);
    need(p == MAP_FAILED && errno == EINVAL, "foreign mmap offset");
}

int main(int argc, char **argv)
{
    const bool hold = argc == 2 && strcmp(argv[1], "--hold") == 0;
    need(argc == 1 || hold, "usage: drm-clients [--hold]");
    setvbuf(stdout, NULL, _IOLBF, 0);
    int fd[3];
    for (size_t i = 0; i < 3; ++i) {
        fd[i] = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
        if (fd[i] < 0) { perror("open /dev/dri/card0"); return EXIT_FAILURE; }
    }
    primary = fd[0];
    need(atexit(restore) == 0, "register DPMS cleanup");
    uint32_t crtc = 0, connector = 0;
    struct drm_mode_card_res res = {
        .crtc_id_ptr = (uintptr_t)&crtc, .connector_id_ptr = (uintptr_t)&connector,
        .count_crtcs = 1, .count_connectors = 1,
    };
    IO(primary, DRM_IOCTL_MODE_GETRESOURCES, &res);
    need(res.count_crtcs == 1 && res.count_connectors == 1 && crtc && connector, "fixed HDMI topology");
    check_boot(crtc);

    struct drm_auth magic = {0};
    IO(fd[1], DRM_IOCTL_GET_MAGIC, &magic);
    need(magic.magic != 0, "nonzero magic");
    IO(primary, DRM_IOCTL_AUTH_MAGIC, &magic);
    struct drm_mode_cursor cursor = { .flags = DRM_MODE_CURSOR_BO, .crtc_id = crtc };
    need(request(fd[1], DRM_IOCTL_MODE_CURSOR, &cursor) < 0 && errno == EACCES,
         "authenticated client remains non-master");
    IO(primary, DRM_IOCTL_MODE_CURSOR, &cursor);
    printf("clients opens=3 magic=%" PRIu32 " auth=ok primary_cursor_disable=ok\n", magic.magic);

    struct buffer bufs[3] = { create(primary) };
    const uint32_t colors[3] = { 0x00e72839, 0x003ae73f, 0x003d47e7 };
    for (size_t i = 1; i < 3; ++i) {
        reject_foreign(fd[i], &bufs[0]);
        bufs[i] = create(fd[i]);
    }
    for (size_t i = 0; i < 3; ++i)
        for (size_t j = 0; j < bufs[i].bytes / sizeof(uint32_t); ++j)
            bufs[i].words[j] = colors[i] ^ (uint32_t)(j & 0xff);
    for (size_t i = 0; i < 3; ++i)
        for (size_t j = 0; j < bufs[i].bytes / sizeof(uint32_t); ++j)
            need(bufs[i].words[j] == (colors[i] ^ (uint32_t)(j & 0xff)), "independent mapped colors");
    printf("gem arrays=3 bytes_each=%zu handles=%" PRIu32 ",%" PRIu32 ",%" PRIu32 " isolation=ok\n",
           bufs[0].bytes, bufs[0].handle, bufs[1].handle, bufs[2].handle);

    power.connector_id = connector;
    power.prop_id = read_dpms(connector, DRM_MODE_DPMS_ON);
    struct drm_mode_get_property property = { .prop_id = power.prop_id };
    IO(primary, DRM_IOCTL_MODE_GETPROPERTY, &property);
    need(memcmp(property.name, "DPMS", sizeof("DPMS")) == 0 && property.flags == DRM_MODE_PROP_ENUM &&
         property.count_values == 4 && property.count_enum_blobs == 4, "DPMS enum metadata");
    power.value = DRM_MODE_DPMS_OFF;
    IO(primary, DRM_IOCTL_MODE_SETPROPERTY, &power);
    blanked = true;
    need(read_dpms(connector, DRM_MODE_DPMS_OFF) == power.prop_id, "DPMS Off readback");
    check_boot(crtc);
    printf("dpms off=ok boot_fb=%u hold_ms=%d\n", BOOT_FB, hold ? 1400 : 0);
    pause_capture(hold);

    power.value = DRM_MODE_DPMS_ON;
    IO(primary, DRM_IOCTL_MODE_SETPROPERTY, &power);
    blanked = false;
    need(read_dpms(connector, DRM_MODE_DPMS_ON) == power.prop_id, "DPMS On readback");
    check_boot(crtc);
    printf("dpms on=ok boot_fb=%u hold_ms=%d\n", BOOT_FB, hold ? 1400 : 0);
    pause_capture(hold);

    for (size_t i = 3; i-- > 0;) {
        need(munmap((void *)bufs[i].words, bufs[i].bytes) == 0, "munmap dumb array");
        struct drm_mode_destroy_dumb destroy = { .handle = bufs[i].handle };
        IO(fd[i], DRM_IOCTL_MODE_DESTROY_DUMB, &destroy);
        need(close(fd[i]) == 0, "close DRM file");
    }
    puts("PASS drm-clients");
    return EXIT_SUCCESS;
}
