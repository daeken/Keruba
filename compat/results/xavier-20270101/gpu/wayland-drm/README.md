# First native DRM Weston clients on Xavier HDMI

On January 2, 2027, physical Jetson AGX Xavier Boot 116 drove HDMI-A-1 through stock Weston 14.0.2's DRM backend on Keruba `768fac5`. Weston used its native GBM and legacy KMS path on `/dev/dri/card0` with Mesa 26.1.6 Zink over GV11B NVK on `/dev/dri/renderD128`. The active mode was 1920×1080 at 59.9 Hz. Weston handled scanout directly, with Keruba's existing kernel staging and CE2 copy path.

![glmark2 jellyfish rendered on GV11B and captured from native Weston DRM HDMI output](jelly-116.png)

[Live EGL triangle](egl-116.png) · [Live SHM pattern](tos-116.png) · [Live Vulkan cube](cube-116.png)

| Weston session | Client | Observed result |
| --- | --- | --- |
| First, `drm-116.log` | Stock `weston-simple-egl` | Four 1920×1080 DMA-BUFs, 57 buffer attachments, 58 surface commits and 54 releases. The triangle was captured on HDMI. The client exited 0 after the timed run. |
| Second, `dshm-116.log` | Stock `weston-simple-shm` | One SHM buffer, 75 attachments, 76 commits and 74 releases. The animated test pattern was captured on HDMI. The client exited 0 after the timed run. |
| Second | Debian `glmark2-es2-wayland` | `jellyfish` ran at 960×540 for 10 seconds. The benchmark reported 21 fps and a 49.918 ms frame time, and the launcher accepted the GV11B renderer. |
| Second | Debian `vkcube --c 160` | The Wayland WSI selected GV11B NVK, created four 960×540 DMA-BUFs and used three of them for 160 attachments. The trace recorded 161 commits and 158 releases. The launcher passed. |

The stock EGL client finished and the first Weston instance aborted near client disconnect. Its `weston_output_finish_frame` assertion rejected a frame timestamp earlier than the previous one. This run reproduced the timestamp failure after producing visible GPU-rendered output. The second Weston instance completed the SHM and both 3D client runs, exited 0 on SIGTERM and restored the exact boot HDMI frame. During shutdown it warned that the `kcmp` file-description check was unavailable and that it would assume the descriptors shared an open file description. Seatd also exited 0.

The bounded serial record shows four successful KMS PRIME imports during each of the EGL, glmark and Vulkan client windows. The [cross-process DMA-BUF probe](dma-116.log) passed in both directions before Weston started. The [EGL](egl-116.log), [SHM](tos-116.log) and [Vulkan](cube-116.log) excerpts retain protocol buffer creation, attachments, commits and releases. Each commit count includes the initial empty commit. The four PNGs come from single live 1080p I420 captures on the HDMI loopback, converted using BT.709 input color and area scaling.

This extends [Boot 115](../kmscube/README.md), when native DRM Weston reached HDMI enable but both clients stalled after their first buffer. Ubuntu's post-boot check also verified its boot image and initrd, all 16,386 pages of the guarded Keruba ext4 file, and the persistence marker. [Board and post-boot excerpts](board-116.txt)

## Reproduce

Use the Boot 116 kernel, Mesa 26.1.6 [Zink runtime](../../../../xavier/zink/README.md), the existing [Weston kit](../../../../xavier/weston/README.md), and the [Debian demo bundle](../../../../xavier/wayland-demos/README.md) with its non-FIFO launcher. The [board record](board-116.txt) identifies their hashes. The DRM launcher selects card0 and uses seatd. In the guest, start seatd, then start the first native DRM session.

```sh
w=/opt/weston/run
d=/opt/wayland-demos/run
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
mkdir -p /run/lock /run/udev/data "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
"$w" seatd >seat.log 2>&1 &
sp=$!
"$w" drm >drm.log 2>&1 &
wp=$!
```

Wait for Weston to load its kiosk shell before running the EGL test.

```sh
WAYLAND_DEBUG=1 timeout -s INT -k 3 11 "$w" egl >egl.log 2>&1
```

After the first session ends, start a new `"$w" drm >dshm.log 2>&1 &`, set `wp=$!` and wait for the new session to load its kiosk shell. Run the successful sequence on that compositor.

```sh
WAYLAND_DEBUG=1 timeout -s INT -k 3 7 "$w" shm >tos.log 2>&1
timeout -k 3 45 "$d" glmark --size 960x540 -b jellyfish:duration=10 >jelly.log 2>&1
WAYLAND_DEBUG=1 timeout -k 3 58 "$d" vkcube --width 960 --height 540 --c 160 >cube.log 2>&1
kill -TERM "$wp"
wait "$wp"
kill -TERM "$sp"
wait "$sp"
```

For each still, read one frame from a separate shell during its client run. Read another frame after shutdown to check restoration against `/dev/hdmi-boot.y4m`.

```sh
(
    head -c 72 /dev/hdmi-boot.y4m
    dd if=/dev/video0 bs=3110400 count=1
) >capture.y4m
```

## Verify

From this directory, run the checker with Python 3. The raw check requires FFmpeg and verifies the bounded serial excerpt, the original logs, the native DMA-BUF import evidence, and the exact decoded pixels of all four previews. The Git check verifies the local kernel tree.

```sh
python3 check.py
python3 check.py --git --raw /path/to/original/boot-116-captures
```
