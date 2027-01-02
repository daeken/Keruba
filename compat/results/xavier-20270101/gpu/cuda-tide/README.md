# Tide on the Jetson AGX Xavier

On January 2, 2027 the same physical GPU ran a CUDA application and
Weston's OpenGL ES compositor on Keruba. The program traces a rotating
trefoil above water. Each CUDA thread draws one pixel, including the
reflection and the small Keruba signature. The animation has 120 poses.

[Play the eight-second HDMI capture](cuda-tide.mp4) ·
[Inspect the first unscaled CUDA frame](first-tide.png) ·
[Build Tide](../../../../xavier/cuda/tide/README.md)

![Six samples from the Xavier’s HDMI capture](cuda-tide.png)

## What ran

[Boot 138](board-138.txt) used kernel `1be26c81` with all eight CPU
cores. The [standalone host and shader](https://github.com/daeken/Keruba/tree/1be26c81/compat/xavier/cuda/tide)
used the board's private, unmodified R32.6.1 libraries. NVIDIA's CUDA
10.2 driver compiled PTX 6.1 for `sm_72` with the disk cache disabled.
We built the [direct Wayland client](https://github.com/daeken/Keruba/tree/9f5315dd/compat/xavier/wayland-client)
while this kernel was running and loaded it into the same RAM filesystem.

Weston 14.0.2 used its native DRM backend on `/dev/dri/card0`. Mesa
26.1.6 reported OpenGL ES 3.2 through Zink and NVK on GV11B using
`/dev/dri/renderD128`. The output was HDMI-A-1, 1920 × 1080 at about
59.94 Hz. A stock EGL client used four DMA-BUFs and made 66 surface
commits. The Vulkan Orbital Dawn client also completed its 12 frames.

Tide reads back a checked 960 × 540 image from CUDA for each frame. In
this run the client scaled the image to 1920 × 1080 in a Wayland shared
memory buffer and Weston composited it on the GPU. The two graphics
stacks used separate GPU contexts. Keruba finished one hardware batch
before issuing the next. The test exercised legacy KMS, without input
devices, under the kiosk shell. It did not test zero-copy CUDA interop,
concurrent GPU execution, atomic modesetting or a desktop login.

## What matched

The first Keruba frame matched all 2,073,600 RGBA bytes of the Ubuntu
reference. In a second comparison we sent the full 497,664,000 bytes
of a fresh 240-frame render to `sha256sum` on each OS. The
[Ubuntu run](linux-stream.txt) and [Keruba run](digest-138.txt)
returned the [same digest](board-138.txt). The two live clients also
reported the reference FNV-1a value over all source bytes. Each run
compared the second loop to the first byte for byte and checked the
guards and every pixel's alpha. These checks cover the source images.
The HDMI output went through scaling, color conversion and capture.

| 240 frames | Time in the rendering loop | Frames/s | Distinct HDMI samples |
| --- | ---: | ---: | ---: |
| [Jetson Linux 4.9.253, offscreen](linux-tide.txt) | 6.539 s | 36.7 | — |
| [Keruba, offscreen](keruba-138.txt) | 10.310 s | 23.3 | — |
| [Keruba, pipe to a separate client](pipe-138.txt) | 140.394 s | 1.7 | 13 of 64 |
| [Keruba, Wayland in the CUDA process](wayland-138.txt) | 22.015 s | 10.9 | 63 of 64 |

Timers include readback, validation and any output writes or presentation
calls. They exclude driver setup, compilation and final teardown. The
[separate client](pipe-client-138.txt) used the board's Ubuntu glibc for
the producer and Debian trixie for the presenter. The direct host used
trixie for both. These are single observations with different host builds.
Each live run included an eight-second capture during which the board was
also processing and storing incoming video. Both clients received all
240 frame callbacks and 240 buffer releases.

## What the capture shows

The Elgato HD60 Pro recorded the board's own physical HDMI signal. The
MP4 keeps the complete sequence of 64 samples at a nominal eight per
second, including the repeat at zero-based index 57. The [sample
table](frames.tsv) gives actual elapsed microseconds and the SHA-256
of each uncompressed I420 payload for both recordings. A callback
does not establish that a frame reached the panel.

Weston and seatd exited successfully. The next HDMI frame matched the
saved boot picture. Fresh CUDA and NVK compute runs passed again.
The board returned to Ubuntu, which checked the eMMC mapping, both
guard pages, the filesystem and the contents of the test files.

## Check the record

Run from a checkout with both source revisions. The first command
needs only Python. The second also checks Git, decodes the first PNG
and checks the MP4 metadata using FFmpeg and ffprobe.

```sh
python3 -B compat/results/xavier-20270101/gpu/cuda-tide/check.py
python3 -B compat/results/xavier-20270101/gpu/cuda-tide/check.py --git . --media
```

The private capture is preserved on both Macs. With that ZIP, add
`--raw /path/to/Keruba-Xavier-cuda-tide-2027-01-02.zip` to verify
the selected serial lines, boot image, complete source frame, raw
recordings and application logs against the [record](record.json).
Together with `--media` this checks a sample of luma and chroma values
in every decoded video frame against the physical capture. The archive
and board libraries stay private.
