// SPDX-License-Identifier: MIT
// cc -O2 -Wall -Wextra -Werror -o kms-demo kms-demo.c $(pkg-config --cflags --libs libdrm)
// Run as the sole KMS client. Default holds the seven chart stages for capture.
// --fast repaints 120 frames per open. --reuse alternates two prepainted
// buffers for 260 flips per open, crossing two 128-entry queue boundaries.
// --paced repaints and waits for a hardware vblank before each page flip.
#define _POSIX_C_SOURCE 200809L
#define _FILE_OFFSET_BITS 64

#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <poll.h>
#include <signal.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

enum {
    WIDTH = 1920, HEIGHT = 1080, STAGES = 7, FAST_FLIPS = 120, REUSE_FLIPS = 260, HOLD_MS = 1250, EVENT_MS = 3000
};

struct buffer {
    uint32_t handle, id, pitch;
    size_t size;
    void *map;
};

struct flip {
    unsigned count, sequence, sec, usec;
};

static volatile sig_atomic_t interrupted;

static void handle_signal(int signal_number)
{
    interrupted = signal_number;
}

static int failed(const char *operation, int result)
{
    fprintf(stderr, "%s: %s\n", operation, strerror(result < -1 ? -result : errno));
    return -1;
}

static int64_t monotonic_ms(void)
{
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) < 0)
        return -1;
    return (int64_t)now.tv_sec * 1000 + now.tv_nsec / 1000000;
}

static bool matches_mode(const drmModeModeInfo *mode)
{
    // Check nominal 60 Hz using the advertised pixel clock and totals.
    return mode->hdisplay == WIDTH && mode->vdisplay == HEIGHT &&
           !(mode->flags & (DRM_MODE_FLAG_INTERLACE | DRM_MODE_FLAG_DBLSCAN)) &&
           mode->vscan <= 1 && mode->htotal && mode->vtotal &&
           (uint64_t)mode->clock * 1000000 >= (uint64_t)59930 * mode->htotal * mode->vtotal &&
           (uint64_t)mode->clock * 1000000 <= (uint64_t)60010 * mode->htotal * mode->vtotal;
}

static drmModeConnector *find_connector(int fd, const drmModeRes *resources)
{
    drmModeConnector *connected = NULL;
    for (int i = 0; i < resources->count_connectors; ++i) {
        drmModeConnector *candidate = drmModeGetConnector(fd, resources->connectors[i]);
        if (!candidate) {
            failed("drmModeGetConnector", -1);
            drmModeFreeConnector(connected);
            return NULL;
        }
        if (candidate->connection != DRM_MODE_CONNECTED) {
            drmModeFreeConnector(candidate);
            continue;
        }
        if (connected || candidate->connector_type != DRM_MODE_CONNECTOR_HDMIA) {
            fprintf(stderr, "Expected a single connected HDMI-A output\n");
            drmModeFreeConnector(candidate);
            drmModeFreeConnector(connected);
            return NULL;
        }
        connected = candidate;
    }
    if (!connected)
        fprintf(stderr, "No connected HDMI-A output\n");
    return connected;
}

static uint32_t find_crtc(int fd, const drmModeRes *resources,
                          const drmModeConnector *connector)
{
    if (connector->encoder_id) {
        drmModeEncoder *encoder = drmModeGetEncoder(fd, connector->encoder_id);
        if (!encoder) {
            failed("drmModeGetEncoder", -1);
            return 0;
        }
        uint32_t active = encoder->crtc_id;
        drmModeFreeEncoder(encoder);
        if (active)
            return active;
    }
    for (int i = 0; i < connector->count_encoders; ++i) {
        drmModeEncoder *encoder = drmModeGetEncoder(fd, connector->encoders[i]);
        if (!encoder) {
            failed("drmModeGetEncoder", -1);
            return 0;
        }
        uint32_t possible = encoder->possible_crtcs;
        drmModeFreeEncoder(encoder);
        for (int j = 0; j < resources->count_crtcs && j < 32; ++j)
            if (possible & (UINT32_C(1) << j))
                return resources->crtcs[j];
    }
    fprintf(stderr, "No compatible CRTC for HDMI-A\n");
    return 0;
}

