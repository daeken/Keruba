# Stable native Weston and HDMI motion on Xavier

On January 2, 2027, one stock Weston 14.0.2 process ran for just over five minutes on a physical Jetson AGX Xavier. Its native DRM backend used GBM and legacy KMS on `/dev/dri/card0` at 1920×1080, with Mesa 26.1.6 Zink over GV11B NVK on `/dev/dri/renderD128`. Keruba kernel revision `9cf4002` timestamps flip events and vblank queries on the same measured HDMI clock. A flip event waits for an observed refresh at or after copy completion.

![Six frames of the fullscreen jellyfish captured at the physical HDMI output](wayland-jelly.png)

[Play the eight-second HDMI capture](wayland-jelly.mp4)

| Client runs in order | Observed result |
| --- | --- |
| `weston-simple-egl`, 16-second test | Four DMA-BUFs, 184 buffer attachments, 185 commits and 182 releases. The client exited 0 and Weston stayed alive. |
| `weston-simple-shm`, six-second test | One SHM buffer, 64 attachments, 65 commits and 63 releases. The client exited 0. |
| `vkcube --c 160` | GV11B NVK, four DMA-BUFs, 160 attachments, 161 commits, 158 releases and exit 0. |
| `glmark2-es2-wayland jellyfish`, 18-second run | The 1920×1080 run averaged 15 reported fps and exited 0. Its capture began six seconds after launch and included 13 black startup samples. |
| `glmark2-es2-wayland jellyfish`, 24-second run | The 1920×1080 run reported 16 fps and 64.071 ms frame time and exited 0. Its HDMI capture began 14 seconds after launch and supplies the public clip and montage. |
| Three further `weston-simple-egl` runs | Each exited 0 after a nine-second timed run. The clients reported 86, 87 and 86 frames in their logged five-second intervals. Weston survived all three disconnects. |

Each protocol commit count includes the initial empty commit. Weston and seatd exited 0, and the next HDMI I420 capture had the exact boot-frame SHA-256. Weston still reported that `kcmp` was unavailable when checking whether two DRM descriptors referenced the same open file description. Its log contained no repetition of the backwards-timestamp assertion seen on [Boot 116](../wayland-drm/README.md). [Selected board and log excerpts](board-117.txt)

The published clip contains all 64 samples from the live HDMI loopback, with 64 distinct 1920×1080 I420 hashes. The [sample manifest](frames.tsv) shows read returns from 8.772 ms to 7,890.217 ms after capture start, approximately eight samples per second. The 8 fps H.264 file uses these samples in order. The montage uses zero-based samples 0, 10, 20, 30, 40 and 50 in row order. The glmark2 measurement describes rendering inside the client. The clip and manifest describe physical output sampling.

Ubuntu’s subsequent post-boot checks verified its boot image and initrd, all 16,386 pages covering the guarded ext4 file, and the Keruba persistence marker. [Post-boot excerpt](board-117.txt)

## Reproduce

Use the Boot 117 kernel, [Weston kit](../../../../xavier/weston/README.md), Mesa 26.1.6 [Zink runtime](../../../../xavier/zink/README.md), and the [Debian demos](../../../../xavier/wayland-demos/README.md) with their corrected launcher. Start a single native DRM Weston session with seatd as in the [Boot 116 instructions](../wayland-drm/README.md). The following commands run on the guest after the kiosk shell is ready. The HDMI sampler is [hdmi-clip.c](../../../../xavier/hdmi-clip.c).

```sh
w=/opt/weston/run
d=/opt/wayland-demos/run
export XDG_RUNTIME_DIR=/opt/xdg WAYLAND_DISPLAY=wayland-0
WAYLAND_DEBUG=1 timeout -s INT -k 3 16 "$w" egl >egl.log 2>&1
WAYLAND_DEBUG=1 timeout -s INT -k 3 6 "$w" shm >tos.log 2>&1
WAYLAND_DEBUG=1 timeout -k 3 55 "$d" vkcube --width 960 --height 540 --c 160 >cube.log 2>&1

timeout -k 3 80 "$d" glmark --size 1920x1080 -b jellyfish:duration=18 >scene.log 2>&1 &
q=$!
sleep 6
./hdmi-clip startup.y4m >startup.times
wait "$q"

timeout -k 3 80 "$d" glmark --size 1920x1080 -b jellyfish:duration=24 >gl.log 2>&1 &
q=$!
sleep 14
./hdmi-clip motion.y4m >motion.times
wait "$q"

for i in 1 2 3; do
    timeout -k 3 -s INT 9 "$w" egl >"eg$i.log" 2>&1
done
```

Stop Weston and seatd with SIGTERM. Read a fresh frame through `/dev/video0` using the boot Y4M header and compare it with `/dev/hdmi-boot.y4m`.

## Verify

From this directory, the Python 3 checker validates the excerpts, sample manifest and media fingerprints. The raw check also requires FFmpeg and FFprobe. It verifies the bounded serial, original logs, both sets of capture bytes, exact montage tile pixels, and the corresponding decoded samples in the lossy MP4. The Git check verifies the local kernel tree.

```sh
python3 check.py
python3 check.py --git --raw /path/to/original/boot-117-captures
```
