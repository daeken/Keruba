# First Wayland output over physical HDMI on Xavier

On January 2, 2027, Keruba Boot 112 on a physical Jetson AGX Xavier showed Weston's `weston-simple-shm` test pattern through HDMI-A-1 at 1920×1080p60. The kernel was `980cf77`. This followed the [Boot 111 headless tests](../wayland/README.md).

![Live HDMI capture of the Weston test pattern with concentric rainbow rings, vertical stripes and a thin white border](firstshm-112.png)

Weston 14.0.2 composited the SHM client using its headless GL backend, with Mesa 26.1.6 Zink over GV11B NVK on `/dev/dri/renderD128`. The [Weston HDMI bridge](../../../../xavier/weston-hdmi/README.md) used Weston's output-capture protocol to read the composed framebuffer back to CPU-visible memory. It converted changed images and presented them through XRGB8888 dumb buffers on `/dev/dri/card0`. Keruba's CE2 path copied the display buffer into HDMI scanout.

The seven-second client command exited 0. Across the Weston session, the bridge logged 26 framebuffer readbacks and 25 changed images presented, including the initial black frame. On SIGTERM Weston exited 0 and reported `restore=ok`. The post-run HDMI capture SHA-256 matched the initial and boot captures. The bridge counters track successful presentations and are independent of the HDMI mode's refresh rate.

The still shows the animated SHM test pattern with a thin white border, vertical rainbow bands and tightly spaced concentric rings. It comes from a single live I420 frame read through Keruba's HDMI loopback at `/dev/video0` during the client run. The published PNG downsizes that 1920×1080 capture to 640×360 with BT.709 input color conversion. The bridge's RGB checksums describe compositor readback before display, while the PNG records pixels captured from HDMI output.

## Limits observed on Boot 112

- Weston reported an allocator initialization warning and 26 Zink `vkGetSemaphoreFdKHR` errors with `VK_ERROR_UNKNOWN`. The SHM readback-and-copy path still presented the recorded frames. It leaves DMA-BUF and exported-fence synchronization unverified.
- `weston-simple-egl` got through the SHM pool resizes seen in its trace. With Weston still running, the client's Nouveau channel allocation attempts returned `EBUSY`. Zink Vulkan enumeration failed and EGL initialization aborted with exit 134 and zero surface commits.
- In the separate native DRM attempt, libseat opened the seat through seatd and Weston opened `card0`. The DRM GL renderer used llvmpipe. Libinput could not create its udev monitor, so Weston failed to create its input devices and backend and exited 1. The successful HDMI path used the headless GL backend with the bridge.

## Reproduce

Use the Boot 112 kernel and the matching arm64 runtime and addon bundles under `/opt`. [The board record](board-112.txt) includes the original `zink2616.tgz`, `weston-gbm.tgz` and `weston-hdmi-arm64.tgz` hashes and the installed bridge module hash.

Run in the Keruba guest with the bundles extracted. The first line of the capture block supplies the Y4M header plus its frame marker. The following read collects the live frame.

```sh
cd /opt
mkdir -p /opt/xdg
chmod 700 /opt/xdg
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
w=/opt/weston/run
/opt/weston-hdmi/run >bridge.log 2>&1 &
wp=$!
timeout 15 sh -c 'until [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do sleep 1; done'
timeout -s INT -k 3 7 "$w" shm >firstshm.log 2>&1 &
client=$!
sleep 3
(
    head -c 72 /dev/hdmi-boot.y4m
    dd if=/dev/video0 bs=3110400 count=1
) >firstshm.y4m
wait "$client"
WAYLAND_DEBUG=1 EGL_LOG_LEVEL=debug timeout -s INT -k 3 11 "$w" egl >bridgeegl.log 2>&1
kill -TERM "$wp"
wait "$wp"
(
    head -c 72 /dev/hdmi-boot.y4m
    dd if=/dev/video0 bs=3110400 count=1
) >post-bridge.y4m
sha256sum post-bridge.y4m /dev/hdmi-boot.y4m
```

The native DRM diagnostic ran separately with `/opt/weston/run seatd` active and `timeout -k 3 12 /opt/weston/run drm >d1.log 2>&1`.

## Verify

From this directory, run the checker with Python 3. The raw check also requires FFmpeg and verifies the original serial and transferred logs, the full HDMI Y4M frame and the decoded preview pixels. `--git` checks the kernel tree in local history.

```sh
python3 check.py
python3 check.py --raw /path/to/original/boot-112-captures
python3 check.py --git
```

To reproduce the preview from the original capture, run this in the capture directory. The published PNG reproduced byte for byte with FFmpeg 9.0.2.

```sh
ffmpeg -i firstshm-112.y4m -vf 'scale=640:-2:in_color_matrix=bt709:flags=area' \
    -frames:v 1 preview.png
```