static int create_buffer(int fd, struct buffer *buffer)
{
    struct drm_mode_create_dumb create = {.width = WIDTH, .height = HEIGHT, .bpp = 32};
    if (drmIoctl(fd, DRM_IOCTL_MODE_CREATE_DUMB, &create) < 0)
        return failed("CREATE_DUMB", -1);
    buffer->handle = create.handle;
    if (!create.handle || create.pitch < WIDTH * 4 || create.pitch % 4 ||
        create.size < (uint64_t)create.pitch * HEIGHT || create.size > SIZE_MAX) {
        fprintf(stderr, "Invalid dumb buffer layout\n");
        return -1;
    }
    buffer->pitch = create.pitch;
    buffer->size = (size_t)create.size;
    uint32_t handles[4] = {create.handle}, pitches[4] = {create.pitch}, offsets[4] = {0};
    int rc = drmModeAddFB2(fd, WIDTH, HEIGHT, DRM_FORMAT_XRGB8888,
                          handles, pitches, offsets, &buffer->id, 0);
    if (rc)
        return failed("drmModeAddFB2", rc);
    struct drm_mode_map_dumb map = {.handle = create.handle};
    if (drmIoctl(fd, DRM_IOCTL_MODE_MAP_DUMB, &map) < 0)
        return failed("MAP_DUMB", -1);
    if (map.offset > INT64_MAX) {
        fprintf(stderr, "Dumb buffer offset exceeds mmap range\n");
        return -1;
    }
    buffer->map = mmap(NULL, buffer->size, PROT_READ | PROT_WRITE, MAP_SHARED,
                       fd, (off_t)map.offset);
    if (buffer->map == MAP_FAILED)
        return failed("mmap dumb buffer", -1);
    return 0;
}

static int destroy_buffer(int fd, const struct buffer *buffer)
{
    int error = 0;
    if (buffer->id) {
        int rc = drmModeRmFB(fd, buffer->id);
        if (rc)
            error = failed("drmModeRmFB", rc);
    }
    if (buffer->map != MAP_FAILED && munmap(buffer->map, buffer->size) < 0)
        error = failed("munmap dumb buffer", -1);
    if (buffer->handle) {
        struct drm_mode_destroy_dumb destroy = {.handle = buffer->handle};
        if (drmIoctl(fd, DRM_IOCTL_MODE_DESTROY_DUMB, &destroy) < 0)
            error = failed("DESTROY_DUMB", -1);
    }
    return error;
}

static void rectangle(const struct buffer *buffer, int x, int y, int w, int h, uint32_t rgb)
{
    for (int row = y; row < y + h; ++row) {
        uint32_t *pixels = (uint32_t *)((uint8_t *)buffer->map + (size_t)row * buffer->pitch);
        for (int col = x; col < x + w; ++col)
            pixels[col] = rgb;
    }
}

static void paint(const struct buffer *buffer, unsigned stage)
{
    static const uint32_t backgrounds[] = {0x121e31, 0x281923};
    static const uint32_t accents[] = {0x6dead6, 0xffc46b};
    static const uint32_t palettes[2][8] = {
        {0x28c7fa, 0x4055e8, 0x9466ed, 0xee6cb2, 0xec6351, 0xf1b453, 0xe7e66a, 0x63d28e},
        {0xf2ab4b, 0xf5724e, 0xbf3955, 0x833eb5, 0x4368a3, 0x3abfce, 0x43b980, 0xe3dd76}
    };
    unsigned family = stage % 2, marker = stage % STAGES;
    uint32_t accent = accents[family], background = backgrounds[family];
    rectangle(buffer, 0, 0, WIDTH, HEIGHT, background);
    rectangle(buffer, 68, 68, 1784, 6, accent);
    rectangle(buffer, 68, 1006, 1784, 6, accent);
    rectangle(buffer, 68, 68, 6, 944, accent);
    rectangle(buffer, 1846, 68, 6, 944, accent);

    // Eight swatch centers at (225 + 210*i, 474).
    for (int i = 0; i < 8; ++i) {
        int x = 125 + i * 210;
        int height = family ? 255 - 14 * i : 157 + 14 * i;
        rectangle(buffer, x, 126, 200, 36, palettes[family][7 - i]);
        rectangle(buffer, x, 556 - height, 200, height, palettes[family][i]);
    }

    // Sixteen neutral steps at (165 + 105*i, 698), black to white.
    for (int i = 0; i < 16; ++i) {
        rectangle(buffer, 115 + i * 105, 654, 100, 88, (uint32_t)(17 * i) * 0x010101);
    }

    // Exactly one bright marker at (240 + 240*i, 884), i equal to stage modulo 7.
    rectangle(buffer, 240, 882, 1440, 4, 0x7d8792);
    for (unsigned i = 0; i < STAGES; ++i) {
        int x = 240 + 240 * (int)i;
        rectangle(buffer, x - 32, 852, 64, 64, background);
        rectangle(buffer, x - 28, 856, 56, 56, i == marker ? 0xffffff : 0x3f4855);
    }
}

