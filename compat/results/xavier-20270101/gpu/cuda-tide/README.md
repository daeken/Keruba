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

## Native Wayland buffers on Boot 139

Boot 139 used kernel `89e9ebf3` and the [viewporter presenter](https://github.com/daeken/Keruba/tree/5727be94/compat/xavier/wayland-client) from `5727be94`. Tide read back the same 960 × 540 CUDA images and filled native-size `wl_shm` buffers. The client used `wp_viewporter` to request a 1920 × 1080 destination. Weston scaled the surface on the GV11B through its OpenGL ES renderer with Mesa 26.1.6 Zink and NVK.

The [run receipt](wayland-139.txt) records 240 commits, 240 frame callbacks and 240 releases. The CUDA program checked every guard and alpha byte, compared both loops byte for byte and reported the same stream FNV-1a as Boot 138. The render-loop timer read 24.810 s on Boot 139 and 22.015 s on Boot 138, about 9.7 and 10.9 frames/s. The Wayland timer read 24.946 s and 22.154 s respectively. These are single runs with capture active.

The Elgato recorded [64 HDMI samples](cuda-viewport.mp4), with 61 distinct I420 payloads. The [sample table](frames-139.tsv) records actual elapsed microseconds and uncompressed sample hashes. The preview shows samples 0, 10, 20, 30, 40 and 50.

![Six samples from the native-size Wayland presentation on the Xavier](cuda-viewport.png)

The [Boot 139 checker](check-viewport.py) validates the [new record](record-139.json) independently. `--media` compares the preview against decoded video. `--raw-viewport` checks each I420 sample against the private capture and verifies its manifest when given the ZIP. The Boot 138 checker above remains available.

```sh
python3 -B compat/results/xavier-20270101/gpu/cuda-tide/check-viewport.py --git . --media
python3 -B compat/results/xavier-20270101/gpu/cuda-tide/check-viewport.py --media --raw-viewport BOOT139
```

## Direct CUDA writes on Boot 143

[Watch the DMA-BUF capture](cuda-dmabuf.mp4) ·
[Watch the registered shared-memory capture](cuda-mapped.mp4) ·
[Build both clients](../../../../xavier/cuda/tide/README.md)

![Six HDMI samples of the CUDA pixel planes imported by Weston](cuda-dmabuf.png)

[Boot 143](https://github.com/daeken/Keruba/commit/dbaf4724) gave
NVIDIA’s CUDA driver a way to register existing memory with the GPU.
The original attempt on boot 142 returned `CUDA_ERROR_OUT_OF_MEMORY`.
The underlying NvMap request, `NVMAP_IOC_FROM_VA`, was missing.
The [lifetime test](../../../../xavier/cuda/memory/README.md) now
matches Jetson Linux for the imported subrange. Keruba also keeps
a writable dma-buf view in its count of file writers.

Both [presenters](../../../../xavier/wayland-client/README.md) let
CUDA write the original pixels directly to two 960 × 540 ABGR8888
buffers. Weston used its native DRM backend and Mesa Zink/NVK for
the 1920 × 1080 output. This test used NVIDIA's Jetson Linux R32.6.1
driver and the same PTX as the first recording.

| How Weston receives a frame | What the client does | Render loop | Wayland elapsed | Distinct HDMI samples |
| --- | --- | ---: | ---: | ---: |
| [Shared memory](mapped-143.txt) | Register both shared mappings and submit the completed slot | 23.835 s | 23.956 s | [63 of 64](frames-mapped-143.tsv) |
| [DMA-BUF](dmabuf-143.txt) | Export both linear pixel planes for GPU import | 23.476 s | 23.630 s | [63 of 64](frames-dmabuf-143.tsv) |

Each run made **240 commits, received 240 callbacks and retired 240
buffers**. The DMA-BUF run reached about 10.2 frames/s. The small
timing difference between single runs is insufficient to claim a
speedup. The capture card sampled independently at a nominal 8 Hz.
The sample tables share **38 identical full-frame I420 hashes**.
They do not pair samples by index.

The DMA-BUF path skips the CUDA readback, client color conversion
and Weston's shared-memory upload. CUDA synchronizes before commit.
Weston can still be using a displayed plane when another frame is
due. The first 12-frame diagnostic received only 11 releases.
An empty buffer attachment timed out waiting for the last one.
[Destroying the surface first](https://github.com/daeken/Keruba/commit/25b8cf35)
kept both buffers alive for the final release. A protocol trace
confirmed that each subsequent attach used an available slot.

The shared-memory client is [revision c9cece02](https://github.com/daeken/Keruba/commit/c9cece02).
Its separate offscreen run produced the [same 497,664,000 bytes](linux-stream.txt)
by SHA-256 as Jetson Linux. Both live clients checked guards, alpha,
sample hashes, the stream hash and a bytewise repeat of all 120 phases.
These checks still touch the pixels on the CPU. The display driver
still stages and converts the composited frame for the inherited
scanout. Direct scanout remains open.

One Weston session stayed alive through the [CUDA Runtime](../cuda-runtime/README.md)
and [cuBLAS](../cuda-blas/README.md) checks. After those programs
exited, the original, mapped and DMA-BUF paths each completed another
12 frames. Weston exited successfully and the captured HDMI output
matched the boot picture byte for byte.

### Check the registered buffer results

The public check validates [the record](record-143.json), Git revisions,
receipts, sample hashes, videos and previews. The optional private check
also replays the short protocol trace, compares both original captures
to their encodes, checks the Linux controls and verifies display restore.
Use the repository root as the working directory.

```sh
check=compat/results/xavier-20270101/gpu/cuda-tide/check-registered.py
python3 -B "$check" --git . --media
python3 -B "$check" --git . --media --raw "$BOOT143_ZIP"
```
