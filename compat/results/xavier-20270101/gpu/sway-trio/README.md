# CUDA, OpenGL ES and Vulkan under Sway on Xavier

On physical Jetson AGX Xavier boot 157, Keruba `8eeeeb80` ran Debian
Sway 1.10.1 with Mesa 26.1.6 Zink and NVK on the integrated GV11B.
The earlier [Boot 155 run](../sway-duo/README.md) recorded five
`SYNCOBJ_CREATE` requests failing at the old limit of 64 live objects
per open DRM file. Boot 157 grew that table on demand. An independent
probe kept 1,027 objects live on one render file, checked 513 signaled
objects, replaced 514 and cleaned up all of them. Sway's live workload
peaked at 75 objects on its render file.

![HDMI capture of the terminal, CUDA Tide, the Vulkan cube and the OpenGL ES jellyfish](sway-keruba-desktop.png)

[Watch the HDMI recording](sway-keruba-gpu.mp4). The still is frame 21
of the original capture. The same Sway session ran both tests.

| Test | Vulkan cube | glmark2 jellyfish | CUDA Tide |
| --- | ---: | ---: | ---: |
| Two clients | 190 buffer attaches | 15 fps reported over a configured 70-second run | |
| Three clients | 420 buffer attaches | 10 fps reported over a configured 60-second run | 240 frames |

All benchmark applications returned zero. Tide rendered into two CUDA-registered
960 × 540 DMA-BUFs. It reported 240 Wayland commits, callbacks and buffer
releases, then verified the 120 repeated phases byte for byte with
guards and alpha intact. The viewport destination changed from
944 × 531 to 880 × 495 as Sway tiled the applications. The stream hash
was `4cdf3a10ab90e3d9`.

Four successful Sway IPC tree snapshots show the terminal, the
two-client layout, the three-client layout and the terminal again.
The task samples counted 36 and 38 tasks during the two runs.
The terminal received the fixed `uname -a` and Return sequence from the
virtual keyboard. Sway logged ten window-layout transaction timeouts
and two framebuffer-close warnings while the sampled IPC requests
succeeded. Sway and seatd exited normally. The input fixture removed
both devices, the HDMI and eMMC drivers stopped cleanly, and the final
HDMI frame matched the boot frame exactly. The independent DRM probe
also verified DPMS off pixels and exact restoration on DPMS on.

The trio recording contained 63 distinct full frames in 64 samples at
nominal 8 Hz. The checker samples every eighth row and column in four
disjoint 640 × 320 luma regions. A moving region has at least 35
sampled points changing by at least four luma levels. All three
application regions moved in the same 26 of 63 adjacent sample pairs
while the terminal region stayed fixed. The duo recording had 64
distinct frames and both application regions moved together in 57 of
63 adjacent pairs. These are display samples. The driver dispatches
GPU batches serially. The glmark numbers are application-reported frame
rates. Mesa NVK printed its Vulkan conformance warning.

The [selected receipt](board-157.txt) is reproducible from the original
evidence directory or the sealed Boot 157 ZIP. The ZIP SHA-256 is
`26469a660d87a7a4229b1407c0f3ee7a37c908b496cdf41536e6bdc06dd35e2d`.

```sh
p=compat/results/xavier-20270101/gpu/sway-trio
python3 "$p/check.py" --git . --media
python3 "$p/check.py" --raw "$BOOT_157_ARCHIVE"
```