static void flip_event(int fd, unsigned sequence, unsigned sec, unsigned usec, void *data)
{
    (void)fd;
    struct flip *flip = data;
    ++flip->count;
    flip->sequence = sequence;
    flip->sec = sec;
    flip->usec = usec;
}

static int wait_for_flip(int fd, struct flip *flip)
{
    int64_t start = monotonic_ms();
    if (start < 0)
        return failed("clock_gettime", -1);
    drmEventContext events = {.version = 2, .page_flip_handler = flip_event};
    struct pollfd poll_fd = {.fd = fd, .events = POLLIN};
    while (!flip->count) {
        int64_t now = monotonic_ms();
        if (now < 0)
            return failed("clock_gettime", -1);
        int64_t left = start + EVENT_MS - now;
        if (left <= 0) {
            fprintf(stderr, "Timed out waiting for page-flip event\n");
            return -1;
        }
        int rc = poll(&poll_fd, 1, (int)left);
        if (rc < 0) {
            if (errno == EINTR)
                continue;
            return failed("poll DRM fd", -1);
        }
        if (poll_fd.revents & (POLLERR | POLLHUP | POLLNVAL)) {
            fprintf(stderr, "DRM event stream unavailable (poll revents=%#x)\n", poll_fd.revents);
            return -1;
        }
        if (poll_fd.revents & POLLIN) {
            rc = drmHandleEvent(fd, &events);
            if (rc)
                return failed("drmHandleEvent", rc);
        }
    }
    if (flip->count != 1) {
        fprintf(stderr, "Received %u callbacks for one page flip\n", flip->count);
        return -1;
    }
    return 0;
}

static int hold(unsigned pass, unsigned stage, uint32_t id, bool fast)
{
    if (fast)
        return 0;
    printf("pass=%u displayed=%u fb=%" PRIu32 " palette=%u marker=%u hold_ms=%d\n",
           pass, stage, id, stage % 2, stage % STAGES, HOLD_MS);
    struct timespec delay = {.tv_sec = HOLD_MS / 1000, .tv_nsec = HOLD_MS % 1000 * 1000000L};
    while (!interrupted && nanosleep(&delay, &delay) < 0)
        if (errno != EINTR)
            return failed("nanosleep", -1);
    return 0;
}

