# Native Wayland GPU clients with PRIME on Xavier

On January 2, 2027, physical Jetson AGX Xavier Boot 114 ran native Wayland EGL and Vulkan clients whose GPU buffers Weston imported over DMA-BUF. Weston used its headless GL backend on Mesa 26.1.6 Zink and GV11B NVK. The [HDMI bridge](../../../../xavier/weston-hdmi/README.md) presented the composed output on HDMI-A-1 at 1920×1080. The Keruba kernel was `d106bfa` and the stock demo launcher was from `33b105d`.

| Stock client | Result |
| --- | --- |
| `weston-simple-egl` | Mesa rendered a triangle. The trace records four 1920×1080 AR24 DMA-BUFs, 34 buffer attachments, 35 commits including the initial empty commit, and 32 releases. The timed run exited 0. |
| `glmark2-es2-wayland` 2023.01 | The 960×540 `clear` and `jellyfish` scenes both completed and reported the GV11B Zink/NVK renderer, OpenGL ES 3.2 and exit 0. |
| `vkcube` from Debian `vulkan-tools` | The native Wayland WSI selected GV11B NVK. The `--c 60` run created four 960×540 XB4H DMA-BUFs and cycled through three of them for 60 attachments. The trace records 61 commits and 58 releases. The client exited 0. |

![Weston simple-egl red, green and blue triangle on the physical HDMI output](egl-114.png)

![glmark2 jellyfish in a blue window captured from the physical HDMI output](jelly-114.png)

![LunarG Vulkan cube in a gray window captured from the physical HDMI output](cube-114.png)

These stills come from live 1080p I420 reads of the HDMI loopback at `/dev/video0`. The previews use BT.709 input color conversion and area scaling. The two [EGL](egl-114.log) and [Vulkan](cube-114.log) traces retain the buffer setup, attach, commit and release lines. The bounded serial excerpt records client PRIME exports and four Weston PRIME imports in each traced run, with the client and Weston on separate GPU slots.

The [PRIME lifetime probe](pr-114.log) passed KMS-to-render and render-to-render reimport and VMA-only reads. The [cross-process DMA-BUF probe](dma-114.log) passed both KMS-to-render and render-to-KMS transfers over a Unix socket with `SCM_RIGHTS`. The receiver verified all bytes after the sender closed its handles, checked the two completed sync-file round trips and mapped the imported KMS handle. The first direction checked an 8,294,400-byte allocation and the reverse direction checked 12,288 bytes.

## Display path and limits

The first [Weston bridge session](bridge-114.log) ran simple-egl and reported 36 captures, 35 changed images presented and successful restoration. The separate [stock-demo session](bd-114.log) reported 103 captures, 93 changed images presented and successful restoration. Weston exited 0 in both sessions. Both post-run HDMI capture digests match the boot capture.

DMA-BUF carried the native client images into Weston. The bridge then read the composited image back into CPU-visible memory, copied it to XRGB8888 KMS dumb buffers and presented through Keruba's CE2 scanout path. Both EGL clients and Weston used Debian's Mesa EGL stack. The client timings in the logs include this unoptimized display path. Separate direct Weston DRM and KMS cube attempts selected llvmpipe and both exited 139.

## Reproduce

Use the Boot 114 kernel, the [PRIME probe](../../../../xavier/prime/README.md), Zink 26, Weston, the HDMI bridge and the [Debian demos](../../../../xavier/wayland-demos/README.md). The board downloaded archive SHA-256 `922e5d7d4d072b2e33a21f2b0f439c684444cd8972ead93f7f88d18c719c91c7` and replaced its earlier FIFO-based launcher after the guest rejected `mkfifo`. The actual installed launcher used for the demos had SHA-256 `7d65ed6c126a2a269645bd0d4fba7565b156fd8508e587db1295413b485874a2`. [The board excerpt](board-114.txt) records both versions and the bridge module hash.

Start one Weston bridge session and run simple-egl with `WAYLAND_DEBUG=1 EGL_LOG_LEVEL=debug timeout -s INT -k 3 14 /opt/weston/run egl`. Stop Weston with SIGTERM before starting the separate stock-demo session. Run the probes with and without `--dma-buf`, as shown in the PRIME probe instructions.

```sh
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
/opt/wayland-demos/run glmark --size 960x540 -b clear:duration=3
/opt/wayland-demos/run glmark --size 960x540 -b jellyfish:duration=12
WAYLAND_DEBUG=1 /opt/wayland-demos/run vkcube --width 960 --height 540 --c 60
```

During each visible run, read one live frame. Repeat the same read after stopping Weston, then compare its hash with the boot capture.

```sh
(
    head -c 72 /dev/hdmi-boot.y4m
    dd if=/dev/video0 bs=3110400 count=1
) > captured.y4m
```

## Verify

From this directory, run `python3 check.py` to verify the public logs and still fingerprints. `--raw` requires FFmpeg and verifies the original logs, ordered excerpts, kernel import and export evidence and exact decoded preview pixels. The raw serial check reads a bounded section from the first PRIME probe through the second Weston restoration. `--git` verifies the kernel tree and the launcher source digest from local history.

```sh
python3 check.py
python3 check.py --raw /path/to/original/boot-114-captures
python3 check.py --git
```
