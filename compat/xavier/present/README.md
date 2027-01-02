# Present an RGB image over Xavier HDMI

`kms-present` displays one binary 8-bit P6 PPM through `/dev/dri/card0`.
Run as the sole KMS client. It selects an advertised progressive
1920 × 1080 HDMI-A mode near 60 Hz and centers the image on black at
the largest integer scale that fits. The
[64 × 64 NVK triangle](../../results/xavier-20270101/gpu/nvk/triangle-109.ppm)
appears at 1024 × 1024. The source file is opened read-only.

Build on ARM64 Linux with the libdrm development headers installed.

```sh
cd compat/xavier/present
cc -std=c11 -O2 -Wall -Wextra -Werror -o kms-present \
    main.c present.c ppm.c pixels.c $(pkg-config --cflags --libs libdrm)
```

Run the CLI after the NVK probe has finished. Give it the original PPM
so the scale is computed from the native dimensions.

```sh
./kms-present --ms 8000 /opt/triangle-109.ppm
```

For a glibc build on Alpine, use the loader from the
[NVK runtime bundle](../nvk/README.md).

```sh
/opt/nvk/lib/ld-linux-aarch64.so.1 --inhibit-cache --library-path /opt/nvk/lib \
    /opt/kms-present --ms 8000 /opt/triangle-109.ppm
```

The hold starts after the first page-flip event and defaults to 8 seconds.
The CLI restores the previous CRTC on exit or interruption. It uses two
XRGB8888 dumb buffers and waits for each flip before reusing a buffer.

## Use from a renderer

Include [present.h](present.h) and link `present.c` and `pixels.c` with
libdrm. Call `present_open` once, then call `present_frame` with the
CPU-readable RGB or RGBA bytes and the actual row stride after the
render submission completes. RGBA alpha is ignored. Calls are
synchronous, and the source memory can be reused after return.
Call `present_close` to restore the CRTC and release the session.
Use one thread per session. The target is a single connected HDMI-A
output with a restorable CRTC state.

To run the CPU-only checks for PPM layout, buffer bounds, channel order,
integer scaling and stride, including row padding, run these commands.

```sh
cc -std=c11 -Wall -Wextra -Werror tests.c ppm.c pixels.c -o tests
./tests
```
