# Live NVK rendering and HDMI scanout on Xavier · January 2, 2027

Physical [boot 111](board-111.txt) ran Orbital Dawn with the GV11B
render node and the HDMI KMS card open in the same process. Mesa
25.0.7 NVK rendered the 960 × 540 scene and read each frame back to
CPU-visible memory. The presentation callback copied the checked RGBA
pixels into a 1920 × 1080 XRGB8888 dumb buffer with 2× integer scaling.
Keruba's CE2 path copied it to HDMI scanout. The initial frame used a
modeset or a page flip, depending on the run. Subsequent frames waited
for page-flip completion before buffer reuse.

![Six HDMI captures showing the spacecraft rotating over the mountains](orbital-live.png)

[Play the eight-second HDMI motion clip](orbital-live.mp4)

| Run | Result |
| --- | --- |
| Render first | Six scene frames passed, with a modeset on frame 0 and a successful restore. |
| Display first | The display first showed a black buffer. Eight scene frames passed, with a page flip on frame 41 and a successful restore. |
| Motion | The app presented 135 scene frames and reported zero guard or opacity errors. The HDMI loopback capture contained 55 distinct full I420 frames among 64 sampled frames. The post-run HDMI image matched the boot capture byte for byte. |

The kernel was at `1044dd4`. The arm64 `orbit111` executable used the
[orbit KMS frontend](../../../../xavier/orbit/README.md) at `22b05d6`.
The earlier [HDMI stills](../orbit/README.md) were presented from saved
files after rendering. This capture was taken while the app rendered
and presented successive frames. The path still uses a CPU copy from
Vulkan readback into KMS buffers. NVK reported its non-conformance
warning.

## Capture and verification

The [capture client](../../../../xavier/hdmi-clip.c) read 64 full
1920 × 1080 BT.709 limited-range I420 frames. It aimed for one read
every 125 ms. The [capture manifest](frames.tsv) gives the monotonic
time when each read returned, relative to capture start. Those times
ran from 25.772 ms to 7,905.979 ms and include uneven sampling and
repeated frames. The MP4 plays the captures at a fixed 8 fps. The
contact sheet uses zero-based capture frames 0, 10, 20, 30, 40 and 50
in row order. Neither the application durations nor the 8 fps clip
measures the scanout cadence.

```sh
python3 -B compat/results/xavier-20270101/gpu/live/check.py --git
```

Add `--raw "$X111"` with the original boot directory and FFmpeg
available to verify the serial excerpts, transferred logs and captures,
decoded video, and all six contact-sheet tiles. The serial digest covers
a fixed excerpt boundary through the restoration checksum, so later
serial output can be appended to the live log.
