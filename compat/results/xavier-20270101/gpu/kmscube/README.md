# First direct GBM kmscube on Xavier HDMI

On January 2, 2027, physical Jetson AGX Xavier Boot 115 ran Debian trixie's stock `kmscube` with Mesa 26.1.6 Zink over GV11B NVK. The application used GBM and legacy KMS on `/dev/dri/card0` at 1920×1080. The kernel was `522a743` and the corrected count-aware launcher was `999f355`.

![Six HDMI samples showing the shaded cube rotate](kmscube-live.png)

[Play the eight-second HDMI clip](kmscube-live.mp4) · [View the separate HDMI still](kms-115.png)

| Run | Measured frames | Elapsed | Application average | Result |
| --- | ---: | ---: | ---: | --- |
| First default run | 60 | 2.065674 s | 29.05 fps | Hardware pass, exit 0 |
| Extended diagnostic with still capture | 419 | 13.323905 s | 31.45 fps | Rendered and produced the still. The provisional launcher still expected 60 and exited 1. |
| Corrected sustained run with motion capture | 419 | 12.431446 s | 33.70 fps | Hardware pass, exit 0 |

Kmscube excludes its first draw from the measured interval. Mesa's `kmsro` winsys imported the display device's linear XRGB8888 allocation into NVK through PRIME. Kmscube registered framebuffers and waited for legacy page-flip events. Keruba snapshotted and converted the scanout pixels for its CE2 upload. The first blit checked all 8,294,400 bytes and reported zero mismatched words. The kernel logged 421 CE2 copies for the measured run. The GPU rendering and kernel display paths were both active.

The HDMI loopback was recorded on the physical onboard PCIe capture device during the corrected run. All 64 full 1920×1080 I420 samples have distinct hashes. [Sample times and hashes](frames.tsv) record read returns between 8.069 ms and 7,897.869 ms from capture start. The clip plays at a fixed 8 fps. The contact sheet uses samples 0, 10, 20, 30, 40 and 50 in row order. The application average counts completed frames in its measurement interval. The 64 samples describe HDMI capture coverage.

## Separate Weston DRM attempt

The Weston DRM backend initialized Zink/NVK, opened `card0` and enabled HDMI-A-1 at 1920×1080. Its EGL and SHM clients each submitted an empty commit and one buffer-bearing commit, then stalled until the timeout killed them with exit 137. Both live HDMI samples from that test show the same black output. Weston segfaulted during shutdown after SIGTERM and exited 139. The later HDMI checksum matched the boot frame. The Weston test used its native DRM backend and remained limited to startup and the first client buffer.

Ubuntu's post-boot check verified its boot image and initrd and matched all pages of the guarded Keruba ext4 file, including both guards. The ext4 persistence marker remained readable. [Selected board and post-boot excerpts](board-115.txt)

## Reproduce

Use the [Debian kmscube add-on](../../../../xavier/kmscube/README.md) with the recorded Mesa 26.1.6 runtime, the Boot 115 kernel and the corrected launcher. The [board record](board-115.txt) identifies the bundle and launcher hashes. The capture helper is [hdmi-clip.c](../../../../xavier/hdmi-clip.c). Keep stdin attached to a quiet terminal, since the stock program watches fd 0 for interruption.

```sh
cd /opt
/opt/kmsc/run
KMSCUBE_FRAMES=419 /opt/kmsc/run </dev/tty >long.log 2>&1 &
q=$!
sleep 4
./hdmi-clip motion.y4m >motion.times
wait "$q"
gzip -1c motion.y4m >motion.gz
```

For a standalone still, sample during the longer run. Use the boot file for the Y4M header and the live device for pixels.

```sh
(
    head -c 72 /dev/hdmi-boot.y4m
    dd if=/dev/video0 bs=3110400 count=1
) >still.y4m
ffmpeg -i still.y4m -vf 'scale=912:514:in_color_matrix=bt709:flags=area' \
    -frames:v 1 still.png
```

## Verify

From this directory, the default check validates the public excerpts, sample manifest and media fingerprints. The raw check also requires FFmpeg and FFprobe. It checks the bounded serial evidence, original logs, all HDMI I420 samples, the exact still and contact-sheet pixels, and the ordered decoded MP4 samples. The Git check verifies the kernel tree and hashes the launcher from its source revision.

```sh
python3 check.py
python3 check.py --git --raw /path/to/original/boot-115-captures
```
