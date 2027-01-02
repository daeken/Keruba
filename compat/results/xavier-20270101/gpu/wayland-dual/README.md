# Concurrent GPU Wayland rendering on Xavier HDMI

On January 2, 2027, physical Jetson AGX Xavier Boot 113 ran the [Orbital Dawn Wayland client](../../../../xavier/wayland-client/README.md) and Weston 14.0.2 on separate GV11B GPU contexts. The client used Vulkan NVK and Weston used OpenGL ES 3.2 via Zink over NVK Mesa 26.1.6. The [Weston HDMI bridge](../../../../xavier/weston-hdmi/README.md) showed the composed scene and its motion on HDMI-A-1 at 1920×1080. The Keruba kernel revision was `e4b2e7c`.

![Six HDMI samples showing the satellite rotate against the sunrise and mountain ridges](wayland-live.png)

[Play the eight-second HDMI capture](wayland-live.mp4) · [View the separate 960×540 HDMI still](visible-113.png)

| Orbital Dawn run | Client NVK | Commits, callbacks and releases |
| --- | --- | --- |
| First dual-context run | Mesa 25.0.7 | 12 each |
| Still capture run | Mesa 25.0.7 | 36 each |
| Motion capture run | Mesa 25.0.7 | 96 each |
| Mesa 26 dual-context run | Mesa 26.1.6 | 12 each |

Weston completed GPU submissions on open file description 16 and render slot 0. Each client completed submissions on a separate open file description and render slot 1 in the same interval. Weston recorded 92 successful sync-file exports, and its log contained no `vkGetSemaphoreFdKHR` failures of the kind seen on [Boot 112](../wayland-hdmi/README.md). Across the session the bridge logged 92 readbacks, 88 changed images and 88 presentations, then `restore=ok`. The live HDMI capture after Weston stopped matched the original boot capture byte for byte by SHA-256.

The client rendered at 960×540, read its image back to CPU memory and supplied a 1920×1080 `wl_shm` buffer to Weston. The bridge performed a second CPU readback of Weston's composed image for presentation through KMS dumb buffers. All 156 client readback hashes from the four runs match their version-specific [offscreen references](../zink/README.md), including the known Mesa 25 versus Mesa 26 difference at pose 6. These hashes describe client pixels before composition.

The independent HDMI loopback recorded 64 full 1920×1080 I420 samples, with 39 distinct pixel hashes. [Sample times and hashes](frames.tsv) show read returns from 26.301 ms through 7,886.218 ms after capture start. The clip plays those samples at a fixed 8 fps. The montage uses zero-based samples 0, 10, 20, 30, 40 and 50 in row order. Sample counts describe the capture device and bridge counts describe presentations across the session. Client commits, presented images and HDMI samples are separate measurements.

The separate stock `weston-simple-egl` diagnostic reached GPU submission but encountered two unsupported PRIME handle exports and a Vulkan swapchain error. Its trace contains one surface commit before any buffer attach. The timeout terminated it with exit 137 while Weston stayed alive. The working route used SHM. Native DRM composition and DMA-BUF exchange remain unverified by this run.

## Reproduce

Use the Boot 113 kernel, the Mesa 25 and 26 runtimes, and the Weston, client and bridge bundles installed under `/opt`. [Board excerpts](board-113.txt) list bundle hashes. The [HDMI capture helper](../../../../xavier/hdmi-clip.c) reads 64 samples over approximately eight seconds. Start Weston once for all client runs.

```sh
cd /opt
mkdir -p /opt/xdg
chmod 700 /opt/xdg
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
/opt/weston-hdmi/run >bridge.log 2>&1 &
wp=$!
timeout 15 sh -c 'until [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; do sleep 1; done'
wcg=/opt/wl-client/run
ORBIT_VULKAN=25 timeout -k 3 65 "$wcg" --frames 12 --hold-ms 200 >dual.log 2>&1

ORBIT_VULKAN=25 "$wcg" --frames 36 --hold-ms 2700 >visible.log 2>&1 &
q=$!
sleep 5
(
    head -c 72 /dev/hdmi-boot.y4m
    dd if=/dev/video0 bs=3110400 count=1
) >visible.y4m
wait "$q"

ORBIT_VULKAN=25 "$wcg" --frames 96 --hold-ms 200 >motion.log 2>&1 &
p=$!
sleep 4
./hdmi-clip motion.y4m >motion.times
wait "$p"

ORBIT_VULKAN=26 timeout -k 3 65 "$wcg" --frames 12 --hold-ms 200 >dual26.log 2>&1
kill -TERM "$wp"
wait "$wp"
(
    head -c 72 /dev/hdmi-boot.y4m
    dd if=/dev/video0 bs=3110400 count=1
) >post-bridge.y4m
sha256sum post-bridge.y4m /dev/hdmi-boot.y4m
```

## Verify

Run from this directory with Python 3. The default check verifies published media fingerprints, selected client hashes and sample metadata. The raw check also requires FFmpeg and FFprobe. It verifies a bounded serial excerpt from the switch and triangle probes through the restoration checksums, the archived logs, all client hashes, both GPU contexts, the HDMI still, exact montage pixels and the ordered frames in the lossy MP4. `--git` verifies the local kernel tree.

```sh
python3 check.py
python3 check.py --raw /path/to/original/boot-113-captures
python3 check.py --git
```