static int exercise(unsigned pass, bool fast, bool reuse, bool paced)
{
    struct buffer buffers[2] = {{.map = MAP_FAILED}, {.map = MAP_FAILED}};
    struct flip flips[REUSE_FLIPS] = {{0}};
    drmModeRes *resources = NULL;
    drmModeConnector *connector = NULL;
    drmModeCrtc *saved = NULL;
    uint32_t crtc = 0, output = 0;
    bool configured = false;
    int error = -1;
    int fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    if (fd < 0)
        return failed("open /dev/dri/card0", -1);
    uint64_t dumb;
    int rc = drmGetCap(fd, DRM_CAP_DUMB_BUFFER, &dumb);
    if (rc) {
        failed("drmGetCap(DRM_CAP_DUMB_BUFFER)", rc);
        goto done;
    }
    if (!dumb) {
        fprintf(stderr, "Device lacks DRM_CAP_DUMB_BUFFER\n");
        goto done;
    }
    resources = drmModeGetResources(fd);
    if (!resources) {
        failed("drmModeGetResources", -1);
        goto done;
    }
    connector = find_connector(fd, resources);
    if (!connector)
        goto done;
    output = connector->connector_id;
    drmModeModeInfo *mode = NULL;
    for (int i = 0; i < connector->count_modes; ++i) {
        if (matches_mode(&connector->modes[i])) {
            mode = &connector->modes[i];
            break;
        }
    }
    if (!mode) {
        fprintf(stderr, "HDMI-A lacks a progressive 1920x1080 mode at 60 Hz\n");
        goto done;
    }
    crtc = find_crtc(fd, resources, connector);
    if (!crtc)
        goto done;
    saved = drmModeGetCrtc(fd, crtc);
    if (!saved) {
        failed("drmModeGetCrtc", -1);
        goto done;
    }
    if (saved->mode_valid && !saved->buffer_id) {
        fprintf(stderr, "Active CRTC has no framebuffer to restore\n");
        goto done;
    }
    if (create_buffer(fd, &buffers[0]) || create_buffer(fd, &buffers[1]))
        goto done;
    printf("pass=%u connector=%" PRIu32 " crtc=%" PRIu32 " mode=%ux%u@60 clock_khz=%" PRIu32
           " saved_active=%d saved_fb=%" PRIu32 " buffers=%" PRIu32 ",%" PRIu32 "\n",
           pass, output, crtc, mode->hdisplay, mode->vdisplay, mode->clock,
           saved->mode_valid, saved->buffer_id, buffers[0].id, buffers[1].id);
    paint(&buffers[0], 0);
    if (reuse)
        paint(&buffers[1], 1);
    rc = drmModeSetCrtc(fd, crtc, buffers[0].id, 0, 0, &output, 1, mode);
    if (rc) {
        failed("drmModeSetCrtc (chart)", rc);
        goto done;
    }
    configured = true;
    if (hold(pass, 0, buffers[0].id, fast))
        goto done;
    uint32_t previous_vblank = 0;
    unsigned count = reuse ? REUSE_FLIPS : fast ? FAST_FLIPS : STAGES - 1;
    for (unsigned stage = 1; stage <= count && !interrupted; ++stage) {
        const struct buffer *back = &buffers[stage % 2];
        struct flip *flip = &flips[stage - 1];
        if (!reuse)
            paint(back, stage);
        if (paced) {
            drmVBlank wait = {.request = {.type = DRM_VBLANK_RELATIVE, .sequence = 1}};
            rc = drmWaitVBlank(fd, &wait);
            if (rc) {
                failed("drmWaitVBlank", rc);
                goto done;
            }
            if (stage > 1 && (int32_t)(wait.reply.sequence - previous_vblank) <= 0) {
                fprintf(stderr, "Vblank counter did not advance\n");
                goto done;
            }
            previous_vblank = wait.reply.sequence;
            printf("pass=%u stage=%u vblank=%" PRIu32 " edge=%ld.%06ld\n",
                   pass, stage, previous_vblank, wait.reply.tval_sec, wait.reply.tval_usec);
        }
        rc = drmModePageFlip(fd, crtc, back->id, DRM_MODE_PAGE_FLIP_EVENT, flip);
        if (rc) {
            failed("drmModePageFlip", rc);
            goto done;
        }
        if (wait_for_flip(fd, flip))
            goto done;
        if (stage > 1 && (flip[-1].count != 1 ||
                          (int32_t)(flip->sequence - flip[-1].sequence) <= 0)) {
            fprintf(stderr, "Invalid page-flip callback count or sequence\n");
            goto done;
        }
        if (flip->usec >= 1000000) {
            fprintf(stderr, "Invalid page-flip timestamp\n");
            goto done;
        }
        printf("pass=%u flip=%u fb=%" PRIu32 " sequence=%u event=%u.%06u\n",
               pass, stage, back->id, flip->sequence, flip->sec, flip->usec);
        if (hold(pass, stage, back->id, fast))
            goto done;
    }
    if (!interrupted)
        error = 0;

done:
    if (configured) {
        if (saved->mode_valid)
            rc = drmModeSetCrtc(fd, crtc, saved->buffer_id, saved->x, saved->y,
                               &output, 1, &saved->mode);
        else
            rc = drmModeSetCrtc(fd, crtc, 0, 0, 0, NULL, 0, NULL);
        if (rc)
            error = failed("drmModeSetCrtc (restore)", rc);
        else
            printf("pass=%u restored=%s\n", pass, saved->mode_valid ? "active" : "inactive");
    }
    if (destroy_buffer(fd, &buffers[1]))
        error = -1;
    if (destroy_buffer(fd, &buffers[0]))
        error = -1;
    drmModeFreeCrtc(saved);
    drmModeFreeConnector(connector);
    drmModeFreeResources(resources);
    if (close(fd) < 0)
        error = failed("close DRM fd", -1);
    if (!error)
        printf("pass=%u closed=ok\n", pass);
    return error;
}

int main(int argc, char **argv)
{
    bool reuse = argc == 2 && !strcmp(argv[1], "--reuse");
    bool paced = argc == 2 && !strcmp(argv[1], "--paced");
    bool fast = reuse || paced || (argc == 2 && !strcmp(argv[1], "--fast"));
    if (argc != 1 && !fast) {
        fprintf(stderr, "Usage: %s [--fast|--reuse|--paced]\n", argv[0]);
        return EXIT_FAILURE;
    }
    setvbuf(stdout, NULL, _IOLBF, 0);
    struct sigaction action = {.sa_handler = handle_signal};
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGINT, &action, NULL) < 0 || sigaction(SIGTERM, &action, NULL) < 0) {
        failed("sigaction", -1);
        return EXIT_FAILURE;
    }
    for (unsigned pass = 1; pass <= 2 && !interrupted; ++pass)
        if (exercise(pass, fast, reuse, paced))
            return EXIT_FAILURE;
    if (interrupted)
        return EXIT_FAILURE;
    puts("kms-demo ok");
    return EXIT_SUCCESS;
}
